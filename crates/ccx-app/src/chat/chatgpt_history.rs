//! Saved ChatGPT conversations: listing, opening, searching and archiving them. Codex keeps them; ccx asks its
//! app-server (`ccx_session::codex_history`) and never reads its files.

use super::*;
use ccx_proto::codex::{ThreadEntry, ThreadSummary, ThreadTurn};
use ccx_session::codex_history::{self, Codex};
use std::collections::BTreeSet;

/// Saved ChatGPT threads listed per folder at first, and added by each "Show older ChatGPT sessions" click at the end of the list.
pub(super) const CODEX_PAGE: u32 = 30;

/// A saved Codex thread has no file: its `SessionInfo::path` is this prefix and the thread id.
const CODEX_PATH_PREFIX: &str = "codex-thread:";

/// Where a saved thread opens, other than at its end.
#[derive(Debug, Clone, Default)]
pub(super) struct OpenAt {
    /// Continue in a copy that ends after this turn: its id, and what it was asked.
    pub turn: Option<(String, String)>,
    /// Scroll to the first row with this text (lower case).
    pub find: Option<String>,
}

pub(super) fn is_codex_thread(path: &std::path::Path) -> bool {
    path.to_str().is_some_and(|p| p.starts_with(CODEX_PATH_PREFIX))
}

impl ChatView {
    /// Each login's Codex (Codex's own first), once ChatGPT was used in this run of ccx: until then nothing starts
    /// `codex` to list saved threads or look hook trust up. Never in tests, where nobody asked for the list.
    pub(super) fn codex_programs(&self) -> Vec<(u32, Codex)> {
        if cfg!(test) || !self.codex_used {
            return Vec::new();
        }
        self.chatgpt_login_ids().into_iter().filter_map(|n| Some((n, self.codex_for(n)?))).collect()
    }

    /// A ChatGPT session on screen or running counts as using ChatGPT. Called once per frame, so every way of getting
    /// one (the default agent, a pick, a saved thread, a workflow, a hot reload) is covered.
    pub(super) fn note_codex_use(&mut self, cx: &mut Context<Self>) {
        let codex = ccx_session::Agent::Codex;
        if !self.codex_used && (self.agent == codex || self.parked.iter().any(|p| p.agent == codex)) {
            self.use_codex(cx);
        }
    }

