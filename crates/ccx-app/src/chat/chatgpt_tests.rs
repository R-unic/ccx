//! ChatGPT sessions in the app, against the mock `codex app-server`: what differs from a Claude session, end to end.

use super::*;
use core::prelude::v1::test;

fn log(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("ccx-app-codex-{name}-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&p);
    p
}

fn logged(p: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(p).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// A window on a ChatGPT session whose turns the mock writes to `turns`.
fn open<'a>(cx: &'a mut TestAppContext, turns: &std::path::Path) -> (Entity<ChatView>, &'a mut VisualTestContext) {
    open_env(cx, vec![("MOCK_CLAUDE_TURNS_LOG".into(), turns.into())])
}

fn open_env(cx: &mut TestAppContext, env: Vec<(std::ffi::OsString, std::ffi::OsString)>) -> (Entity<ChatView>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    let opts = Arc::new(Options { claude: crate::test_mock::exe("mock-claude"), cwd: std::env::temp_dir(), env, model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, cx| v.set_agent(ccx_session::Agent::Codex, cx));
    (view, cx)
}

fn wait(view: &Entity<ChatView>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&ChatView) -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        view.update(cx, |v, cx| v.pump(cx));
        if view.read_with(cx, |v, _| done(v)) {
            return;
        }
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
}

fn idle(v: &ChatView) -> bool {
    !v.turn_active && !v.busy() && v.outbox.items.is_empty()
}

fn send(view: &Entity<ChatView>, cx: &mut VisualTestContext, text: &str) {
    assert!(view.update(cx, |v, cx| v.submit(text.into(), cx)), "{text} was not taken");
}

fn texts(turns: &std::path::Path) -> Vec<String> {
    logged(turns).iter().map(|t| t["input"].as_array().unwrap().last().unwrap()["text"].as_str().unwrap().to_owned()).collect()
}

fn users(v: &ChatView) -> Vec<String> {
    v.transcript.items.iter().filter_map(|i| if let Item::User { text } = i { Some(text.clone()) } else { None }).collect()
}

/// A plan is reviewed in the same panel as Claude's; approving it leaves plan mode and sends the go-ahead.
#[gpui::test]
fn a_plan_is_approved_with_a_message(cx: &mut TestAppContext) {
    let turns = log("plan");
    let (view, cx) = open(cx, &turns);
    view.update(cx, |v, cx| v.set_mode(PermissionMode::Plan, cx));
    send(&view, cx, "tidy the module");
    wait(&view, cx, "the plan", |v| idle(v) && !v.transcript.permissions.is_empty());
    view.update_in(cx, |v, w, cx| {
        v.plan_sync(cx);
        assert!(v.plan_showing());
        // A change is typed feedback: it goes out as the next message, still in plan mode.
        v.plan_keep_planning("shorter please".into(), w, cx);
        assert!(!v.plan_showing() && v.mode == PermissionMode::Plan);
    });
    wait(&view, cx, "the second plan", |v| idle(v) && v.turns == 2 && !v.transcript.permissions.is_empty());
    view.update_in(cx, |v, w, cx| {
        v.plan_sync(cx);
        v.plan_approve(PermissionMode::AcceptEdits, w, cx);
        assert!(v.transcript.permissions.is_empty());
    });
    wait(&view, cx, "the work", |v| idle(v) && v.turns == 3);
    let t = logged(&turns);
    assert_eq!(texts(&turns), ["tidy the module", "shorter please", "Implement the plan."]);
    assert_eq!(t.iter().map(|t| t["collaborationMode"]["mode"].as_str().unwrap()).collect::<Vec<_>>(), ["plan", "plan", "default"]);
    assert_eq!((t[2]["approvalPolicy"].as_str(), t[2]["sandboxPolicy"]["type"].as_str()), (Some("on-request"), Some("workspaceWrite")));
    view.read_with(cx, |v, _| {
        assert_eq!(v.mode, PermissionMode::AcceptEdits);
        assert!(v.transcript.items.iter().all(|i| !matches!(i, Item::Tool(t) if t.status != ToolStatus::Done)), "no plan row is left waiting");
    });
    let _ = std::fs::remove_file(&turns);
}

/// A question Codex asked without waiting is answered by the next message, shown once.
#[gpui::test]
fn a_question_is_answered_by_the_next_message(cx: &mut TestAppContext) {
    let turns = log("ask");
    let (view, cx) = open(cx, &turns);
    send(&view, cx, "a question please");
    wait(&view, cx, "the question", |v| idle(v) && !v.transcript.permissions.is_empty());
    view.update_in(cx, |v, w, cx| {
        v.ask_sync(cx);
        v.ask.as_mut().unwrap().pick(1);
        v.ask_submit(w, cx);
        assert!(v.transcript.permissions.is_empty() && !v.ask_showing());
    });
    wait(&view, cx, "the reply", |v| idle(v) && v.turns == 2);
    assert_eq!(texts(&turns), ["a question please", "Spaces"]);
    assert_eq!(view.read_with(cx, |v, _| users(v)), ["a question please", "Spaces"]);
    // Typing something else instead overtakes it.
    send(&view, cx, "another question");
    wait(&view, cx, "the second question", |v| idle(v) && !v.transcript.permissions.is_empty());
    send(&view, cx, "never mind");
    view.read_with(cx, |v, _| assert!(v.transcript.permissions.is_empty()));
    wait(&view, cx, "the end", idle);
    let _ = std::fs::remove_file(&turns);
}

/// Codex goes on working beside its question: the card is up during the turn, and the pick (or the skip) joins it.
#[gpui::test]
fn a_question_is_answered_into_the_running_turn(cx: &mut TestAppContext) {
    let (replies, threads) = (log("ask-running"), log("ask-thread"));
    let (view, cx) = open_env(cx, vec![("MOCK_CLAUDE_RESPONSES_LOG".into(), replies.clone().into()), ("MOCK_CLAUDE_THREADS_LOG".into(), threads.clone().into())]);
    for (n, skip) in [(1, false), (2, true)] {
        send(&view, cx, "a question, then wait");
        wait(&view, cx, "the question", |v| !v.transcript.permissions.is_empty());
        view.update_in(cx, |v, w, cx| {
            assert!(v.busy(), "the turn still runs");
            v.ask_sync(cx);
            if skip {
                v.ask_decline(w, cx);
            } else {
                v.ask.as_mut().unwrap().pick(1);
                v.ask_submit(w, cx);
            }
            assert!(v.transcript.permissions.is_empty() && !v.ask_showing());
        });
        wait(&view, cx, "the end of the turn", |v| idle(v) && v.turns == n);
    }
    // Only the answers: a Claude session warming up beside this one may log its own requests to the same file.
    let steered: Vec<Value> = logged(&replies).iter().filter(|p| p["input"].is_array()).map(|p| p["input"][0]["text"].clone()).collect();
    assert_eq!(steered.len(), 2);
    assert_eq!(steered[0], "Spaces");
    assert!(steered[1].as_str().unwrap().contains("declined to answer"));
    assert_eq!(view.read_with(cx, |v, _| users(v)), ["a question, then wait", "Spaces", "a question, then wait"]);
    assert!(logged(&threads)[0]["params"]["developerInstructions"].as_str().unwrap().contains("Never answer your own question"));
    let _ = std::fs::remove_file(&replies);
    let _ = std::fs::remove_file(&threads);
}

/// "Tell ChatGPT what to do instead": a refusal ends a Codex turn, so the words follow as a message.
#[gpui::test]
fn a_refusal_with_words_sends_them_next(cx: &mut TestAppContext) {
    let turns = log("deny");
    let (view, cx) = open(cx, &turns);
    send(&view, cx, "approve this");
    wait(&view, cx, "the request", |v| !v.transcript.permissions.is_empty());
    view.update(cx, |v, cx| {
        // The buttons are Codex's own choices, never a Claude permission rule.
        let s = &v.transcript.permissions[0].suggestions;
        assert_eq!(suggestions_label(cards::for_session(s)), "Allow for this session");
        assert!(codex_choice(s, "always").is_some());
        v.deny_with_message("use the other script".into(), cx);
    });
    wait(&view, cx, "the next turn", |v| idle(v) && v.turns == 2);
    assert_eq!(texts(&turns), ["approve this", "use the other script"]);
    let _ = std::fs::remove_file(&turns);
}

/// "Send now" on a queued message joins the running turn instead of stopping it.
#[gpui::test]
fn send_now_joins_the_running_turn(cx: &mut TestAppContext) {
    let turns = log("steer");
    let (view, cx) = open(cx, &turns);
    send(&view, cx, "wait for me");
    wait(&view, cx, "streaming", |v| v.transcript.is_streaming());
    view.update(cx, |v, cx| {
        v.enqueue("also this".into(), cx);
        v.send_now(0, cx);
        assert!(v.outbox.items.is_empty() && v.busy());
    });
    wait(&view, cx, "the end", idle);
    view.read_with(cx, |v, _| {
        assert_eq!(v.turns, 1, "one turn, not two");
        assert_eq!(users(v), ["wait for me", "also this"]);
        assert!(v.transcript.items.iter().all(|i| !matches!(i, Item::Notice(Notice::Info(n)) if n == "Interrupted")));
    });
    let _ = std::fs::remove_file(&turns);
}

/// Model and effort change on the running thread: no new session, no restart, and new sessions start with the picks.
#[gpui::test]
fn model_and_effort_change_in_place(cx: &mut TestAppContext) {
    let turns = log("model");
    let (view, cx) = open(cx, &turns);
    send(&view, cx, "ping");
    wait(&view, cx, "the first turn", |v| idle(v) && v.codex_models.is_some());
    let first = view.read_with(cx, |v, _| (v.uid, v.session.as_ref().unwrap().pid()));
    view.update(cx, |v, cx| {
        // As if the login had two models.
        let mut other = v.codex_models.as_ref().unwrap()[0].clone();
        (other.id, other.is_default, other.efforts) = ("gpt-other".into(), false, vec![("low".into(), String::new()), ("high".into(), String::new())]);
        v.codex_models.as_mut().unwrap().push(other);
        v.pick_codex_model("gpt-other", cx);
        v.set_codex_effort(Some("high".into()), cx);
    });
    send(&view, cx, "again");
    wait(&view, cx, "the second turn", |v| idle(v) && v.turns == 2);
    let t = logged(&turns);
    assert_eq!((t[1]["model"].as_str(), t[1]["effort"].as_str()), (Some("gpt-other"), Some("high")));
    view.update(cx, |v, cx| {
        assert_eq!((v.uid, v.session.as_ref().unwrap().pid()), first);
        assert_eq!(v.fast_chip(cx).is_some(), false, "fast mode is Claude Code's");
        v.new_session(std::env::temp_dir().join("ccx-other-folder"), cx);
        assert_eq!((v.codex_model.as_deref(), v.codex_effort.as_deref()), (Some("gpt-other"), Some("high")));
    });
    let _ = std::fs::remove_file(&turns);
}

/// The `/` menu lists what works in a ChatGPT session: its two commands and Codex's skills, with what they do.
#[gpui::test]
fn the_slash_menu_lists_codex_commands_and_skills(cx: &mut TestAppContext) {
    let turns = log("menu");
    let (view, cx) = open(cx, &turns);
    let composer = view.read_with(cx, |v, _| v.composer.clone());
    let items = |cx: &mut VisualTestContext| {
        composer.update(cx, |c, cx| c.clear(cx));
        composer.update(cx, |c, cx| c.apply_edit("/", 1, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| v.menu.as_ref().map(|m| m.items[m.n_prompts..].to_vec()).unwrap_or_default())
    };
    view.update(cx, |v, _| v.transcript.commands.clear());
    assert_eq!(items(cx), ["compact", "review"], "before a process has said what it has");
    wait(&view, cx, "the skills", |v| v.transcript.commands.len() == 3);
    assert_eq!(items(cx), ["compact", "review", "audit"]);
    view.read_with(cx, |v, _| assert_eq!(v.transcript.command_notes["audit"], "Check the project"));
    let _ = std::fs::remove_file(&turns);
}

/// Going back to a message copies the thread up to the turn before it (`thread/fork` with `lastTurnId`), on the model
/// the session ran, and the next message goes to the copy.
#[gpui::test]
fn rewinding_forks_the_thread_at_the_turn_before(cx: &mut TestAppContext) {
    let (turns, threads) = (log("rewind"), log("rewind-threads"));
    let (view, cx) = open_env(cx, vec![("MOCK_CLAUDE_TURNS_LOG".into(), turns.clone().into()), ("MOCK_CLAUDE_THREADS_LOG".into(), threads.clone().into())]);
    send(&view, cx, "one");
    wait(&view, cx, "the first turn", |v| idle(v) && v.turns == 1);
    send(&view, cx, "two");
    wait(&view, cx, "the second turn", |v| idle(v) && v.turns == 2);
    view.update(cx, |v, _| {
        v.rewind_conversation("u2", false).unwrap();
        assert_eq!((v.resume.as_deref(), v.resume_at.as_deref()), (Some("mock-thread"), Some("turn-1")));
        assert_eq!(users(v), ["one"]);
    });
    send(&view, cx, "two again");
    wait(&view, cx, "the turn in the copy", |v| idle(v) && v.turns == 2);
    let fork = logged(&threads).into_iter().find(|r| r["method"] == "thread/fork").expect("a thread/fork request");
    assert_eq!((fork["params"]["threadId"].as_str(), fork["params"]["lastTurnId"].as_str()), (Some("mock-thread"), Some("turn-1")));
    assert_eq!(fork["params"]["model"], "gpt-mock", "a copy keeps the session's model");
    view.read_with(cx, |v, _| assert_eq!(v.transcript.init.as_ref().map(|i| i.session_id.as_str()), Some("mock-thread-copy")));
    for p in [&turns, &threads] {
        let _ = std::fs::remove_file(p);
    }
}

/// A rebuild hands a running ChatGPT session to the new build on the same process, still a ChatGPT one.
#[gpui::test]
fn a_rebuild_keeps_a_chatgpt_session_on_its_process(cx: &mut TestAppContext) {
    let turns = log("rebuild");
    let (old, cx1) = open(cx, &turns);
    old.update(cx1, |v, _| v.codex_effort = Some("high".into()));
    send(&old, cx1, "one");
    wait(&old, cx1, "the first turn", |v| idle(v) && v.turns == 1);
    let (pid, moving) = old.update(cx1, |v, _| (v.session.as_ref().unwrap().pid(), v.detach_sessions()));
    let sessions: Vec<_> = moving.into_iter().map(|m| (m.state, m.process)).collect();
    let opts = old.read_with(cx1, |v, _| v.opts.clone());
    let (new, cx2) = cx1.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    new.update(cx2, |v, cx| {
        assert!(v.adopt_sessions(sessions, cx));
        assert_eq!((v.agent, v.session.as_ref().unwrap().pid(), v.codex_effort.as_deref()), (ccx_session::Agent::Codex, pid, Some("high")));
        assert_eq!(users(v), ["earlier question"], "the thread's saved turns, read from Codex");
    });
    send(&new, cx2, "two");
    wait(&new, cx2, "the turn in the new build", |v| idle(v) && v.turns == 2);
    assert_eq!(texts(&turns), ["one", "two"]);
    let _ = std::fs::remove_file(&turns);
}

/// A session on an extra ChatGPT login runs Codex in that login's folder and is remembered on it; once it has a
/// thread it stays there, and the login cannot be removed under it.
#[gpui::test]
fn a_session_on_another_login_runs_codex_in_its_folder(cx: &mut TestAppContext) {
    let (turns, threads) = (log("login"), log("login-threads"));
    let (view, cx) = open_env(cx, vec![("MOCK_CLAUDE_TURNS_LOG".into(), turns.clone().into()), ("MOCK_CLAUDE_THREADS_LOG".into(), threads.clone().into())]);
    let (id, dir) = view.update(cx, |v, cx| {
        assert!(v.login_chip(cx).is_none() || !v.state.codex_logins.is_empty(), "one login: nothing to pick");
        let id = v.state.add_codex_login();
        assert!(v.login_chip(cx).is_some(), "two logins to choose from");
        v.set_session_login(id, cx);
        assert_eq!(v.codex_login, id);
        (id, v.login_home(id).unwrap())
    });
    send(&view, cx, "hi");
    wait(&view, cx, "the turn", |v| idle(v) && v.turns == 1);
    // Read as text: the process warmed before the pick may still be writing, and its lines can interleave.
    let home = serde_json::to_string(&dir.to_string_lossy()).unwrap();
    assert!(std::fs::read_to_string(&threads).unwrap_or_default().contains(&format!("\"home\":{home}")), "Codex ran in the login's folder");
    view.update(cx, |v, cx| {
        assert_eq!(v.state.codex_login_of("mock-thread"), id, "remembered, so the thread reopens on its login");
        v.set_session_login(0, cx);
        assert_eq!(v.codex_login, id, "a conversation stays on its login");
        v.remove_chatgpt_login(id, cx);
        v.remove_chatgpt_login(id, cx);
        assert!(v.state.codex_login(id).is_some(), "not removed under a running session");
    });
    for p in [&turns, &threads] {
        let _ = std::fs::remove_file(p);
    }
}

/// The Accounts page asks each login's Codex who is signed in, with the plan and its windows.
#[gpui::test]
fn each_login_says_who_is_signed_in_with_plan_and_usage(cx: &mut TestAppContext) {
    let turns = log("login-status");
    let (view, cx) = open(cx, &turns);
    view.update(cx, |v, _| {
        v.state.add_codex_login();
        v.refresh_logins();
    });
    wait(&view, cx, "both answers", |v| v.chatgpt_login_ids().iter().all(|id| v.login_status(*id).is_some_and(|s| s.account.is_some())));
    view.read_with(cx, |v, _| {
        for id in v.chatgpt_login_ids() {
            assert_eq!(chatgpt_logins::status_line(v.login_status(id).as_ref()), "mock@example.com · Plus · 5-hour 12% · weekly 34%");
        }
    });
    let _ = std::fs::remove_file(&turns);
}

/// The remembered context size is Claude's: a ChatGPT turn does not change the gauge of a Claude session, or the reverse.
#[gpui::test]
fn a_chatgpt_context_window_stays_out_of_claude_sessions(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, &log("window"));
    view.update(cx, |v, cx| {
        LAST_WINDOW.with(|w| w.set(0));
        v.transcript.context_window = 258_400;
        assert_eq!(v.context_window(), 258_400);
        v.transcript.context_window = 0;
        v.set_agent(ccx_session::Agent::Claude, cx);
        assert_eq!(v.context_window(), 200_000, "a guess, not ChatGPT's size");
        v.transcript.context_usage = Some(ccx_session::ContextUsage { max: 400_000, ..Default::default() });
        assert_eq!(v.context_window(), 400_000, "the /context report comes before the turn's result");
        v.transcript.context_usage = None;
        v.transcript.context_window = 1_000_000;
        assert_eq!(v.context_window(), 1_000_000);
        v.transcript.context_window = 0;
        assert_eq!(v.context_window(), 1_000_000, "remembered for the next Claude session");
        v.set_agent(ccx_session::Agent::Codex, cx);
        assert_eq!(v.context_window(), 200_000);
    });
}

/// A commit message is drafted by the session's own agent: ChatGPT's through `codex exec`.
#[gpui::test]
fn chatgpt_drafts_the_commit_message(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, &log("draft"));
    let msg = view.update_in(cx, |v, _, cx| {
        let msg = cx.new(|cx| Composer::new(cx, "Commit message"));
        v.git.message = Some(msg.clone());
        v.git.selected.insert("a.txt".into());
        v.git.pending = Some(super::git_view::GitAction::Commit);
        v.git_draft(cx);
        assert!(v.git.drafting);
        msg
    });
    wait(&view, cx, "the draft", |v| !v.git.drafting);
    assert!(view.read_with(cx, |v, _| v.git.result.is_none()));
    assert_eq!(msg.read_with(cx, |c, _| c.text().to_string()), "Draft from the mock ChatGPT");
}

