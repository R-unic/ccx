//! The self-improvement loop end to end, for one session: signals → retro → inbox. Blocking; run it off the UI thread.
//! The app only has to call [`retro_session`] and show the inbox.

use std::path::{Path, PathBuf};

use crate::ccx_tasks::{NewTask, Source, Tasks};
use crate::inbox::{mean_friction, Inbox};
use crate::retro::{prompt, ProposalKind, RetroInput, RetroRunner};
use crate::signals::{self, SessionSignals};

/// Sibling sessions scanned for repeated instructions and the friction metric.
const SIBLINGS: usize = 20;

#[derive(Debug, Clone, PartialEq)]
pub struct RetroReport {
    pub signals: SessionSignals,
    /// Proposals added to the inbox (duplicates of earlier ones are not counted).
    pub added: usize,
    /// Tasks filed for ccx itself.
    pub tasks: usize,
    pub cost_usd: f64,
}

/// What the CLI's history folder name has between a project and one of its `.claude/worktrees`.
const WORKTREE_MARK: &str = "--claude-worktrees-";

/// `dir` (a project folder in the CLI's history) with those of the same project's other worktrees, the main one too.
fn project_history_dirs(dir: &Path) -> Vec<PathBuf> {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let own = name(dir);
    let project = own.split(WORKTREE_MARK).next().unwrap_or_default();
    let prefix = format!("{project}{WORKTREE_MARK}");
    let others = dir.parent().and_then(|root| std::fs::read_dir(root).ok()).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| {
        let n = name(p);
        n != own && (n == project || n.starts_with(&prefix))
    });
    std::iter::once(dir.to_path_buf()).chain(others).collect()
}

/// The newest `n` session files of the same project as `session_file` (worktrees included), newest first.
pub fn sibling_sessions(session_file: &Path, n: usize) -> Vec<PathBuf> {
    let Some(dir) = session_file.parent() else { return Vec::new() };
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = project_history_dirs(dir)
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|rd| rd.flatten())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.0));
    v.into_iter().take(n).map(|(_, p)| p).collect()
}

/// Mean friction over the folder's recent sessions (the baseline recorded when a proposal is accepted).
pub fn folder_friction(session_file: &Path) -> Option<f32> {
    let s: Vec<SessionSignals> = sibling_sessions(session_file, crate::inbox::METRIC_SESSIONS).iter().map(|p| signals::from_file(p)).collect();
    mean_friction(&s)
}

/// Fewest sessions since an accepted change before an "after" figure is shown.
pub const MIN_AFTER_SESSIONS: usize = 3;

/// Mean friction over the folder's sessions last written after `since_unix_ms` (an accept time), with how many there
/// were (at most [`crate::inbox::METRIC_SESSIONS`], newest first). `None` until [`MIN_AFTER_SESSIONS`] exist.
pub fn friction_since(session_file: &Path, since_unix_ms: u64) -> Option<(f32, usize)> {
    let since = std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(since_unix_ms))?;
    let s: Vec<SessionSignals> = sibling_sessions(session_file, 200)
        .iter()
        .filter(|p| std::fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|t| t > since))
        .take(crate::inbox::METRIC_SESSIONS)
        .map(|p| signals::from_file(p))
        .collect();
    if s.len() < MIN_AFTER_SESSIONS {
        return None;
    }
    mean_friction(&s).map(|m| (m, s.len()))
}

/// Sessions a sentence or a friction must show up in before it counts as recurring.
const RECURRING_MIN_SESSIONS: usize = 3;
/// Typed sentences, friction patterns and answers offered to one retro, at most each.
const MAX_TYPED: usize = 10;
const MAX_FRICTION: usize = 6;
const MAX_ANSWERS: usize = 12;
/// Routines offered to one retro, at most.
const MAX_ROUTINES: usize = 2;
/// Sessions looked through for answered questions (most ask none) and for routines.
const ASKING_SIBLINGS: usize = 100;