    /// ChatGPT is in use from here on: look its hook trust up ahead of the first message, list its saved threads and
    /// ask who is signed in the next time that is shown.
    pub(super) fn use_codex(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.codex_used, true) {
            return;
        }
        self.warm_codex_trust();
        self.refresh_saved(cx);
        self.provider_recheck();
        cx.notify();
    }

    /// Whether the sidebar offers to list saved ChatGPT threads: some exist and `codex` was not started for them yet.
    pub(super) fn offers_chatgpt_history(&self) -> bool {
        !self.codex_used && self.state.agents.values().any(|k| k == "codex")
    }

    /// The `codex` program, if there is one. The mock stands in under `--mock` and in tests.
    pub(super) fn codex_bin(&self) -> Option<Codex> {
        if self.opts.claude.file_stem().is_some_and(|s| s == "mock-claude") {
            return Some(self.opts.claude.clone().into());
        }
        if cfg!(test) { None } else { ccx_proc::resolve_program(ccx_session::Agent::Codex.cli()).map(Codex::from) }
    }

    /// Whether session `id` (live or saved) is a ChatGPT one.
    pub(super) fn is_chatgpt(&self, id: &str) -> bool {
        self.state.agent_key(id) == Some("codex") || (self.agent == ccx_session::Agent::Codex && self.current_session_id().as_deref() == Some(id))
    }

    /// Open a saved Codex thread: its turns come from `thread/read` on a worker thread; the next message resumes it.
    pub(super) fn open_codex_thread(&mut self, info: ccx_history::SessionInfo, at: OpenAt, cx: &mut Context<Self>) {
        // A thread lives in the folder of the login it ran on, and only that login's Codex can resume it.
        let login = path_login(&info.path).unwrap_or_else(|| self.state.codex_login_of(&info.id));
        if self.state.set_codex_login_of(&info.id, login) {
            self.save_state();
        }
        // A separate copy that was removed: the conversation goes on in the project's folder.
        let gone = chips::is_session_worktree(&info.env.id) && !info.env.id.is_dir();
        self.new_session(if gone { ccx_history::project_of(&info.env.id) } else { info.env.id.clone() }, cx);
        if self.agent != ccx_session::Agent::Codex {
            self.session = None;
            self.agent = ccx_session::Agent::Codex;
        }
        self.codex_login = login;
        self.live_from = self.transcript.items.len();
        self.resume = Some(info.id.clone());
        if let Some((turn, _)) = &at.turn {
            self.resume_at = Some(turn.clone());
            self.pending_fork = Some((info.id.clone(), turn.clone()));
        }
        self.worktree = false;
        self.outbox = Default::default();
        self.load_draft(cx);
        self.read_codex_thread(self.uid, info.id, at, cx);
    }

    /// Fill session `uid` with a saved thread's rows, as long as nothing was sent in it yet.
    pub(super) fn read_codex_thread(&mut self, uid: u64, id: String, at: OpenAt, cx: &mut Context<Self>) {
        cx.notify();
        let Some(codex) = self.codex_for(self.state.codex_login_of(&id)) else { return };
        cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { codex_history::read_turns(&codex, &id).map_err(|e| e.to_string()) }).await;
            let _ = this.update(cx, |this, cx| {
                let find = at.find.clone();
                let shown = this.with_session(uid, |v| v.show_codex_turns(read, at)).unwrap_or(false);
                if let Some(ix) = find.filter(|_| shown && this.uid == uid).and_then(|f| this.find_text(&f)) {
                    this.scroll_to_item(ix, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether the rows went in.
    fn show_codex_turns(&mut self, read: Result<Vec<ThreadTurn>, String>, at: OpenAt) -> bool {
        if self.turns > 0 || self.transcript.items.len() != self.live_from {
            return false;
        }
        let mut turns = match read {
            Ok(t) => t,
            Err(e) => {
                self.toast(Notice::Error(format!("Could not read that ChatGPT conversation: {e}")));
                return false;
            }
        };
        if let Some(i) = at.turn.as_ref().and_then(|(id, _)| turns.iter().position(|t| t.id == *id)) {
            turns.truncate(i + 1);
        }
        self.turn_end.extend(push_turns(&mut self.transcript, &mut self.user_images, turns).map(|id| (0, id)));
        if let Some((_, label)) = at.turn {
            self.transcript.push_notice(Notice::Info(format!("Your next message continues from “{label}” in a new forked session. Files on disk are unchanged.")));
        }
        self.live_from = self.transcript.items.len();
        true
    }
}

/// Add saved turns to a transcript; the id of the last one, which a copy up to here ends with.
pub(super) fn push_turns(t: &mut Transcript, user_images: &mut super::images::UserImages, turns: Vec<ThreadTurn>) -> Option<String> {
    let last = turns.last().map(|t| t.id.clone()).filter(|id| !id.is_empty());
    // Codex saves a time per turn, not per item: what was asked gets its start, the rest its end.
    let time = |secs: Option<u64>| secs.map(|s| std::time::UNIX_EPOCH + Duration::from_secs(s));
    // The row of the latest user message, which its images follow.
    let mut said = 0;
    for turn in turns {
        let (asked, answered) = (time(turn.started), time(turn.ended.or(turn.started)));
        for e in turn.entries {
            t.saved_at = if matches!(e, ThreadEntry::User(_)) { asked } else { answered };
            match e {
                ThreadEntry::User(text) => {
                    said = t.items.len();
                    push_saved_user(t, &text);
                }
                ThreadEntry::Pictures(images) => super::images::attach_saved(user_images, said, &images),
                ThreadEntry::Assistant(text) => t.push_history_text(&text),
                ThreadEntry::Thinking(text) => t.push_history_thinking(text),
                ThreadEntry::Tool { id, name, input, result, is_error } => t.push_history_tool(&id, &name, input, result, is_error),
            }
        }
    }
    t.saved_at = None;
    last
}

/// A thread's turns as the lines the branch tree is built from. A copied thread keeps the ids of the turns it took
/// over, so the tree joins the two where they split.
pub(super) fn thread_lines(turns: &[ThreadTurn]) -> Vec<ccx_history::Line> {
    let mut out: Vec<ccx_history::Line> = Vec::new();
    for t in turns {
        let parent = out.last().map(|l| l.uuid.clone());
        let ask = format!("{}/ask", t.id);
        let prompt = t.prompt().map(|p| ccx_log::clip(p.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(""), 90).to_string());
        out.push(ccx_history::Line { uuid: ask.clone(), parent, prompt, assistant: false });
        out.push(ccx_history::Line { uuid: t.id.clone(), parent: Some(ask), prompt: None, assistant: true });
    }
    out
}

/// The saved Codex threads of login `login` started in `folder` or in one of the worktrees `copies` of it, as sidebar rows,
/// and whether there are older ones. `None` when `codex` cannot be asked.
pub(super) fn codex_saved(codex: &Codex, login: u32, folder: &std::path::Path, copies: &BTreeSet<PathBuf>, limit: u32) -> Option<(Vec<ccx_history::SessionInfo>, bool)> {
    let folders: Vec<&std::path::Path> = std::iter::once(folder).chain(copies.iter().map(PathBuf::as_path).filter(|c| ccx_history::project_of(c) == folder)).collect();
    let (threads, next) = codex_history::list_threads_page(codex, &folders, limit, None, None).inspect_err(|e| ccx_log::warn!("codex thread list failed: {e}")).ok()?;
    let row = |t: ThreadSummary| {
        let own = std::path::Path::new(&t.cwd);
        let env = ccx_history::Environment::from_path(if chips::is_session_worktree(own) { own } else { folder });
        thread_info(t, env, login)
    };
    Some((threads.into_iter().map(row).collect(), next.is_some()))
}

/// The ChatGPT rows of the list shown before whose login could not be asked, so a slow `codex` removes nothing.
pub(super) fn carried_over(old: &[ccx_history::SessionInfo], failed: impl Fn(u32) -> bool) -> Vec<ccx_history::SessionInfo> {
    old.iter().filter(|s| is_codex_thread(&s.path) && failed(path_login(&s.path).unwrap_or(0))).cloned().collect()
}

/// A saved thread of login `login` as a session row.
fn thread_info(t: ThreadSummary, env: ccx_history::Environment, login: u32) -> ccx_history::SessionInfo {
    ccx_history::SessionInfo {
        path: thread_path_on(&t.id, login),
        env,
        title: t.title(),
        renamed: t.name.as_deref().is_some_and(|n| !n.trim().is_empty()),
        last_prompt: Some(t.preview.clone()).filter(|p| !p.is_empty()),
        modified: std::time::UNIX_EPOCH + Duration::from_secs(t.updated_at.max(0) as u64),
        bytes: 0,
        id: t.id,
    }
}

pub(super) fn thread_path(id: &str) -> PathBuf {
    thread_path_on(id, 0)
}

/// The row path of thread `id` of login `login`: `codex-thread:<id>`, with `@<login>` for an extra login.
pub(super) fn thread_path_on(id: &str, login: u32) -> PathBuf {
    match login {
        0 => PathBuf::from(format!("{CODEX_PATH_PREFIX}{id}")),
        n => PathBuf::from(format!("{CODEX_PATH_PREFIX}{id}@{n}")),
    }
}

/// The login a thread row's path names; `None` when it names none (then the recorded one applies).
pub(super) fn path_login(path: &std::path::Path) -> Option<u32> {
    path.to_str()?.strip_prefix(CODEX_PATH_PREFIX)?.rsplit_once('@')?.1.parse().ok()
}

/// Saved ChatGPT threads (any folder) that contain `query` in a message, then those with it in the title only. Codex
/// searches its own history, so ccx keeps no index of it. Empty when `codex` cannot be asked.
pub(super) fn codex_search(codex: &Codex, login: u32, query: &str) -> Vec<ccx_history::SearchHit> {
    let hit = |t: ThreadSummary, snippet: String| {
        let env = ccx_history::Environment::from_path(std::path::Path::new(&t.cwd));
        ccx_history::SearchHit { session: thread_info(t, env, login), snippet }
    };
    // The message search is an experimental call: without it, titles still match.
    let mut out: Vec<_> = codex_history::search_text(codex, query, 50)
        .inspect_err(|e| ccx_log::warn!("codex message search failed: {e}"))
        .unwrap_or_default()
        .into_iter()
        .map(|h| hit(h.thread, around(&h.snippet, query, 160)))
        .collect();
    match codex_history::list_threads_page(codex, &[], 50, None, Some(query)) {
        Ok((threads, _)) => {
            for t in threads {
                if !out.iter().any(|h| h.session.id == t.id) {
                    let preview = t.preview.clone();
                    out.push(hit(t, preview));
                }
            }
        }
        Err(e) => ccx_log::warn!("codex thread search failed: {e}"),
    }
    out
}

/// Byte range of `query` in `text`, ignoring ASCII case.
fn find_ci(text: &str, query: &str) -> Option<(usize, usize)> {
    let q = query.trim();
    let i = text.to_ascii_lowercase().find(&q.to_ascii_lowercase()).filter(|_| !q.is_empty())?;
    Some((i, i + q.len()))
}

/// `text` on one line, cut to about `max` characters around the match.
fn around(text: &str, query: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let at = find_ci(&line, query).map_or(0, |m| line[..m.0].chars().count());
    let from = at.saturating_sub(max / 3);
    let cut: String = line.chars().skip(from).take(max).collect();
    format!("{}{cut}{}", if from > 0 { "…" } else { "" }, if from + max < line.chars().count() { "…" } else { "" })
}

/// The `Hit::kind` of a saved ChatGPT thread in the global search overlay.
pub(super) const CODEX_HIT_KIND: &str = "codex_thread";

/// Overlay hits for saved ChatGPT threads that match `query`: only for plain words (a filter such as `tool:` or
/// `file:` means the index, which has no ChatGPT rows). Empty when `codex` cannot be asked.
pub(super) fn codex_overlay_hits(codex: &Codex, login: u32, query: &str) -> Vec<ccx_index::Hit> {
    let parsed = ccx_index::parse_query(query);
    let words = parsed.terms.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join(" ");
    let plain = ccx_index::Query { terms: parsed.terms.clone(), ..Default::default() };
    if words.trim().is_empty() || parsed != plain {
        return Vec::new();
    }
    codex_search(codex, login, &words).into_iter().map(|h| codex_hit(&h.session, &h.snippet, &words)).collect()
}

/// A saved thread as an overlay hit: the title stands in for the project name, the match is marked like the index
/// marks it, and `uuid` carries the login (`@<n>`) for an extra one.
fn codex_hit(s: &ccx_history::SessionInfo, snippet: &str, query: &str) -> ccx_index::Hit {
    let snippet = match find_ci(snippet, query) {
        Some((a, b)) => format!("{}«{}»{}", &snippet[..a], &snippet[a..b], &snippet[b..]),
        None => snippet.to_owned(),
    };
    ccx_index::Hit {
        session: s.id.clone(),
        env: s.env.id.display().to_string(),
        env_name: s.title.clone(),
        ts: s.modified.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64),
        role: "user".into(),
        kind: CODEX_HIT_KIND.into(),
        tool: String::new(),
        uuid: path_login(&s.path).map_or(String::new(), |n| format!("@{n}")),
        snippet,
    }
}

/// The saved-session row a ChatGPT overlay hit opens.
pub(super) fn codex_hit_info(hit: &ccx_index::Hit) -> ccx_history::SessionInfo {
    ccx_history::SessionInfo {
        path: thread_path_on(&hit.session, hit.uuid.strip_prefix('@').and_then(|n| n.parse().ok()).unwrap_or(0)),
        env: ccx_history::Environment::from_path(&hit.env),
        title: hit.env_name.clone(),
        renamed: false,
        last_prompt: None,
        modified: std::time::UNIX_EPOCH + Duration::from_secs(hit.ts.max(0) as u64),
        bytes: 0,
        id: hit.session.clone(),
    }
}

/// Add `threads` to a folder's list, newest first with archived rows last (the order `recent_sessions` returns).
pub(super) fn merge_codex_threads(list: &mut Vec<ccx_history::SessionInfo>, threads: Vec<ccx_history::SessionInfo>, archived: impl Fn(&str) -> bool) {
    if threads.is_empty() {
        return;
    }
    list.extend(threads);
    list.sort_by(|a, b| archived(&a.id).cmp(&archived(&b.id)).then(b.modified.cmp(&a.modified)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn row(id: &str, at: u64) -> ccx_history::SessionInfo {
        ccx_history::SessionInfo {
            id: id.into(),
            path: PathBuf::from(format!("{CODEX_PATH_PREFIX}{id}")),
            env: ccx_history::Environment::from_path("C:\\p"),
            title: id.into(),
            renamed: false,
            last_prompt: None,
            modified: std::time::UNIX_EPOCH + Duration::from_secs(at),
            bytes: 0,
        }
    }

    #[test]
    fn codex_rows_merge_newest_first_with_archived_last() {
        let mut list = vec![row("c1", 50), row("c2", 10)];
        merge_codex_threads(&mut list, vec![row("x1", 30), row("x2", 99)], |id| id == "c1");
        assert_eq!(list.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["x2", "x1", "c2", "c1"]);
        assert!(is_codex_thread(&list[0].path));
        assert!(!is_codex_thread(std::path::Path::new("C:\\Users\\x\\.claude\\projects\\p\\a.jsonl")));
    }

    #[test]
    fn a_login_that_cannot_be_asked_keeps_its_rows() {
        let mut claude = row("a", 1);
        claude.path = PathBuf::from("C:\\p\\a.jsonl");
        let mut other = row("x1", 2);
        other.path = thread_path_on("x1", 1);
        let old = [claude, row("x0", 3), other];
        let ids = |login| carried_over(&old, |n| n == login).into_iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!((ids(0), ids(1), ids(2)), (vec!["x0".to_owned()], vec!["x1".to_owned()], vec![]));
    }

    fn turn(id: &str, ask: &str) -> ThreadTurn {
        ThreadTurn { id: id.into(), started: Some(60), ended: Some(65), entries: vec![ThreadEntry::User(ask.into()), ThreadEntry::Assistant(format!("re {ask}"))] }
    }

    #[test]
    fn saved_turns_become_rows_and_name_the_turn_a_copy_ends_with() {
        let mut t = Transcript::new(None);
        assert_eq!(push_turns(&mut t, &mut Default::default(), vec![turn("t1", "q"), turn("t2", "[from audit (Claude)] look")]).as_deref(), Some("t2"));
        assert_eq!(t.items.len(), 4);
        assert!(matches!(&t.items[2], Item::Peer { name, text } if name == "audit" && text == "look"), "another session's words are not the person's");
        let secs: Vec<u64> = t.times.iter().map(|t| t.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()).collect();
        assert_eq!(secs, [60, 65, 60, 65], "reopened rows keep the time they were written");
        assert_eq!(push_turns(&mut t, &mut Default::default(), vec![]), None);
        t.push_user("new");
        assert!(t.times[4].elapsed().unwrap() < Duration::from_secs(60), "a new row is stamped now");
    }

    #[test]
    fn a_copied_thread_joins_the_tree_where_it_split() {
        let (parent, copy) = ([turn("t1", "one"), turn("t2", "two")], [turn("t1", "one"), turn("t3", "other")]);
        let forks = std::collections::BTreeMap::from([("B".to_owned(), ccx_history::Fork { parent: "A".into(), at: "t1".into(), ts: 1 })]);
        let t = ccx_history::Tree::build(&[("A".into(), thread_lines(&parent)), ("B".into(), thread_lines(&copy))], &forks, Some("B"));
        assert_eq!(t.nodes.iter().map(|n| (n.label.as_str(), n.reply.as_deref(), n.current)).collect::<Vec<_>>(), [("one", Some("t1"), true), ("two", Some("t2"), false), ("other", Some("t3"), true)]);
        assert_eq!(t.branch_points(), 1);
    }

    #[test]
    fn a_long_match_is_cut_around_the_words_and_marked() {
        let text = format!("{} the Parser breaks {}", "x ".repeat(200), "y ".repeat(200));
        let s = around(&text, "parser", 60);
        assert!(s.starts_with('…') && s.ends_with('…') && s.contains("the Parser breaks"), "{s}");
        assert!(codex_hit(&row("t", 1), &s, "parser").snippet.contains("the «Parser» breaks"));
        assert_eq!(around("a\n b", "zz", 60), "a b");
    }

    #[test]
    fn a_thread_summary_becomes_a_session_row_that_opens_as_a_codex_thread() {
        let r = serde_json::json!({"data": [{"id": "t9", "name": "Fix build", "preview": "why does it fail", "cwd": "C:\\p", "createdAt": 5, "updatedAt": 7}]});
        let t = ccx_proto::codex::parse_thread_list(&r).0.remove(0);
        let info = thread_info(t, ccx_history::Environment::from_path("C:\\p"), 0);
        assert!(is_codex_thread(&info.path));
        assert_eq!((info.id.as_str(), info.title.as_str(), info.renamed), ("t9", "Fix build", true));
        assert_eq!(info.last_prompt.as_deref(), Some("why does it fail"));
    }

    #[test]
    fn a_thread_overlay_hit_reopens_as_the_same_thread() {
        let hit = codex_hit(&row("t9", 7), "why does it fail", "it");
        assert_eq!((hit.kind.as_str(), hit.session.as_str(), hit.ts), (CODEX_HIT_KIND, "t9", 7));
        let info = codex_hit_info(&hit);
        assert!(is_codex_thread(&info.path));
        assert_eq!((info.id.as_str(), info.title.as_str()), ("t9", "t9"));
        assert_eq!(info.env.id, row("t9", 7).env.id);
        assert_eq!(path_login(&info.path), None, "Codex's own login");
    }

    /// A thread of an extra login keeps naming that login, through a search hit too, so it reopens there.
    #[test]
    fn a_thread_of_another_login_reopens_on_that_login() {
        let r = serde_json::json!({"data": [{"id": "t9", "name": null, "preview": "q", "cwd": "C:\\p", "createdAt": 5, "updatedAt": 7}]});
        let info = thread_info(ccx_proto::codex::parse_thread_list(&r).0.remove(0), ccx_history::Environment::from_path("C:\\p"), 2);
        assert!(is_codex_thread(&info.path));
        assert_eq!(path_login(&info.path), Some(2));
        let back = codex_hit_info(&codex_hit(&info, "q", "q"));
        assert_eq!((back.id.as_str(), path_login(&back.path)), ("t9", Some(2)));
    }

    #[test]
    fn filters_and_empty_queries_skip_the_chatgpt_thread_search() {
        let nowhere = Codex::from("D:/no-such-codex");
        for q in ["", "   ", "tool:Bash", "build file:chat.rs", "env:ccx role:user"] {
            assert!(codex_overlay_hits(&nowhere, 0, q).is_empty(), "{q}");
        }
    }
}