/// "Default" in the model list is Claude's: a ChatGPT session's own model is never named there.
#[gpui::test]
fn the_claude_default_is_not_named_after_a_chatgpt_model(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, &log("default"));
    send(&view, cx, "hello");
    wait(&view, cx, "the reply", |v| idle(v) && v.turns == 1);
    view.update(cx, |v, _| {
        let own = v.transcript.init.as_ref().map(|i| i.model.clone());
        assert_eq!(own.as_deref(), Some("gpt-mock"));
        assert_ne!(v.claude_default_now(), own);
    });
}

/// "Separate copy" gives a ChatGPT session a git worktree of its own. The conversation is listed under the project, reopens
/// in its copy, and goes on in the project's folder once the copy is removed.
#[gpui::test]
fn a_separate_copy_is_a_worktree_of_its_own(cx: &mut TestAppContext) {
    let (d, threads) = (tempfile::tempdir().unwrap(), log("copy-threads"));
    std::fs::write(d.path().join("a.txt"), "a\n").unwrap();
    for a in [&["init", "-q"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "t"], &["add", "."], &["commit", "-qm", "start"]] {
        assert!(std::process::Command::new("git").args(a).current_dir(d.path()).status().unwrap().success());
    }
    let project = ccx_history::canonical(d.path());
    let (view, cx) = open_env(cx, vec![("MOCK_CLAUDE_THREADS_LOG".into(), threads.clone().into())]);
    view.update(cx, |v, cx| {
        v.settings.remember_worktree = false;
        v.new_session(project.clone(), cx);
        v.toggle_worktree(cx);
    });
    send(&view, cx, "hi");
    wait(&view, cx, "the turn", |v| idle(v) && v.turns == 1);
    let (copy, codex) = view.read_with(cx, |v, _| {
        let copy = PathBuf::from(&v.transcript.init.as_ref().unwrap().cwd);
        assert!(copy.join("a.txt").exists() && chips::is_session_worktree(&copy), "{}", copy.display());
        assert_eq!((v.state.codex_copy_of.get("mock-thread"), v.project_folder()), (Some(&copy), project.clone()));
        (copy, v.codex_bin().unwrap())
    });
    let (rows, _) = chatgpt_history::codex_saved(&codex, 0, &project, &[copy.clone(), PathBuf::from("C:\\other\\.claude\\worktrees\\w")].into(), 10).unwrap();
    let env = |id: &str| rows.iter().find(|r| r.id == id).map(|r| r.env.id.clone());
    assert_eq!((env("old-thread"), env("copy-thread")), (Some(project.clone()), Some(copy.clone())), "only this project's copies are asked for");

    let row = ccx_history::SessionInfo { id: "mock-thread".into(), path: chatgpt_history::thread_path("mock-thread"), ..rows.into_iter().find(|r| r.id == "copy-thread").unwrap() };
    let resumed = |cx: &mut VisualTestContext, what: &str| {
        view.update(cx, |v, cx| {
            let uid = v.uid;
            v.new_session(project.clone(), cx);
            v.confirm_close = Some(uid);
            v.close_live(uid, cx);
            v.open_saved(row.clone(), cx);
        });
        let _ = std::fs::remove_file(&threads);
        send(&view, cx, what);
        wait(&view, cx, what, |v| idle(v) && v.turns == 1);
        let r = logged(&threads).into_iter().find(|r| r["method"] == "thread/resume").expect("a thread/resume request");
        let told = view.read_with(cx, |v, _| (v.cwd.clone(), v.transcript.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(t)) if t.contains("was removed")))));
        (r["params"]["cwd"].as_str().map(PathBuf::from), told)
    };
    assert_eq!(resumed(cx, "again"), (None, (copy.clone(), false)), "the thread stays in its copy");
    // Its process runs in the copy, so the folder is free only once that has ended.
    view.update(cx, |v, _| v.stop_session());
    let until = Instant::now() + Duration::from_secs(10);
    while let Err(e) = ccx_git::remove_worktree(&project, &copy, "HEAD", true, true) {
        assert!(Instant::now() < until, "{e}");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(resumed(cx, "once more"), (Some(project.clone()), (project.clone(), true)));
    let _ = std::fs::remove_file(&threads);
}