/// What recurs across the folder's newest [`SIBLINGS`] sessions (worktrees included): sentences typed in several
/// of them, then friction met in several of them; then what the user recently chose when asked, and the commands run
/// one after another again and again. This is what a single session's retro cannot see.
pub fn recurring_in_folder(session_file: &Path) -> Vec<signals::Recurring> {
    let files = sibling_sessions(session_file, SIBLINGS);
    let turns: Vec<Vec<String>> = files.iter().map(|p| signals::user_turns(p)).collect();
    let sigs: Vec<SessionSignals> = files.iter().map(|p| signals::from_file(p)).collect();
    let typed = signals::repeated_instructions(&turns, RECURRING_MIN_SESSIONS).into_iter().take(MAX_TYPED).map(|(s, n)| signals::Recurring::typed(s, n));
    let wider = sibling_sessions(session_file, ASKING_SIBLINGS);
    let asked: Vec<_> = wider.iter().map(|p| crate::answers::of_file(p)).collect();
    typed
        .chain(signals::recurring_friction(&sigs, RECURRING_MIN_SESSIONS).into_iter().take(MAX_FRICTION))
        .chain(crate::answers::for_retro(&asked, RECURRING_MIN_SESSIONS, MAX_ANSWERS))
        .chain(crate::routines::in_files(&wider).iter().take(MAX_ROUTINES).map(crate::routines::Routine::as_recurring))
        .collect()
}

/// Run a retro on `session_file` (a `<id>.jsonl` from the CLI's history) for project `folder` (a worktree counts as its
/// project), and add its proposals to the inbox at `inbox_path`. The inbox is re-read just before writing, so a long retro does not overwrite
/// decisions made meanwhile. What ccx itself should handle goes to the task file at `tasks_path`; `None` (ccx's source is
/// not here) = not asked for.
pub fn retro_session(session_file: &Path, folder: &Path, inbox_path: &Path, tasks_path: Option<&Path>, run: &dyn RetroRunner) -> Result<RetroReport, String> {
    let sig = signals::from_file(session_file);
    let repeated = if sig.evidence.is_empty() { Vec::new() } else { recurring_in_folder(session_file) };
    retro_signals(sig, repeated, folder, inbox_path, tasks_path, run, None)
}

/// Run a retro on a saved Codex thread (its `thread/read` entries). Same proposals and inbox as [`retro_session`];
/// recurrence across sibling sessions is not looked for (Codex threads are not read from disk). Any runner reviews it.
pub fn retro_thread(thread_id: &str, entries: &[ccx_proto::codex::ThreadEntry], folder: &Path, inbox_path: &Path, tasks_path: Option<&Path>, run: &dyn RetroRunner) -> Result<RetroReport, String> {
    let sig = signals::from_thread(thread_id, entries);
    retro_signals(sig, Vec::new(), folder, inbox_path, tasks_path, run, Some("Codex"))
}

fn retro_signals(mut sig: SessionSignals, mut repeated: Vec<signals::Recurring>, folder: &Path, inbox_path: &Path, tasks_path: Option<&Path>, run: &dyn RetroRunner, product: Option<&str>) -> Result<RetroReport, String> {
    let folder = &ccx_history::project_of(folder);
    // A failure that had a retro of its own was looked at with every example there was: not again from one session.
    let before = Inbox::load(inbox_path);
    let done = |e: &signals::Evidence| crate::failures::key_of(e).is_some_and(|k| before.failure_reviewed(folder, &k));
    sig.evidence.retain(|e| !done(e));
    repeated.retain(|r| !done(&r.as_evidence()));
    // Nor a routine something was already proposed for, however it was decided: it would be offered for as long as it
    // is in the history.
    let proposed = crate::targets::of_evidence(&before.items.iter().filter(|p| p.folder == *folder).flat_map(|p| p.evidence.clone()).collect::<Vec<_>>());
    repeated.retain(|r| r.source != signals::Source::Routine || crate::targets::of_evidence(&[r.as_evidence()]).is_disjoint(&proposed));
    if sig.evidence.is_empty() {
        // Still a retro of this session: record it so one is not suggested afterwards.
        let mut inbox = Inbox::load(inbox_path);
        inbox.add_from_retro(folder, &sig, &[], Vec::new());
        inbox.save(inbox_path).map_err(|e| format!("could not save the inbox: {e}"))?;
        return Ok(RetroReport { signals: sig, added: 0, tasks: 0, cost_usd: 0.0 });
    }
    let claude_md = std::fs::read_to_string(folder.join("CLAUDE.md")).ok();
    let rejected = before.rejected_for(folder);
    let accepted = before.accepted_for(folder);
    let skills = crate::skills::project_skills(folder);
    let filed = tasks_path.map(|p| Tasks::load(p).known());
    let p = prompt(&RetroInput { folder, signals: &sig, repeated: &repeated, claude_md: claude_md.as_deref(), rejected: &rejected, accepted: &accepted, skills: &skills, product, ccx_tasks: filed.as_deref() });
    let evidence_count = sig.evidence.len() + repeated.len();
    let mut out = run.run_retro(&p, evidence_count)?;
    crate::inbox::vet(claude_md.as_deref(), &mut out.proposals);
    let (for_ccx, proposals): (Vec<_>, Vec<_>) = out.proposals.into_iter().partition(|d| d.kind == ProposalKind::CcxFeature);
    let mut inbox = Inbox::load(inbox_path);
    let added = inbox.add_from_retro(folder, &sig, &repeated, proposals);
    inbox.save(inbox_path).map_err(|e| format!("could not save the inbox: {e}"))?;
    let filed = file_tasks(tasks_path, folder, for_ccx, |n| {
        let i = n.checked_sub(1)?;
        sig.evidence.get(i).map(|e| e.excerpt.clone()).or_else(|| repeated.get(i - sig.evidence.len()).map(|r| r.as_evidence().excerpt))
    })?;
    Ok(RetroReport { signals: sig, added, tasks: filed, cost_usd: out.cost_usd })
}

/// File what a retro found for ccx itself as tasks, each with the evidence it cites (`quote` turns a number into its
/// text). Returns how many were filed.
pub(crate) fn file_tasks(tasks_path: Option<&Path>, folder: &Path, drafts: Vec<crate::retro::Draft>, quote: impl Fn(usize) -> Option<String>) -> Result<usize, String> {
    let Some(path) = tasks_path.filter(|_| !drafts.is_empty()) else { return Ok(0) };
    let mut tasks = Tasks::load(path);
    let mut filed = 0;
    for d in drafts {
        let evidence = d.evidence.iter().filter_map(|n| quote(*n)).collect();
        filed += usize::from(tasks.file(NewTask { source: Source::Retro, text: d.text, why: d.why, evidence, folder: Some(folder.to_path_buf()) }));
    }
    tasks.save(path).map_err(|e| format!("could not save the tasks for ccx: {e}"))?;
    Ok(filed)
}