/// A follow-up of a ChatGPT session is a ChatGPT session with the same model and effort, on the login named for it, also
/// when new sessions use Claude.
#[gpui::test]
fn a_follow_up_stays_with_chatgpt(cx: &mut TestAppContext) {
    let turns = log("follow");
    let (view, cx) = open(cx, &turns);
    let follow = |view: &Entity<ChatView>, cx: &mut VisualTestContext, account: Option<&str>| {
        view.update(cx, |v, cx| {
            v.offer.start = Some(crate::handoff::FollowUp { task: "write the docs".into(), account: account.map(str::to_owned) });
            v.start_follow_ups(cx);
        });
    };
    view.update(cx, |v, cx| {
        v.state.add_codex_login();
        (v.codex_model, v.codex_effort) = (Some("gpt-mock".into()), Some("high".into()));
        v.set_agent(ccx_session::Agent::Claude, cx);
        v.agent = ccx_session::Agent::Codex;
    });
    let old = view.read_with(cx, |v, _| v.uid);
    follow(&view, cx, Some("Login 9"));
    view.read_with(cx, |v, _| assert_eq!((v.uid, v.parked.len()), (old, 0), "an unknown login starts nothing"));
    follow(&view, cx, Some("2"));
    view.read_with(cx, |v, _| {
        assert_ne!(v.uid, old);
        assert_eq!((v.agent, v.codex_model.as_deref(), v.codex_effort.as_deref(), v.codex_login), (ccx_session::Agent::Codex, Some("gpt-mock"), Some("high"), 1));
        assert!(v.transcript.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(t)) if t.contains("on Login 2") && t.contains("ChatGPT wrote"))));
    });
    wait(&view, cx, "the follow-up's turn", |v| idle(v) && v.turns == 1);
    assert_eq!(texts(&turns), ["write the docs"]);
    let _ = std::fs::remove_file(&turns);
}