/// The folder a session ran in: the `cwd` of its first line that has one.
pub fn session_cwd(session_file: &Path) -> Option<PathBuf> {
    let f = std::fs::File::open(session_file).ok()?;
    for line in ccx_history::lines_lossy(std::io::BufReader::new(f)).take(200) {
        if !line.contains("\"cwd\"") {
            continue;
        }
        if let Some(c) = serde_json::from_str::<serde_json::Value>(&line).ok().and_then(|v| v.get("cwd")?.as_str().map(PathBuf::from)) {
            return Some(c);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retro::RetroRun;
    use std::time::Duration;

    #[test]
    fn sibling_sessions_include_the_projects_worktrees() {
        let d = tempfile::tempdir().unwrap();
        for (dir, file) in [("C--repo", "a"), ("C--repo--claude-worktrees-w1", "b"), ("C--repo--claude-worktrees-w2", "c"), ("C--repo-other", "x")] {
            std::fs::create_dir_all(d.path().join(dir)).unwrap();
            std::fs::write(d.path().join(dir).join(format!("{file}.jsonl")), "").unwrap();
        }
        for start in ["C--repo/a.jsonl", "C--repo--claude-worktrees-w1/b.jsonl"] {
            let mut got: Vec<String> = sibling_sessions(&d.path().join(start), 10).iter().map(|p| p.file_stem().unwrap().to_string_lossy().into_owned()).collect();
            got.sort();
            assert_eq!(got, ["a", "b", "c"], "{start}");
        }
    }

    #[test]
    fn a_retro_gets_the_answers_once_three_sessions_asked_and_the_rule_from_them_is_measurable() {
        let d = tempfile::tempdir().unwrap();
        let asked = |name: &str, n: u32| {
            let question = format!("How much of part {n}?");
            let l = [
                serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t","name":"AskUserQuestion","input":{"questions":[{"header":"Scope","question":question,"options":[{"label":"Core (Recommended)"},{"label":"All of it"}]}]}}]}}),
                serde_json::json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t","content":format!("Your questions have been answered: \"{question}\"=\"All of it\". You can now continue with these answers in mind.")}]}}),
            ];
            let f = d.path().join(name);
            std::fs::write(&f, l.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
            f
        };
        let first = asked("a.jsonl", 1);
        asked("b.jsonl", 2);
        let answers = |f: &Path| recurring_in_folder(f).into_iter().filter(|r| r.source == signals::Source::Answer).collect::<Vec<_>>();
        assert!(answers(&first).is_empty(), "two sessions are too few");
        asked("c.jsonl", 3);
        let got = answers(&first);
        assert_eq!(got.len(), 3);
        assert!(got[0].excerpt.contains("All of it (not the recommended \"Core (Recommended)\")"), "{}", got[0].excerpt);
        // An accepted preference is measured by whether sessions still ask such a question.
        let want = crate::targets::of_evidence(&[got[0].as_evidence()]);
        assert_eq!(want.iter().collect::<Vec<_>>(), ["asked|scope"]);
        assert!(signals::from_file(&first).signatures.contains("asked|scope"));
    }

    #[test]
    fn a_routine_reaches_the_retro_once_and_a_change_for_it_is_measurable() {
        let d = tempfile::tempdir().unwrap();
        let ran = |name: &str| {
            let call = |id: &str, cmd: &str| {
                [
                    serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":id,"name":"Bash","input":{"command":cmd}}]}}),
                    serde_json::json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":"ok"}]}}),
                ]
            };
            let l = [call("1", "dotnet build"), call("2", "dotnet test"), call("3", "git add x")].concat();
            let f = d.path().join(name);
            std::fs::write(&f, l.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
            f
        };
        let first = ran("a.jsonl");
        ran("b.jsonl");
        ran("c.jsonl");
        let got: Vec<_> = recurring_in_folder(&first).into_iter().filter(|r| r.source == signals::Source::Routine).collect();
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].excerpt.starts_with("dotnet build → dotnet test → git add (3 separate calls"), "{}", got[0].excerpt);
        let want = crate::targets::of_evidence(&[got[0].as_evidence()]);
        assert_eq!(want.len(), 1);
        assert!(signals::from_file(&first).signatures.is_superset(&want.into_iter().collect()), "a session that goes through it hits it");
    }

    #[test]
    fn friction_since_needs_enough_newer_sessions() {
        let d = tempfile::tempdir().unwrap();
        let mk = |n: &str, text: &str| {
            let l = [
                serde_json::json!({"type":"user","message":{"role":"user","content":"build it"}}),
                serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}),
                serde_json::json!({"type":"user","message":{"role":"user","content":text}}),
            ];
            let f = d.path().join(n);
            std::fs::write(&f, l.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
            f
        };
        let first = mk("a.jsonl", "No, do it differently.");
        assert_eq!(friction_since(&first, 0).map(|x| x.1), None, "one session is too few");
        mk("b.jsonl", "thanks");
        mk("c.jsonl", "No, wrong.");
        let (m, n) = friction_since(&first, 0).unwrap();
        assert_eq!(n, 3);
        assert!((m - 2.0 / 3.0).abs() < 0.01, "{m}");
        assert_eq!(friction_since(&first, u64::MAX / 4), None, "nothing is newer than the far future");
    }

    #[test]
    fn a_codex_thread_gives_the_same_signals_and_an_empty_one_still_records_a_retro() {
        use ccx_proto::codex::ThreadEntry;
        let entries = vec![
            ThreadEntry::User("build it".into()),
            ThreadEntry::Assistant("I ran cargo build.".into()),
            ThreadEntry::User("No, use rtk cargo build.".into()),
            ThreadEntry::Tool { id: "1".into(), name: "Bash".into(), input: serde_json::json!({"command": "cargo build"}), result: Some("error".into()), is_error: true },
        ];
        let s = signals::from_thread("t1", &entries);
        assert_eq!(s.session_id, "t1");
        assert_eq!(s.user_turns, 2);
        assert_eq!(s.tool_calls, 1);
        assert_eq!(s.count(crate::signals::Kind::Correction), 1);
        assert_eq!(s.count(crate::signals::Kind::ToolError), 1);
        let d = tempfile::tempdir().unwrap();
        let inbox = d.path().join("improvements.json");
        let run = RetroRun { program: "unused".into(), model: "haiku".into(), max_budget_usd: 0.1, timeout: Duration::from_secs(1), cwd: d.path().join("retro"), account: None, ledger: None, spend: None };
        let r = retro_thread("t2", &[ThreadEntry::User("hi".into())], d.path(), &inbox, None, &run).unwrap();
        assert_eq!(r.added, 0);
    }

    /// End to end against mock-claude: history file → signals → retro → inbox. Skipped when mock-claude is not built.
    #[test]
    fn retro_session_with_mock_claude_fills_the_inbox() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("D:/ccx-target"));
        let mock = target.join("debug").join("mock-claude.exe");
        if !mock.exists() {
            eprintln!("skipped: {} not built", mock.display());
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let hist = d.path().join("hist");
        std::fs::create_dir_all(&hist).unwrap();
        let cwd = repo.display().to_string();
        let lines = [
            serde_json::json!({"type":"user","cwd":cwd,"message":{"role":"user","content":"build it"}}),
            serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"I ran cargo build."}]}}),
            serde_json::json!({"type":"user","cwd":cwd,"message":{"role":"user","content":"No, use rtk cargo build."}}),
        ];
        let file = hist.join("s1.jsonl");
        std::fs::write(&file, lines.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
        assert_eq!(session_cwd(&file).unwrap(), repo);
        let inbox = d.path().join("improvements.json");
        let run = RetroRun { program: mock, model: "haiku".into(), max_budget_usd: 0.1, timeout: Duration::from_secs(30), cwd: d.path().join("retro"), account: None, ledger: None, spend: None };
        let tasks = d.path().join("ccx_tasks.json");
        let r = retro_session(&file, &repo, &inbox, Some(&tasks), &run).unwrap();
        assert_eq!((r.added, r.tasks), (2, 1), "{r:?}");
        let filed = Tasks::load(&tasks);
        assert_eq!((filed.items[0].source, filed.items[0].evidence[0].as_str()), (Source::Retro, "No, use rtk cargo build."));
        assert_eq!(r.signals.count(crate::signals::Kind::Correction), 1);
        let ib = Inbox::load(&inbox);
        assert_eq!(ib.pending().count(), 2);
        // Running it again adds nothing new.
        assert_eq!(retro_session(&file, &repo, &inbox, Some(&tasks), &run).map(|r| (r.added, r.tasks)).unwrap(), (0, 0));
        // Without ccx's source to work on, none is filed.
        std::fs::remove_file(&tasks).unwrap();
        assert_eq!(retro_session(&file, &repo, &inbox, None, &run).unwrap().tasks, 0);
        assert!(!tasks.exists());
    }
}
