use super::*;
use core::prelude::v1::test; // `gpui::*` also exports a `test` macro; the harness attribute must be the std one
use std::time::Duration;

/// Typing `/re` opens the command menu, Down moves the highlight, and accepting writes `/cmd ` into the composer.
/// Typing a non-trigger closes it again, and Enter then goes back to sending.
#[gpui::test]
fn slash_menu_opens_navigates_and_accepts(cx: &mut TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let opts = Arc::new(Options {
        claude: exe,
        cwd: std::env::temp_dir(),
        env: vec![],
        model: None,
        mode: PermissionMode::Default,
        auto_prompt: None,
        load_rows: 0,
        stats: false,
        exit_after: None,
        idle_exit: None,
        started: Instant::now(),
        hot: false,
        resume_session: None,
        bounds: None,
    });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    let composer = view.read_with(cx, |v, _| v.composer.clone());
    view.update(cx, |v, _| v.transcript.commands = vec!["init".into(), "review".into(), "security-review".into()]);
    composer.update(cx, |c, cx| c.apply_edit("/re", 3, cx));
    cx.run_until_parked();
    let items = view.read_with(cx, |v, _| v.menu.as_ref().map(|m| m.items.clone()));
    assert_eq!(items, Some(vec!["review".to_owned(), "security-review".to_owned()]));
    assert!(composer.read_with(cx, |c, _| c.menu_open));
    view.update(cx, |v, cx| v.menu_key(crate::composer::MenuKey::Down, cx));
    view.update(cx, |v, cx| v.menu_key(crate::composer::MenuKey::Accept, cx));
    cx.run_until_parked();
    assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "/security-review ");
    assert!(view.read_with(cx, |v, _| v.menu.is_none()), "a finished token closes the menu");
    assert!(!composer.read_with(cx, |c, _| c.menu_open));

    // Every match is listed, not a preview, and the list scrolls to follow the highlight, wrap-around included.
    view.update(cx, |v, _| v.transcript.commands = (0..40).map(|i| format!("cmd{i:02}")).collect());
    composer.update(cx, |c, cx| c.apply_edit("/cmd", 4, cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.menu.as_ref().map(|m| m.items.len())), Some(40));
    view.update(cx, |v, cx| v.menu_key(crate::composer::MenuKey::Up, cx));
    cx.run_until_parked();
    let scroll = view.read_with(cx, |v, _| v.scrolls.menu.0.borrow().base_handle.clone());
    assert!(scroll.offset().y < px(0.), "wrapping up to the last row scrolls down to it");
    view.update(cx, |v, cx| v.menu_key(crate::composer::MenuKey::Down, cx));
    cx.run_until_parked();
    assert_eq!(scroll.offset().y, px(0.), "wrapping down to the first row scrolls back to the top");
}

/// The settings modal opens and closes, its search box takes text, and the model popover applies a choice.
#[gpui::test]
fn settings_modal_and_chip_popovers(cx: &mut TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, cx| v.toggle_settings(cx));
    let search = view.read_with(cx, |v, _| v.settings_search.clone());
    search.update(cx, |c, cx| c.apply_edit("width", 5, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.settings_open));
    // A query matching every page draws all of them at once (element ids and entities must not clash).
    search.update(cx, |c, cx| c.apply_edit("e", 1, cx));
    cx.run_until_parked();
    // Every nav page has rows and draws (search cleared, so nothing is filtered out).
    search.update(cx, |c, cx| c.clear(cx));
    for p in super::settings_view::SETTINGS_PAGES {
        view.update(cx, |v, cx| {
            v.settings_page = p;
            cx.notify();
        });
        cx.run_until_parked();
        let rows = view.update(cx, |v, cx| match p {
            SettingsPage::Usage => v.usage_settings_rows(cx).len(),
            SettingsPage::Notifications => v.notification_settings_rows(cx).len(),
            SettingsPage::Privacy => v.privacy_settings_rows(cx).len(),
            SettingsPage::Plugins => v.plugin_settings_rows(cx).len(),
            SettingsPage::Permissions => v.permission_settings_rows(cx).len(),
            SettingsPage::Extensions => v.extension_settings_rows(cx).len(),
            SettingsPage::Code => v.code_settings_rows(cx).len(),
            SettingsPage::Help => v.help_settings_rows().len(),
            SettingsPage::About => v.about_settings_rows(cx).len(),
            _ => 1,
        });
        assert!(rows > 0);
    }
    // Every page opens with a section heading, so no card is drawn untitled.
    view.update(cx, |v, cx| {
        let first = [
            (SettingsPage::Accounts, v.accounts_settings_rows(cx)),
            (SettingsPage::Window, v.window_settings_rows(cx)),
            (SettingsPage::Usage, v.usage_settings_rows(cx)),
            (SettingsPage::Notifications, v.notification_settings_rows(cx)),
            (SettingsPage::Privacy, v.privacy_settings_rows(cx)),
            (SettingsPage::Plugins, v.plugin_settings_rows(cx)),
            (SettingsPage::Permissions, v.permission_settings_rows(cx)),
            (SettingsPage::Extensions, v.extension_settings_rows(cx)),
            (SettingsPage::Code, v.code_settings_rows(cx)),
            (SettingsPage::Help, v.help_settings_rows()),
            (SettingsPage::About, v.about_settings_rows(cx)),
        ];
        for (p, rows) in first {
            assert!(super::settings_view::section_start(p, rows[0].0).is_some(), "{}", rows[0].0);
        }
    });
    view.update(cx, |v, cx| v.set_width(crate::settings::Width::Wide, cx));
    assert_eq!(view.read_with(cx, |v, _| v.settings.width), crate::settings::Width::Wide);
    view.update(cx, |v, cx| v.toggle_settings(cx));
    assert!(!view.read_with(cx, |v, _| v.settings_open));
    view.update(cx, |v, cx| {
        v.pop = Some(Pop::Model);
        cx.notify();
    });
    cx.run_until_parked();
    view.update(cx, |v, cx| v.set_model(Some("haiku"), cx));
    assert_eq!(view.read_with(cx, |v, _| v.model), Some("haiku"));
}

/// A click outside a popover closes it; a drag that only ends outside does not happen to count as one.
#[gpui::test]
fn popover_closes_on_click_away(cx: &mut TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, cx| {
        v.pop = Some(Pop::Mode);
        cx.notify();
    });
    cx.run_until_parked();
    // The top right corner of the transcript, well clear of the popover above the composer.
    let away = cx.update(|w, _| point(w.viewport_size().width / 2., gpui::px(100.)));
    cx.simulate_mouse_up(away, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.pop == Some(Pop::Mode)), "a release alone is not a click");
    cx.simulate_click(away, Modifiers::none());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.pop.is_none()));
}

#[test]
fn human_sizes() {
    assert_eq!((human(87), human(41_800), human(200_000), human(1_000_000)), ("87".into(), "41.8K".into(), "200K".into(), "1M".into()));
}

/// The run caption appears once, on the first tool of a run of two or more, and counts by kind.
#[gpui::test]
fn tool_runs_get_one_caption(cx: &mut TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, _| {
        v.transcript.push_user("go");
        for (i, n) in ["Read", "Read", "Grep", "Bash"].iter().enumerate() {
            v.transcript.apply_tool_for_test(&format!("t{i}"), n);
        }
        // The mock process is alive, so a tool still Running would read "Reading": settle them first.
        for it in v.transcript.items.iter_mut() {
            if let Item::Tool(t) = it {
                t.status = ToolStatus::Done;
            }
        }
        assert_eq!(v.run_summary(1).map(|r| r.0), Some("Read 2 files, ran 1 search, ran 1 command".to_owned()));
        // Only the kind with a call still running reads in the present tense.
        let Item::Tool(t) = &mut v.transcript.items[4] else { panic!("tool expected") };
        t.status = ToolStatus::Running;
        assert_eq!(v.run_summary(1).map(|r| (r.0, r.1)), Some(("Read 2 files, ran 1 search, running 1 command…".to_owned(), true)));
        let Item::Tool(t) = &mut v.transcript.items[4] else { panic!("tool expected") };
        t.status = ToolStatus::Done;
        assert_eq!(v.run_summary(2), None);
        assert_eq!(v.run_summary(0), None);
        // Runs start collapsed: every tool row but the first (which carries the header) is hidden.
        assert_eq!((1..=4).map(|i| v.tool_hidden(i)).collect::<Vec<_>>(), [false, true, true, true]);
        // Expanding the run shows them all.
        v.runs_open.insert(1);
        assert_eq!((1..=4).map(|i| v.tool_hidden(i)).collect::<Vec<_>>(), [false; 4]);
        // Failed calls are counted in the caption, on top of their kind.
        for item in &mut v.transcript.items[3..=4] {
            let Item::Tool(t) = item else { panic!("tool expected") };
            t.status = ToolStatus::Error;
        }
        assert_eq!(v.run_summary(1).map(|r| (r.0, r.2)), Some(("Read 2 files, ran 1 search, ran 1 command, 2 tools failed".to_owned(), true)));
        assert_eq!(v.context_fraction(), None);
        v.transcript.context_tokens = 50_000;
        assert_eq!(v.context_fraction(), Some(0.25));
    });
}

/// The failed-run tip rewinds to the message that started the turn and carries a note on what failed.
#[gpui::test]
fn failed_run_rewind_targets_turn_start_with_note(cx: &mut TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, _| {
        v.transcript.push_user("first task");
        v.user_anchors.insert(0, "u1".into());
        v.transcript.push_user("fix the build");
        v.user_anchors.insert(1, "u2".into());
        for i in 0..3 {
            v.transcript.apply_tool_for_test(&format!("t{i}"), "Bash");
        }
        for it in v.transcript.items.iter_mut() {
            if let Item::Tool(t) = it {
                t.status = ToolStatus::Error;
                t.result = Some("error: boom
more".into());
                t.input = Some(serde_json::json!({"command": "cargo build"}));
            }
        }
        let (anchor, text) = v.failed_run_rewind("t0").unwrap();
        assert_eq!(anchor, "u2", "the turn that holds the failures, not an earlier one");
        assert!(text.starts_with("fix the build

Note: an earlier attempt failed"), "{text}");
        assert_eq!(text.matches("cargo build: error: boom").count(), 1, "identical failures once: {text}");
        assert!(v.failed_run_rewind("nope").is_none());
    });
}

/// A permission request that lands while the user is typing must not touch the half-written message or steal focus:
/// the card only appears, and approval needs a click.
#[gpui::test]
fn permission_arriving_while_typing_keeps_text_and_focus(cx: &mut TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let opts = Arc::new(Options {
        claude: exe,
        cwd: std::env::temp_dir(),
        env: vec![("MOCK_CLAUDE_SCENARIO".into(), "perm_edit".into())],
        model: None,
        mode: PermissionMode::Default,
        auto_prompt: Some("edit it".into()),
        load_rows: 0,
        stats: false,
        exit_after: None,
        idle_exit: None,
        started: Instant::now(),
        hot: false,
        resume_session: None,
        bounds: None,
    });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    let composer = view.read_with(cx, |v, _| v.composer.clone());
    cx.update(|window, cx| window.focus(&composer.focus_handle(cx)));
    composer.update(cx, |c, cx| c.set_text("half-written thought", cx));

    let end = Instant::now() + Duration::from_secs(20);
    while view.read_with(cx, |v, _| v.transcript.permissions.is_empty()) {
        assert!(Instant::now() < end, "no permission request arrived");
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
        view.update(cx, |v, cx| v.pump(cx));
    }

    assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "half-written thought");
    cx.update(|window, cx| {
        assert!(composer.focus_handle(cx).is_focused(window), "the permission card must not take focus");
    });
    view.read_with(cx, |v, _| {
        assert!(!v.deny_open, "the deny-message box must stay closed");
        assert_eq!(v.transcript.permissions.len(), 1, "still waiting for an explicit click");
    });
}

/// Ctrl+V with only an image on the clipboard queues it as an attachment and leaves the text alone;
/// with text on the clipboard it pastes text as before.
#[gpui::test]
fn renaming_a_saved_session_uses_our_own_state(cx: &mut TestAppContext) {
    let opts = Arc::new(Options { claude: "unused".into(), cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, cx| {
        v.state.names.clear();
        v.renaming = Some("abc".into());
        v.finish_rename("  My name ".into(), cx);
        assert_eq!(v.state.display_title("abc", "cli title"), "My name");
        assert!(v.renaming.is_none());
        v.renaming = Some("abc".into());
        v.finish_rename("".into(), cx);
        assert_eq!(v.state.display_title("abc", "cli title"), "cli title");
    });
}

/// The session menu archives, unarchives and deletes saved sessions (tests never touch the real history files).
#[gpui::test]
fn session_menu_archives_and_deletes(cx: &mut TestAppContext) {
    let opts = Arc::new(Options { claude: "unused".into(), cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, cx| {
        let info = ccx_history::SessionInfo { id: "zz-menu".into(), path: PathBuf::new(), env: ccx_history::Environment::from_path(&std::env::temp_dir()), title: "one".into(), renamed: false, last_prompt: None, modified: std::time::SystemTime::now(), bytes: 0 };
        v.saved = vec![info];
        v.open_session_menu(gpui::point(px(10.), px(10.)), Some("zz-menu".into()), None, "one".into(), cx);
        assert!(v.session_menu.as_ref().is_some_and(|m| m.live.is_none()));
        v.set_archived("zz-menu", true, cx);
        assert!(v.state.is_archived("zz-menu"));
        v.set_archived("zz-menu", false, cx);
        assert!(!v.state.is_archived("zz-menu"));
        v.state.rename("zz-menu", "Named");
        v.state.set_archived("zz-menu", true);
        v.delete_session("zz-menu".into(), cx);
        assert!(v.saved.is_empty() && !v.state.is_archived("zz-menu") && !v.state.names.contains_key("zz-menu"));
    });
}

/// Picking a model, effort, Ultracode or mode is remembered for new sessions and the next launch.
#[gpui::test]
fn composer_choices_are_remembered(cx: &mut TestAppContext) {
    let opts = Arc::new(Options { claude: "unused".into(), cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, cx| {
        v.set_model(Some("claude-opus-5-5"), cx);
        v.set_effort(Some("high"), cx);
        v.toggle_ultracode(cx);
        v.set_mode(PermissionMode::Plan, cx);
        let s = &v.settings;
        assert_eq!((s.model.as_deref(), s.effort.as_deref(), s.ultracode, s.mode), (Some("claude-opus-5-5"), Some("high"), true, PermissionMode::Plan));
        let back = crate::settings::Settings::from_bytes(&s.to_bytes());
        assert_eq!((back.model, back.effort, back.ultracode, back.mode), (s.model.clone(), s.effort.clone(), true, PermissionMode::Plan));
        // A new session starts with the same choices.
        v.new_session(std::env::temp_dir(), cx);
        assert_eq!((v.model, v.effort, v.ultracode, v.mode), (Some("claude-opus-5-5"), Some("high"), true, PermissionMode::Plan));
    });
}

/// Settings > Code changes the defaults: an untouched session follows, and a composer pick only replaces its own field.
#[gpui::test]
fn session_defaults_can_be_changed(cx: &mut TestAppContext) {
    let opts = Arc::new(Options { claude: "unused".into(), cwd: std::env::temp_dir(), env: vec![], model: Some("haiku".into()), mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, cx| {
        v.new_session(std::env::temp_dir(), cx);
        assert_eq!(v.model, Some("haiku"), "--model holds until a default is picked");
        v.set_default_model(Some("claude-opus-5-5"), cx);
        v.set_default_effort(Some("high"), cx);
        v.set_default_ultracode(true, cx);
        v.set_default_mode(PermissionMode::Plan, cx);
        assert_eq!((v.model, v.effort, v.ultracode, v.mode), (Some("claude-opus-5-5"), Some("high"), true, PermissionMode::Plan));
        // A session with a conversation keeps its own choices; picking its mode leaves the other defaults alone.
        v.turns = 1;
        v.set_default_model(Some("sonnet"), cx);
        assert_eq!(v.model, Some("claude-opus-5-5"));
        v.set_mode(PermissionMode::AcceptEdits, cx);
        assert_eq!((v.settings.model.as_deref(), v.settings.mode), (Some("sonnet"), PermissionMode::AcceptEdits));
        v.new_session(std::env::temp_dir(), cx);
        assert_eq!((v.model, v.mode), (Some("sonnet"), PermissionMode::AcceptEdits));
        v.reset_session_defaults(cx);
        assert_eq!((v.model, v.effort, v.ultracode, v.mode), (None, None, false, PermissionMode::Default));
    });
}

#[gpui::test]
fn no_folder_chats_in_the_scratch_folder(cx: &mut TestAppContext) {
    let opts = Arc::new(Options { claude: "unused".into(), cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, cx| {
        v.new_chat(cx);
        assert!(crate::no_folder::is(&v.cwd));
        assert!(!in_git_repo(&v.cwd), "no git or worktree features");
        // "New session" from a chat starts another chat.
        v.new_session(v.cwd.clone(), cx);
        assert!(crate::no_folder::is(&v.cwd));
    });
}

#[test]
fn pruning_never_cuts_off_running_work() {
    let mut t = Transcript::new(None);
    assert!(!has_running_work(&t));
    t.background.push(ccx_proto::BackgroundTask { task_id: "b1".into(), task_type: "local_bash".into(), description: "dev server".into() });
    assert!(has_running_work(&t), "a background task counts");
    t.background.clear();
    t.apply_tool_for_test("t1", "Bash");
    assert!(has_running_work(&t), "a tool call still running counts");
}

#[test]
fn recent_write_means_running_elsewhere() {
    let now = std::time::SystemTime::now();
    let w = Duration::from_secs(90);
    assert!(written_recently(now - Duration::from_secs(5), now, w));
    assert!(!written_recently(now - Duration::from_secs(600), now, w), "an idle session writes nothing");
    assert!(written_recently(now + Duration::from_secs(5), now, w), "clock skew counts as recent");
}

#[test]
fn idle_exit_rule() {
    let (m, h) = (Duration::from_secs(60), Duration::from_secs(600));
    assert!(idle_exit_due(true, false, false, false, false, h, h));
    assert!(!idle_exit_due(true, false, false, false, false, m, h), "not idle long enough");
    assert!(!idle_exit_due(true, true, false, false, false, h, h), "never while busy");
    assert!(!idle_exit_due(true, false, true, false, false, h, h), "never while a permission is pending");
    assert!(!idle_exit_due(true, false, false, true, false, h, h), "never while a background task runs");
    assert!(!idle_exit_due(true, false, false, false, true, h, h), "never with Remote Control on");
    assert!(!idle_exit_due(false, false, false, false, false, h, h), "already gone");
}

/// A session without a process is never "Working", even if a turn flag is left over.
#[test]
fn status_needs_a_process_to_be_working() {
    let t = Transcript::new(None);
    assert_eq!(LiveStatus::of(&t, &None, true), LiveStatus::Stopped);
    assert_eq!(LiveStatus::of(&t, &None, false), LiveStatus::Stopped);
}

/// With the mock: after a finished turn and a long idle the process is stopped, and the next message respawns it.
#[gpui::test]
fn idle_process_is_stopped_and_respawned(cx: &mut TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let opts = Arc::new(Options {
        claude: exe,
        cwd: std::env::temp_dir(),
        env: vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into())],
        model: None,
        mode: PermissionMode::Default,
        auto_prompt: Some("hi".into()),
        load_rows: 0,
        stats: false,
        exit_after: None,
        idle_exit: Some(Duration::from_secs(600)),
        started: Instant::now(),
        hot: false,
        resume_session: None,
        bounds: None,
    });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
        view.update(cx, |v, cx| v.pump(cx));
        if view.read_with(cx, |v, _| v.session.is_some() && !v.busy() && v.turns == 1 && !v.turn_active) {
            break;
        }
        assert!(Instant::now() < end, "turn never finished");
    }
    // Not idle long enough: the process stays.
    view.update(cx, |v, cx| v.idle_tick(cx));
    assert!(view.read_with(cx, |v, _| v.session.is_some()));
    // Turned off in Settings: even an hour idle keeps it.
    view.update(cx, |v, cx| {
        v.set_idle_exit(0, cx);
        v.last_active = Instant::now() - Duration::from_secs(3600);
        v.idle_tick(cx);
    });
    assert!(view.read_with(cx, |v, _| v.session.is_some() && v.idle_exit.is_none()), "idle exit off keeps the process");
    // Back on (30 min) in Settings: past the limit, the process is stopped.
    view.update(cx, |v, cx| {
        v.set_idle_exit(30, cx);
        v.idle_tick(cx);
    });
    assert!(view.read_with(cx, |v, _| v.idle_loop && v.idle_exit == Some(Duration::from_secs(1800))));
    assert!(view.read_with(cx, |v, _| v.session.is_none()), "idle process should be stopped");
    // The next message respawns it (resuming the same session id).
    view.update(cx, |v, cx| v.submit("again".into(), cx));
    assert!(view.read_with(cx, |v, _| v.session.as_ref().is_some_and(|s| s.is_alive())));
}

fn multi_opts(scenario: &str, auto: Option<&str>) -> Arc<Options> {
    let exe = crate::test_mock::exe("mock-claude");
    Arc::new(Options {
        claude: exe,
        cwd: std::env::temp_dir(),
        env: vec![("MOCK_CLAUDE_SCENARIO".into(), scenario.into())],
        model: None,
        mode: PermissionMode::Default,
        auto_prompt: auto.map(str::to_owned),
        load_rows: 0,
        stats: false,
        exit_after: None,
        idle_exit: None,
        started: Instant::now(),
        hot: false,
        resume_session: None,
        bounds: None,
    })
}

fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ccx-multi-{name}"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Pump until `done` holds (all sessions, visible and parked, are drained by `pump`).
fn wait_for(view: &Entity<ChatView>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&ChatView) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !view.read_with(cx, |v, _| done(v)) {
        assert!(Instant::now() < end, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
        view.update(cx, |v, cx| v.pump(cx));
    }
}

/// A permission request arrives in a session the user already left: it shows as "needs you" on its row,
/// nothing is allowed or denied for them, and switching back shows the same card untouched.
#[gpui::test]
fn background_session_keeps_its_permission_card(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("perm_edit", Some("edit it"))));
    let a = view.read_with(cx, |v, _| v.uid);
    // Leave A before its permission request has been read.
    view.update(cx, |v, cx| v.new_session(folder("b"), cx));
    let b = view.read_with(cx, |v, _| v.uid);
    assert_ne!(a, b);
    assert_eq!(view.read_with(cx, |v, _| v.parked.len()), 1, "a running session is parked, not killed");
    wait_for(&view, cx, "permission in the background session", |v| v.parked.iter().any(|p| p.uid == a && !p.transcript.permissions.is_empty()));
    view.read_with(cx, |v, _| {
        assert!(v.transcript.permissions.is_empty(), "B must not see A's request");
        let rows = v.live_rows();
        assert_eq!(rows.iter().find(|r| r.0 == a).unwrap().1, LiveStatus::NeedsPermission);
        assert_eq!(v.folder_status(&v.parked[0].cwd), Some(LiveStatus::NeedsPermission));
    });
    view.update(cx, |v, cx| v.switch_to(a, cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.uid, a);
        assert_eq!(v.transcript.permissions.len(), 1, "still pending, untouched");
        assert!(v.busy());
    });
}

/// A session that streams while parked skips list work; after switching back its list covers every transcript item
/// and the content is the same as if it had been visible.
#[gpui::test]
fn parked_stream_is_spliced_on_switch_back(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("stream:60", Some("go"))));
    let a = view.read_with(cx, |v, _| v.uid);
    view.update(cx, |v, cx| v.new_session(folder("parity"), cx));
    wait_for(&view, cx, "A finishes in the background", |v| v.parked.iter().any(|p| p.uid == a && p.turns == 1 && !p.turn_active));
    let parked_rows = view.read_with(cx, |v, _| v.parked.iter().find(|p| p.uid == a).map(|p| (p.transcript.items.len(), *p.starts.last().unwrap())).unwrap());
    assert!(parked_rows.0 > 1, "the stream produced items");
    view.update(cx, |v, cx| v.switch_to(a, cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.uid, a);
        assert_eq!(v.snap.len(), v.transcript.items.len(), "every item measured after the switch");
        assert_eq!(v.list.item_count(), *v.starts.last().unwrap(), "list rows match the measured rows");
    });
}

/// Opening a saved session that is already live switches to it instead of loading it again.
#[gpui::test]
fn live_sessions_switch_and_close(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    let a = view.read_with(cx, |v, _| v.uid);
    view.update(cx, |v, cx| v.submit("one".into(), cx));
    wait_for(&view, cx, "turn A", |v| v.turns == 1 && !v.turn_active && !v.busy() && v.current_session_id().is_some());
    let a_id = view.read_with(cx, |v, _| v.current_session_id().unwrap());
    view.update(cx, |v, cx| v.new_session(folder("b"), cx));
    view.update(cx, |v, cx| v.submit("two".into(), cx));
    wait_for(&view, cx, "turn B", |v| v.turns == 1 && !v.turn_active && !v.busy());
    assert_eq!(view.read_with(cx, |v, _| v.live_rows().len()), 2);
    // A is idle in the background and its process is still there.
    assert!(view.read_with(cx, |v, _| v.parked[0].alive() && v.parked[0].status() == LiveStatus::Idle));
    view.update(cx, |v, cx| v.open_saved(ccx_history::SessionInfo { id: a_id.clone(), path: PathBuf::new(), env: ccx_history::Environment::from_path(&std::env::temp_dir()), title: "one".into(), renamed: false, last_prompt: None, modified: std::time::SystemTime::now(), bytes: 0 }, cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.uid, a, "already live: switched, not reloaded");
        assert_eq!(v.live_rows().len(), 2);
    });
    // Closing the visible one shows the other; an idle one closes on the first press.
    view.update(cx, |v, cx| v.close_live(a, cx));
    view.read_with(cx, |v, _| {
        assert_ne!(v.uid, a);
        assert_eq!(v.live_rows().len(), 1);
    });
}

/// The agent picked in Settings applies to a session that has not started and to new ones; a started session keeps its own.
#[gpui::test]
fn agent_pick_applies_to_blank_and_new_sessions_only(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, cx| v.submit("one".into(), cx));
    wait_for(&view, cx, "turn A", |v| v.turns == 1 && !v.turn_active && !v.busy());
    let a = view.read_with(cx, |v, _| v.uid);
    view.update(cx, |v, cx| v.set_agent(ccx_session::Agent::Codex, cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.settings.agent, ccx_session::Agent::Codex);
        assert_eq!(v.agent, ccx_session::Agent::Claude, "a started session keeps its agent");
    });
    view.update(cx, |v, cx| v.new_session(folder("b"), cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.agent, ccx_session::Agent::Codex);
        assert_eq!(v.live_agent(a), ccx_session::Agent::Claude);
        assert_eq!(v.live_agent(v.uid), ccx_session::Agent::Codex);
    });
    // A blank session follows the setting back.
    view.update(cx, |v, cx| v.set_agent(ccx_session::Agent::Claude, cx));
    view.read_with(cx, |v, _| assert_eq!(v.agent, ccx_session::Agent::Claude));
}

/// Picking a Claude model while ChatGPT is the default goes back to the Claude driver; a ChatGPT session can rewind too.
#[gpui::test]
fn claude_model_pick_leaves_chatgpt_and_chatgpt_can_rewind(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, cx| v.set_agent(ccx_session::Agent::Codex, cx));
    view.read_with(cx, |v, _| {
        assert!(v.blank_session());
        assert_eq!(v.agent, ccx_session::Agent::Codex);
    });
    view.update(cx, |v, cx| v.open_rewind("u1", cx));
    view.read_with(cx, |v, _| assert!(v.rewind.is_some(), "Codex forks a thread at a turn, so ChatGPT rewinds like Claude"));
    view.update(cx, |v, _| v.rewind = None);
    view.update(cx, |v, cx| v.pick_claude(cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.settings.agent, ccx_session::Agent::Claude);
        assert_eq!(v.agent, ccx_session::Agent::Claude);
    });
}

/// An empty Claude session whose process is already warm changes to ChatGPT in place: no second session is left behind.
#[gpui::test]
fn warm_blank_claude_session_switches_to_chatgpt_in_place(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    wait_for(&view, cx, "warm process", |v| v.session.is_some());
    let first = view.read_with(cx, |v, _| v.uid);
    view.update(cx, |v, cx| v.use_agent_here(ccx_session::Agent::Codex, cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.agent, ccx_session::Agent::Codex);
        assert_eq!(v.uid, first, "the same session, not a new one");
        assert!(v.parked.is_empty(), "no old session left open");
    });
    // And back and forth, each time once the new agent's process is warm.
    for a in [ccx_session::Agent::Claude, ccx_session::Agent::Codex, ccx_session::Agent::Claude] {
        wait_for(&view, cx, "warm process", |v| v.session.is_some());
        view.update(cx, |v, cx| v.use_agent_here(a, cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.agent, a);
            assert_eq!(v.uid, first);
            assert!(v.parked.is_empty(), "no old session left open after switching to {a:?}");
        });
    }
}

/// `codex` is not started until ChatGPT is used in this run: a Claude-only run has it off, whatever ran before.
#[gpui::test]
fn codex_stays_unused_until_a_chatgpt_session_is_on_screen(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, _| v.state.set_agent_key("earlier", "codex"));
    wait_for(&view, cx, "warm process", |v| v.session.is_some());
    view.read_with(cx, |v, _| {
        assert!(!v.codex_used, "a ChatGPT session in an earlier run does not count");
        assert!(v.offers_chatgpt_history(), "so the list offers to show it");
    });
    view.update(cx, |v, cx| v.use_agent_here(ccx_session::Agent::Codex, cx));
    wait_for(&view, cx, "ChatGPT in use", |v| v.codex_used);
    view.update(cx, |v, cx| v.use_agent_here(ccx_session::Agent::Claude, cx));
    view.read_with(cx, |v, _| assert!(v.codex_used && !v.offers_chatgpt_history(), "it stays in use"));
}

/// A started ChatGPT session cannot change agent, so picking a Claude model opens a new Claude session in its folder.
#[gpui::test]
fn claude_pick_in_started_chatgpt_session_opens_new_session(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, cx| v.set_agent(ccx_session::Agent::Codex, cx));
    view.update(cx, |v, cx| v.submit("hi".into(), cx));
    wait_for(&view, cx, "turn", |v| v.turns == 1 && !v.turn_active && !v.busy());
    let first = view.read_with(cx, |v, _| v.uid);
    view.update(cx, |v, cx| v.pick_claude(cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.agent, ccx_session::Agent::Claude);
        assert_ne!(v.uid, first, "a new session, not the ChatGPT one");
        assert_eq!(v.live_agent(first), ccx_session::Agent::Codex);
    });
}

/// A ChatGPT process is not an account of cswap's: it is not filed under the active Claude account, so its plan windows
/// cannot overwrite that account's meter.
#[gpui::test]
fn chatgpt_session_is_not_filed_under_a_claude_account(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, cx| v.set_agent(ccx_session::Agent::Codex, cx));
    view.update(cx, |v, cx| v.submit("hi".into(), cx));
    wait_for(&view, cx, "turn", |v| v.turns == 1 && !v.turn_active && !v.busy());
    view.read_with(cx, |v, _| {
        assert_eq!(v.agent, ccx_session::Agent::Codex);
        assert_eq!(v.accounts.running(v.uid), None);
    });
}

/// A ChatGPT session's usage meter reads the windows the agent reported on that session, not an account's.
#[gpui::test]
fn chatgpt_session_meter_reads_its_own_windows(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, cx| v.set_agent(ccx_session::Agent::Codex, cx));
    view.update(cx, |v, _| {
        assert_eq!(v.plan_usage_short(), None);
        for (k, u) in [("43200m", 0.5), ("five_hour", 0.25)] {
            v.transcript.rate_limits.insert(k.into(), ccx_proto::RateLimit { kind: k.into(), utilization: Some(u), resets_at: Some(u64::MAX / 2), ..Default::default() });
        }
        let parts = v.plan_usage_short().unwrap();
        let (text, worst) = (parts.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(" · "), parts.iter().map(|p| p.1).fold(0.0, f64::max));
        assert_eq!(text, "5h 25% · 30d 50%", "windows are named by their length, shortest first");
        assert!((worst - 50.0).abs() < 1e-9);
    });
}

/// The cap stops the least recently active idle session, and never a busy or permission-waiting one.
#[gpui::test]
fn live_cap_stops_idle_sessions_only(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, _| v.max_live = 2);
    for (n, name) in ["a", "b", "c"].iter().enumerate() {
        if n > 0 {
            view.update(cx, |v, cx| v.new_session(folder(name), cx));
        }
        view.update(cx, |v, cx| v.send_typed(format!("hi {name}"), cx));
        if n == 2 {
            // At the cap the first send only names the session it would stop; nothing is stopped yet.
            view.read_with(cx, |v, cx| {
                assert!(v.session.is_none(), "nothing started before the user agreed");
                assert!(v.parked.iter().all(|p| p.alive()), "no session was stopped silently");
                assert_eq!(v.composer.read(cx).text(), "hi c", "the prompt is back in the box");
                assert!(v.toasts.list.iter().any(|t| matches!(&t.notice, Notice::Info(s) if s.contains("Send again"))));
            });
            view.update(cx, |v, cx| v.send_typed("hi c".into(), cx));
        }
        wait_for(&view, cx, "turn", |v| v.turns == 1 && !v.turn_active && !v.busy());
        std::thread::sleep(Duration::from_millis(5));
    }
    view.read_with(cx, |v, _| {
        let alive = v.parked.iter().filter(|p| p.alive()).count() + v.session.is_some() as usize;
        assert_eq!(alive, 2, "cap of two processes");
        assert!(!v.parked[0].alive(), "the oldest idle session was stopped");
        assert_eq!(v.parked[0].status(), LiveStatus::Stopped);
        assert!(v.parked[1].alive());
    });

    // Now every other process is waiting for a permission: a new one cannot start.
    let (view2, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("perm_edit", Some("edit"))));
    view2.update(cx, |v, _| v.max_live = 1);
    wait_for(&view2, cx, "permission", |v| !v.transcript.permissions.is_empty());
    view2.update(cx, |v, cx| v.new_session(folder("d"), cx));
    view2.update(cx, |v, cx| v.send_typed("more".into(), cx));
    view2.read_with(cx, |v, cx| {
        assert_eq!(v.composer.read(cx).text(), "more", "the refused prompt is back in the box");
        assert!(v.toasts.list.iter().any(|t| matches!(&t.notice, Notice::Error(s) if s.contains("already running"))));
        assert!(v.transcript.items.is_empty(), "the refusal is not a transcript row");
        assert!(v.session.is_none(), "no process started past the cap");
        assert!(v.parked[0].alive() && v.parked[0].status() == LiveStatus::NeedsPermission, "the waiting one is untouched");
    });
}

/// M7: a hook request from a Remote Control session opens a parked session in the same folder with the parent's
/// permission mode and Remote Control on, answers with its URL, and refuses (stopping nothing) at the cap.
#[gpui::test]
fn remote_prompt_starts_a_parked_session_with_the_parents_mode(cx: &mut TestAppContext) {
    use crate::new_session::{Incoming, Reply, Request};
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", Some("hi"))));
    view.update(cx, |v, _| {
        v.settings.rc_new_session = true;
        v.mode = PermissionMode::AcceptEdits;
    });
    wait_for(&view, cx, "parent turn", |v| v.turns == 1 && !v.turn_active && !v.busy());
    let (parent, sid, dir) = view.read_with(cx, |v, _| (v.uid, v.current_session_id().unwrap(), v.cwd.clone()));
    let ask = |view: &Entity<ChatView>, cx: &mut VisualTestContext, req: Request| {
        let (rtx, rrx) = std::sync::mpsc::channel();
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Incoming { req, reply: rtx }).unwrap();
        view.update(cx, |v, _| v.rc_new.rx = Some(rx));
        wait_for(view, cx, "answer", |_| true);
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(r) = rrx.try_recv() {
                return r;
            }
            assert!(Instant::now() < end, "no answer");
            std::thread::sleep(Duration::from_millis(20));
            cx.run_until_parked();
            view.update(cx, |v, cx| v.pump(cx));
        }
    };
    let req = |sid: &str, prompt: &str| Request { prompt: prompt.into(), cwd: "ignored".into(), session_id: sid.into(), permission_mode: "plan".into() };

    // Not one of ours: passes through, nothing starts.
    assert_eq!(ask(&view, cx, req("someone-else", "x")), Reply::Passthrough);
    assert!(view.read_with(cx, |v, _| v.parked.is_empty()));

    let reply = ask(&view, cx, req(&sid, "fresh start"));
    let Reply::Started { url: Some(url) } = reply else { panic!("{reply:?}") };
    assert!(url.starts_with("https://mock.invalid/code/"));
    view.read_with(cx, |v, _| {
        assert_eq!(v.uid, parent, "the window stays on the parent");
        assert_eq!(v.parked.len(), 1);
        let n = &v.parked[0];
        assert_eq!(n.mode, PermissionMode::AcceptEdits, "inherits the parent's mode, not the hook's");
        assert_eq!(n.cwd, ccx_history::canonical(&dir));
        assert!(n.transcript.remote.wanted && n.alive());
        assert_eq!(n.turns, 1, "the text after the prefix was sent as its first message");
    });

    // Setting off: pass through again. At the cap: refused, and the running sessions are left alone.
    view.update(cx, |v, _| v.settings.rc_new_session = false);
    assert_eq!(ask(&view, cx, req(&sid, "x")), Reply::Passthrough);
    view.update(cx, |v, _| {
        v.settings.rc_new_session = true;
        v.max_live = 2;
    });
    let Reply::Refused(m) = ask(&view, cx, req(&sid, "x")) else { panic!("expected a refusal") };
    assert!(m.contains("already running"));
    view.read_with(cx, |v, _| assert!(v.parked.len() == 1 && v.parked[0].alive() && v.session.is_some()));
}

/// The new-session hook costs a process start before every prompt, so it rides only in processes with Remote Control
/// on. Turning Remote Control on for an idle process started without it restarts that process (same session) with it.
#[gpui::test]
fn new_session_hook_only_with_remote_control(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", Some("hi"))));
    view.update(cx, |v, _| v.settings.rc_new_session = true);
    wait_for(&view, cx, "first turn", |v| v.turns == 1 && !v.turn_active && !v.busy());
    let (sid, old_pid) = view.read_with(cx, |v, _| {
        let s = v.session.as_ref().unwrap();
        assert!(s.config.prompt_hook.is_none(), "Remote Control off: no hook");
        (v.current_session_id().unwrap(), s.pid())
    });
    view.update(cx, |v, cx| v.toggle_remote(cx));
    view.read_with(cx, |v, _| {
        let s = v.session.as_ref().expect("restarted at once");
        assert_ne!(s.pid(), old_pid, "a new process");
        assert!(s.config.prompt_hook.is_some(), "the new process carries the hook");
        assert_eq!(s.config.resume.as_deref(), Some(sid.as_str()), "same session, resumed");
        assert!(v.transcript.remote.wanted);
        assert_eq!(v.turns, 1, "history kept");
    });
    wait_for(&view, cx, "remote on", |v| v.transcript.remote.url.is_some());
    // Off and on again: the process already has the hook, so no restart.
    view.update(cx, |v, cx| v.toggle_remote(cx));
    wait_for(&view, cx, "remote off", |v| v.transcript.remote.pending.is_none() && !v.transcript.remote.wanted);
    let pid = view.read_with(cx, |v, _| v.session.as_ref().unwrap().pid());
    view.update(cx, |v, cx| v.toggle_remote(cx));
    view.read_with(cx, |v, _| assert_eq!(v.session.as_ref().unwrap().pid(), pid, "no second restart"));
}

/// A session with the new-session setting on, once its first turn is running. The `interrupt` scenario keeps the
/// turn open until it is interrupted, so "mid-turn" holds however slow the machine is. Returns (session id, pid).
fn mid_turn_session(cx: &mut TestAppContext) -> (Entity<ChatView>, &mut VisualTestContext, String, u32) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("interrupt", Some("hi"))));
    view.update(cx, |v, _| v.settings.rc_new_session = true);
    wait_for(&view, cx, "turn running", |v| v.turn_active && v.busy() && v.current_session_id().is_some());
    let (sid, pid) = view.read_with(cx, |v, _| (v.current_session_id().unwrap(), v.session.as_ref().unwrap().pid()));
    (view, cx, sid, pid)
}

/// Remote Control turned on mid-turn: the running turn is not cut off, and the process is restarted with the
/// new-session hook as soon as the turn ends, so `ccx new` works from then on.
#[gpui::test]
fn remote_control_on_mid_turn_adds_the_hook_when_the_turn_ends(cx: &mut TestAppContext) {
    let (view, cx, sid, old_pid) = mid_turn_session(cx);
    view.update(cx, |v, cx| v.toggle_remote(cx));
    // Some frames with the turn still running: the process is left alone.
    for _ in 0..10 {
        wait_for(&view, cx, "a frame", |_| true);
    }
    view.read_with(cx, |v, _| {
        let s = v.session.as_ref().unwrap();
        assert!(v.turn_active && s.pid() == old_pid, "the running turn is not cut off");
        assert!(s.config.prompt_hook.is_none() && v.transcript.remote.wanted);
    });
    view.update(cx, |v, cx| v.interrupt(cx));
    wait_for(&view, cx, "restart after the turn", |v| v.session.as_ref().is_some_and(|s| s.pid() != old_pid));
    view.read_with(cx, |v, _| {
        let s = v.session.as_ref().unwrap();
        assert!(s.config.prompt_hook.is_some(), "the new process carries the hook");
        assert_eq!(s.config.resume.as_deref(), Some(sid.as_str()), "same session, resumed");
        assert!(v.transcript.remote.wanted && v.turns == 1 && !v.turn_active);
    });
    wait_for(&view, cx, "remote on", |v| v.transcript.remote.url.is_some());
}

/// The same for a session parked mid-turn: it is restarted in the background once its turn ends.
#[gpui::test]
fn remote_control_on_mid_turn_reaches_a_parked_session(cx: &mut TestAppContext) {
    let (view, cx, sid, old_pid) = mid_turn_session(cx);
    let uid = view.read_with(cx, |v, _| v.uid);
    view.update(cx, |v, cx| {
        v.toggle_remote(cx);
        let cwd = v.cwd.clone();
        v.new_session(cwd, cx);
    });
    view.read_with(cx, |v, _| {
        let p = v.parked.iter().find(|p| p.uid == uid).unwrap();
        p.session.as_ref().unwrap().interrupt().unwrap();
    });
    wait_for(&view, cx, "parked restart", |v| v.parked.iter().any(|p| p.uid == uid && p.session.as_ref().is_some_and(|s| s.pid() != old_pid)));
    view.read_with(cx, |v, _| {
        let p = v.parked.iter().find(|p| p.uid == uid).unwrap();
        let s = p.session.as_ref().unwrap();
        assert!(s.config.prompt_hook.is_some() && s.config.resume.as_deref() == Some(sid.as_str()));
        assert!(p.transcript.remote.wanted && p.turns == 1);
    });
}

/// Turned on and off again within the turn: nothing is restarted when it ends.
#[gpui::test]
fn remote_control_on_then_off_mid_turn_restarts_nothing(cx: &mut TestAppContext) {
    let (view, cx, _, old_pid) = mid_turn_session(cx);
    view.update(cx, |v, cx| v.toggle_remote(cx));
    view.update(cx, |v, cx| v.toggle_remote(cx));
    view.update(cx, |v, cx| v.interrupt(cx));
    wait_for(&view, cx, "turn end", |v| !v.turn_active && !v.busy());
    for _ in 0..10 {
        wait_for(&view, cx, "a frame", |_| true);
    }
    view.read_with(cx, |v, _| assert_eq!(v.session.as_ref().unwrap().pid(), old_pid));
}

#[gpui::test]
fn pasting_an_image_queues_an_attachment(cx: &mut TestAppContext) {
    cx.update(crate::composer::bind_keys);
    let opts = Arc::new(Options { claude: "unused".into(), cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    let composer = view.read_with(cx, |v, _| v.composer.clone());
    cx.update(|window, cx| window.focus(&composer.focus_handle(cx)));
    let png = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/red.png")).unwrap();
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, png.clone()))));
    cx.simulate_keystrokes("ctrl-v");
    view.read_with(cx, |v, _| {
        assert_eq!(v.attachments, vec![Attachment::pasted("image/png", png, 1, None)]);
        assert!(matches!(&v.attachments[0], Attachment::Pasted { thumb, .. } if thumb.0.is_some()), "the pasted image has a preview");
    });
    assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "");
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("plain".into())));
    cx.simulate_keystrokes("ctrl-v");
    assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "plain");
    view.read_with(cx, |v, _| assert_eq!(v.attachments.len(), 1));
}

#[gpui::test]
fn sent_attachments_show_in_the_user_message(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    let png = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/red.png")).unwrap();
    view.update(cx, |v, cx| {
        v.attachments.push(Attachment::Path(PathBuf::from("notes.md")));
        v.attachments.push(Attachment::pasted("image/png", png, 1, None));
        v.submit("look".into(), cx);
        assert!(v.attachments.is_empty());
    });
    // Images are prepared on a worker, so the message appears a moment later.
    wait_for(&view, cx, "the user message", |v| v.transcript.items.iter().any(|i| matches!(i, Item::User { .. })));
    view.update(cx, |v, _| {
        let ix = v.transcript.items.iter().position(|i| matches!(i, Item::User { .. })).unwrap();
        let Item::User { text } = &v.transcript.items[ix] else { unreachable!() };
        assert!(text.starts_with("look
") && text.contains("notes.md") && !text.contains("pasted-image-1.png"), "files are listed; a pasted image is drawn instead");
        assert_eq!(v.user_images.get(&ix).map(|s| s.len()), Some(1), "the pasted image is drawn in the message");
    });
}

fn opts_with(scenario: &str, auto: &str, extra: &[(&str, String)]) -> Arc<Options> {
    let mut o = Arc::try_unwrap(multi_opts(scenario, Some(auto))).ok().unwrap();
    o.env.extend(extra.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))));
    Arc::new(o)
}

/// A session opened again from its file draws the same images: a tool's, and those sent with a message.
#[gpui::test]
fn reopened_sessions_show_their_images(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    let png = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/red.png")).unwrap();
    let image = serde_json::json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": ccx_proto::base64_encode(&png)}});
    let lines = [
        serde_json::json!({"type": "user", "message": {"role": "user", "content": [image, {"type": "text", "text": "look"}]}}),
        serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Read", "input": {"file_path": "a.png"}}]}}),
        serde_json::json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": [image]}]}}),
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.jsonl");
    std::fs::write(&path, lines.map(|l| l.to_string()).join("\n")).unwrap();
    view.update(cx, |v, cx| {
        load_history_into(&mut v.transcript, &mut v.user_images, &path);
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let said = v.transcript.items.iter().position(|i| matches!(i, Item::User { .. })).unwrap();
        assert_eq!(v.user_images.get(&said).map(|s| s.len()), Some(1), "the image sent with the message");
        let read = v.transcript.items.iter().find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).unwrap();
        assert_eq!(v.images.get(&read.id, &read.images, None).len(), 1, "the image the tool returned");
    });
}

/// Read on a PNG: the tool row carries the decoded image, the cache turns it into a drawable one with its real
/// size, and the lightbox opens and closes with Esc.
#[gpui::test]
fn tool_result_images_are_shown(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("image", Some("look at the screenshot"))));
    let has_image = |v: &ChatView| v.transcript.items.iter().any(|i| matches!(i, Item::Tool(t) if !t.images.is_empty()));
    wait_for(&view, cx, "image tool result", |v| has_image(v) && !v.busy());
    let (w, h) = view.read_with(cx, |v, _| {
        let t = v.transcript.items.iter().find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).unwrap();
        let shown = v.images.get(&t.id, &t.images, None);
        assert_eq!(shown.len(), 1);
        (shown[0].w, shown[0].h)
    });
    assert_eq!((w, h), (240, 150));
    view.update(cx, |v, cx| {
        let t = v.transcript.items.iter().find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).unwrap();
        let s = v.images.get(&t.id, &t.images, None);
        v.lightbox = Some(images::Lightbox::new(s[0].image.clone(), w, h));
        cx.notify();
    });
    cx.run_until_parked();
    // Ctrl+C with the image open puts that image on the clipboard.
    let composer = view.read_with(cx, |v, _| v.composer.clone());
    cx.update(|window, cx| window.focus(&composer.focus_handle(cx)));
    cx.dispatch_action(crate::composer::Copy);
    let copied = cx.update(|_, cx| cx.read_from_clipboard()).expect("something on the clipboard");
    assert!(matches!(copied.entries().first(), Some(ClipboardEntry::Image(i)) if i.format == ImageFormat::Png));
    view.read_with(cx, |v, _| {
        assert!(v.lightbox.is_some(), "copying leaves the image open");
        assert!(v.toasts.list.iter().any(|t| matches!(&t.notice, Notice::Info(m) if m.starts_with("Image copied"))));
    });
    cx.dispatch_action(Interrupt);
    view.read_with(cx, |v, _| assert!(v.lightbox.is_none(), "Esc closes the full-size view first"));
}

/// A click on a drawn Mermaid diagram (`md_view::DiagramHandler`) opens it in the same full-size view as an image.
#[gpui::test]
fn diagram_click_opens_the_lightbox(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    let png = Arc::new(Image::from_bytes(ImageFormat::Png, Vec::new()));
    cx.update(|window, cx| {
        let h = cx.try_global::<md_view::DiagramHandler>().cloned().expect("handler set by the chat view");
        (h.0)(png, 300, 200, window, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.lightbox.is_some(), "the diagram opens full size"));
    cx.dispatch_action(Interrupt);
    view.read_with(cx, |v, _| assert!(v.lightbox.is_none(), "Esc closes it"));
}

/// Escape closes the dialog on top and nothing else: not the turn running below it, and not the question it covers.
#[gpui::test]
fn escape_closes_the_open_dialog_before_anything_below(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    type Open = fn(&mut ChatView, &mut Window, &mut Context<ChatView>);
    let dialogs: [(&str, Open, fn(&ChatView) -> bool); 9] = [
        ("search", |v, w, cx| v.toggle_search(None, w, cx), |v| v.gsearch.open),
        ("switcher", |v, w, cx| v.toggle_switcher(w, cx), |v| v.switcher.open),
        ("usage", |v, _, cx| v.toggle_usage(cx), |v| v.usage.open),
        ("branches", |v, _, cx| v.toggle_branches_page(cx), |v| v.branches.open),
        ("improvements", |v, _, cx| v.toggle_improve(cx), |v| v.improve_ui.open),
        ("git", |v, _, cx| v.toggle_git_page(cx), |v| v.git.open),
        ("workflows", |v, _, cx| v.toggle_workflows_page(cx), |v| v.workflows.open),
        ("accounts", |v, _, cx| v.toggle_accounts_page(cx), |v| v.accounts.open),
        ("settings", |v, _, cx| v.toggle_settings(cx), |v| v.settings_open),
    ];
    for (name, open, is_open) in dialogs {
        view.update_in(cx, |v, w, cx| {
            v.confirm_quit = false;
            open(v, w, cx);
            assert!(is_open(v), "{name} opened");
        });
        cx.run_until_parked();
        cx.dispatch_action(Interrupt);
        view.read_with(cx, |v, _| {
            assert!(!is_open(v), "Esc closes {name}");
            assert_eq!(v.transcript.items.len(), 0, "and does not reach the session");
        });
    }
    // An open list inside the dialog goes first.
    view.update_in(cx, |v, _, cx| {
        v.toggle_settings(cx);
        v.dropdown_open = Some("model");
    });
    cx.dispatch_action(Interrupt);
    view.read_with(cx, |v, _| assert!(v.settings_open && v.dropdown_open.is_none()));
    cx.dispatch_action(Interrupt);
    view.read_with(cx, |v, _| assert!(!v.settings_open));
    // Opening one while another is up replaces it.
    view.update_in(cx, |v, w, cx| {
        v.toggle_settings(cx);
        v.toggle_search(None, w, cx);
        assert!(v.gsearch.open && !v.settings_open);
    });
}

/// AskUserQuestion opens the question modal (not the Allow card) and the picks go back as `updatedInput.answers`.
#[gpui::test]
fn ask_user_question_answers_reach_the_cli(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let log = std::env::temp_dir().join(format!("ccx-ask-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let opts = opts_with("ask", "set up the service", &[("MOCK_CLAUDE_RESPONSES_LOG", log.display().to_string())]);
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    wait_for(&view, cx, "question", |v| !v.transcript.permissions.is_empty());
    view.update(cx, |v, cx| v.ask_sync(cx));
    view.update_in(cx, |v, w, cx| {
        assert!(v.ask_showing());
        assert!(v.permission_bar(cx).is_none(), "the generic Allow card stays hidden");
        let a = v.ask.as_mut().unwrap();
        assert_eq!(a.qs.len(), 2);
        assert!(a.pick(0));
        a.tab = 1;
        a.pick(1);
        a.pick(2);
        v.ask_submit(w, cx);
    });
    wait_for(&view, cx, "turn end", |v| !v.busy() && v.transcript.last_result.is_some());
    let sent = std::fs::read_to_string(&log).unwrap();
    let r: Value = serde_json::from_str(sent.lines().last().unwrap()).unwrap();
    let resp = &r["response"]["response"];
    assert_eq!(resp["behavior"], "allow");
    assert_eq!(resp["updatedInput"]["answers"], serde_json::json!({"Which database should the service use?": "Postgres", "Which extras do you want?": "Metrics, Docs"}));
    assert!(resp["updatedInput"]["questions"].is_array(), "original input kept");
    view.read_with(cx, |v, _| assert!(v.ask.is_none()));
}

/// Text typed into "Other" counts as an answer right away: the Submit button works before anything saved the box.
#[gpui::test]
fn ask_submit_is_ready_while_other_is_being_typed(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let opts = opts_with("ask", "set up the service", &[]);
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    wait_for(&view, cx, "question", |v| !v.transcript.permissions.is_empty());
    view.update(cx, |v, cx| v.ask_sync(cx));
    // First question answered by an option; the last one only has an "Other" box.
    view.update(cx, |v, _| {
        let a = v.ask.as_mut().unwrap();
        a.pick(0);
        a.tab = a.qs.len() - 1;
        a.other_on[a.tab] = true;
    });
    view.read_with(cx, |v, cx| assert!(!v.ask_ready(cx), "an empty Other is not an answer"));
    let ed = view.read_with(cx, |v, _| v.ask_other.clone());
    ed.update(cx, |c, cx| c.set_text("my own answer", cx));
    view.read_with(cx, |v, cx| {
        assert!(v.ask.as_ref().unwrap().other_text[v.ask.as_ref().unwrap().tab].is_empty(), "nothing has saved the box yet");
        assert!(v.ask_ready(cx), "typed text is enough");
    });
}

/// ExitPlanMode opens the plan card (not the Allow card); approving sends an allow that switches the session to the
/// picked mode, and the mode picker follows.
#[gpui::test]
fn plan_approval_sets_the_mode(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let log = std::env::temp_dir().join(format!("ccx-plan-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let opts = opts_with("plan", "plan a health endpoint", &[("MOCK_CLAUDE_RESPONSES_LOG", log.display().to_string())]);
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    wait_for(&view, cx, "plan", |v| !v.transcript.permissions.is_empty());
    view.update(cx, |v, cx| v.plan_sync(cx));
    view.update_in(cx, |v, w, cx| {
        assert!(v.plan_showing());
        assert!(v.permission_bar(cx).is_none(), "the generic Allow card stays hidden");
        assert!(!v.plan.as_ref().unwrap().md.is_empty());
        v.plan_approve(PermissionMode::AcceptEdits, w, cx);
    });
    wait_for(&view, cx, "turn end", |v| !v.busy() && v.transcript.last_result.is_some());
    let sent = std::fs::read_to_string(&log).unwrap();
    let r: Value = serde_json::from_str(sent.lines().last().unwrap()).unwrap();
    let resp = &r["response"]["response"];
    assert_eq!(resp["behavior"], "allow");
    assert_eq!(resp["updatedPermissions"], serde_json::json!([{"type":"setMode","mode":"acceptEdits","destination":"session"}]));
    view.read_with(cx, |v, _| assert!(v.plan.is_none() && v.mode == PermissionMode::AcceptEdits));
}

/// "Cancel" denies the plan, says so, and leaves the mode alone.
#[gpui::test]
fn plan_cancel_denies(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let log = std::env::temp_dir().join(format!("ccx-plan-cancel-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let opts = opts_with("plan", "plan a health endpoint", &[("MOCK_CLAUDE_RESPONSES_LOG", log.display().to_string())]);
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    wait_for(&view, cx, "plan", |v| !v.transcript.permissions.is_empty());
    view.update(cx, |v, cx| v.plan_sync(cx));
    let mode = view.read_with(cx, |v, _| v.mode);
    view.update_in(cx, |v, w, cx| v.plan_cancel(w, cx));
    wait_for(&view, cx, "turn end", |v| !v.busy() && v.transcript.last_result.is_some());
    let sent = std::fs::read_to_string(&log).unwrap();
    let r: Value = serde_json::from_str(sent.lines().last().unwrap()).unwrap();
    let resp = &r["response"]["response"];
    assert_eq!(resp["behavior"], "deny");
    assert!(resp["message"].as_str().unwrap().contains("cancelled"));
    view.read_with(cx, |v, _| assert!(v.plan.is_none() && v.mode == mode));
}

/// "Change" denies with the user's feedback and leaves the mode alone.
#[gpui::test]
fn plan_feedback_keeps_planning(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let log = std::env::temp_dir().join(format!("ccx-plan-fb-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let opts = opts_with("plan", "plan a health endpoint", &[("MOCK_CLAUDE_RESPONSES_LOG", log.display().to_string())]);
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    wait_for(&view, cx, "plan", |v| !v.transcript.permissions.is_empty());
    view.update(cx, |v, cx| v.plan_sync(cx));
    let mode = view.read_with(cx, |v, _| v.mode);
    view.update_in(cx, |v, w, cx| v.plan_keep_planning("use /healthz instead".into(), w, cx));
    wait_for(&view, cx, "turn end", |v| !v.busy() && v.transcript.last_result.is_some());
    let sent = std::fs::read_to_string(&log).unwrap();
    let r: Value = serde_json::from_str(sent.lines().last().unwrap()).unwrap();
    let resp = &r["response"]["response"];
    assert_eq!(resp["behavior"], "deny");
    assert!(resp["message"].as_str().unwrap().contains("use /healthz instead"));
    view.read_with(cx, |v, _| assert!(v.plan.is_none() && v.mode == mode));
}

/// A turn refused by a usage limit opens the modal with auto-continue already ticked. Unticked, nothing is sent even
/// after the reset; ticked, "Continue" goes out once, and a turn that then succeeds clears the state.
#[gpui::test]
fn usage_limit_auto_continues_unless_unticked(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("limit,simple", Some("do the thing"))));
    wait_for(&view, cx, "limit hit", |v| v.limit.is_some() && !v.busy());
    view.read_with(cx, |v, _| {
        let l = v.limit.as_ref().unwrap();
        assert!(l.modal && l.auto, "the modal opens with the box ticked");
        assert_eq!(l.hit.kind, "five_hour");
        assert!(l.hit.resets_at.is_some());
    });
    view.update(cx, |v, cx| {
        v.limit_arm(false, cx);
        assert!(v.limit.as_ref().unwrap().modal, "unticking leaves the card open");
        // Pretend the window reset a while ago.
        let l = v.limit.as_mut().unwrap();
        l.since -= 600;
        l.hit.resets_at = Some(accounts::epoch(SystemTime::now()) - 300);
    });
    for _ in 0..5 {
        view.update(cx, |v, cx| {
            v.pump(cx);
            v.limit_tick(cx);
        });
    }
    view.read_with(cx, |v, _| assert_eq!(v.turns, 1, "unticked: nothing is resent"));
    view.update(cx, |v, cx| v.limit_arm(true, cx));
    wait_for(&view, cx, "auto-continue turn", |v| v.turns == 2 && !v.busy() && v.transcript.last_result.as_ref().is_some_and(|r| !r.is_error));
    view.read_with(cx, |v, _| {
        assert!(v.transcript.items.iter().any(|i| matches!(i, Item::User { text } if text == limit::CONTINUE_TEXT)));
        assert!(v.limit.is_none(), "a successful turn clears the limit");
    });
}

/// A turn that wraps up past the limit holds the queue and arms auto-continue without a modal. Continuing at the reset
/// sends "Continue", and the held message follows once that turn ends cleanly.
#[gpui::test]
fn a_wrap_up_holds_the_queue_until_the_continue(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("wrapup,simple,simple", None)));
    view.update(cx, |v, cx| {
        v.enqueue("after that".into(), cx);
        v.submit("do the thing".into(), cx);
    });
    wait_for(&view, cx, "queue held", |v| v.limit.is_some() && v.outbox.paused.is_some() && !v.busy());
    view.read_with(cx, |v, _| {
        let l = v.limit.as_ref().unwrap();
        assert!(l.hit.wrapped_up && !l.modal && l.auto, "armed, no modal");
        assert_eq!(v.outbox.paused, Some(outbox::WRAPPED_PAUSE));
        assert_eq!(v.turns, 1);
    });
    view.update(cx, |v, _| {
        // Pretend the window reset a while ago.
        let l = v.limit.as_mut().unwrap();
        l.since -= 600;
        l.hit.resets_at = Some(accounts::epoch(SystemTime::now()) - 300);
    });
    wait_for(&view, cx, "continue, then the queued message", |v| v.turns == 3 && !v.busy() && !v.turn_active);
    view.read_with(cx, |v, _| {
        let sent: Vec<&str> = v.transcript.items.iter().filter_map(|i| if let Item::User { text } = i { Some(text.as_str()) } else { None }).collect();
        assert_eq!(sent, ["do the thing", limit::CONTINUE_TEXT, "after that"]);
        assert!(v.limit.is_none() && v.outbox.items.is_empty());
    });
}

/// A saved session whose transcript has an unfinished background task lists it right after opening, until the task
/// is killed: nothing writes its output any more.
#[gpui::test]
fn opening_a_saved_session_lists_its_unfinished_tasks(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("t1.output");
    let writer = std::fs::File::create(&out).unwrap();
    let o = out.to_string_lossy().replace('\\', "\\\\");
    let text = [
        r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"u1","name":"Bash","input":{"command":"x","description":"gate","run_in_background":true}}]}}"#.to_owned(),
        format!(r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"u1","content":"Command running in background with ID: t1. Output is being written to: {o}"}}]}}}}"#),
    ]
    .join("\n");
    let path = dir.path().join("s.jsonl");
    std::fs::write(&path, text).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, cx| v.open_saved(ccx_history::SessionInfo { id: "s".into(), path, env: ccx_history::Environment::from_path(&std::env::temp_dir()), title: "t".into(), renamed: false, last_prompt: None, modified: std::time::SystemTime::now(), bytes: 0 }, cx));
    view.read_with(cx, |v, _| assert_eq!(v.transcript.background.len(), 1));
    drop(writer);
    if cfg!(windows) {
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.transcript.background.is_empty()));
    }
}

/// Going back to before the first message sent after reopening a session continues the saved conversation (a fork
/// after its last reply) instead of starting an empty one.
#[gpui::test]
fn rewinding_the_first_new_message_of_a_reopened_session_keeps_what_was_saved(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.jsonl");
    let text = [
        r#"{"type":"user","uuid":"q1","message":{"role":"user","content":"saved question"}}"#,
        r#"{"type":"assistant","uuid":"a-last","message":{"role":"assistant","content":[{"type":"text","text":"saved answer"}]}}"#,
    ];
    std::fs::write(&path, text.join("\n")).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, cx| v.open_saved(ccx_history::SessionInfo { id: "s".into(), path, env: ccx_history::Environment::from_path(&std::env::temp_dir()), title: "t".into(), renamed: false, last_prompt: None, modified: std::time::SystemTime::now(), bytes: 0 }, cx));
    view.update(cx, |v, _| {
        assert_eq!(v.turn_end.get(&0).map(String::as_str), Some("a-last"));
        // The first new turn ran: its message is u1.
        v.user_anchors.insert(v.transcript.items.len(), "u1".into());
        v.transcript.push_user("new question");
        v.transcript.init = Some(ccx_proto::InitInfo { session_id: "s".into(), ..Default::default() });
        v.turns = 1;
        v.rewind_conversation("u1", false).unwrap();
        assert_eq!((v.resume.as_deref(), v.resume_at.as_deref()), (Some("s"), Some("a-last")));
        assert!(v.transcript.items.iter().any(|i| matches!(i, Item::User { text, .. } if text == "saved question")), "the saved rows stay");
    });
}

/// X0: an edited `settings.json` applies live, an echo of our own save does nothing, and a broken file is refused.
#[gpui::test]
fn settings_file_edits_apply_live(cx: &mut TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    let before = view.read_with(cx, |v, _| (v.settings.width, v.transcript.items.len()));
    // Echo: the bytes we would save ourselves change nothing.
    let own = view.read_with(cx, |v, _| v.settings.to_bytes());
    view.update(cx, |v, cx| v.apply_settings_bytes(&own, cx));
    assert_eq!(view.read_with(cx, |v, _| v.transcript.items.len()), before.1);
    // A real edit: width wide.
    view.update(cx, |v, cx| v.apply_settings_bytes(br#"{"width":"wide"}"#, cx));
    assert_eq!(view.read_with(cx, |v, _| v.settings.width), crate::settings::Width::Wide);
    // A broken file keeps the settings.
    view.update(cx, |v, cx| v.apply_settings_bytes(b"{ nope", cx));
    assert_eq!(view.read_with(cx, |v, _| v.settings.width), crate::settings::Width::Wide);
}

/// X2: the Git card reads the folder's status, ticking files and confirming a commit commits only those.
#[gpui::test]
fn git_card_status_and_commit(cx: &mut TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let d = tempfile::tempdir().unwrap();
    let g = |a: &[&str]| assert!(ccx_git::run(d.path(), a).unwrap().ok, "git {a:?}");
    g(&["init", "-q", "-b", "main"]);
    g(&["config", "user.email", "t@example.com"]);
    g(&["config", "user.name", "T"]);
    g(&["config", "commit.gpgsign", "false"]);
    std::fs::write(d.path().join("a.txt"), "1").unwrap();
    g(&["add", "."]);
    g(&["commit", "-q", "-m", "init"]);
    std::fs::write(d.path().join("a.txt"), "2").unwrap();
    std::fs::write(d.path().join("b.txt"), "3").unwrap();
    let opts = Arc::new(Options { claude: exe, cwd: d.path().to_path_buf(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    let wait = |cx: &mut gpui::VisualTestContext, view: &Entity<ChatView>, f: &dyn Fn(&ChatView) -> bool| {
        for _ in 0..200 {
            cx.run_until_parked();
            if view.read_with(cx, |v, _| f(v)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out");
    };
    view.update(cx, |v, cx| v.git_refresh(cx));
    wait(cx, &view, &|v| v.git.status.is_some());
    assert_eq!(view.read_with(cx, |v, _| v.git.status.as_ref().unwrap().entries.len()), 2);
    // A row's diff opens on the page without ticking the file, and closes again.
    view.update(cx, |v, cx| {
        v.toggle_git_page(cx);
        v.git_toggle_diff("a.txt", cx);
        v.git_toggle_diff("b.txt", cx);
    });
    let counts = |v: &ChatView, p: &str| v.git.diffs.get(p).and_then(|d| d.as_ref()?.as_ref().ok()).map(|d| (d.files[0].0.diff.added, d.files[0].0.diff.removed));
    wait(cx, &view, &|v| counts(v, "a.txt") == Some((1, 1)) && counts(v, "b.txt") == Some((1, 0)));
    assert!(view.read_with(cx, |v, _| v.git.selected.is_empty()));
    view.update(cx, |v, cx| v.git_toggle_diff("b.txt", cx));
    assert!(view.read_with(cx, |v, _| !v.git.diffs.contains_key("b.txt")));
    // Nothing ticked: asking to commit is refused with a message, not a dialog.
    view.update(cx, |v, cx| v.git_ask_commit(cx));
    assert!(view.read_with(cx, |v, _| v.git.pending.is_none() && matches!(v.git.result, Some(Err(_)))));
    // "Select all" ticks every file and, pressed again, clears them; a partial selection is completed, not cleared.
    view.update(cx, |v, cx| v.git_toggle_all(cx));
    assert_eq!(view.read_with(cx, |v, _| v.git.selected.len()), 2);
    view.update(cx, |v, cx| v.git_toggle_all(cx));
    assert!(view.read_with(cx, |v, _| v.git.selected.is_empty()));
    view.update(cx, |v, cx| {
        v.git.selected.insert("a.txt".into());
        v.git_toggle_all(cx);
    });
    assert_eq!(view.read_with(cx, |v, _| v.git.selected.len()), 2);
    view.update(cx, |v, cx| {
        v.git_toggle_all(cx);
        v.git.selected.insert("a.txt".into());
        v.git_ask_commit(cx);
    });
    assert!(view.read_with(cx, |v, _| v.git.pending == Some(super::git_view::GitAction::Commit)));
    view.update(cx, |v, cx| {
        v.git_confirm(cx);
        // Busy before git has run, and a second click does not run it again.
        assert!(v.git.running.contains_key(&v.cwd));
        v.git_confirm(cx);
    });
    wait(cx, &view, &|v| v.git.pending.is_none() && v.git.status.as_ref().is_some_and(|s| s.entries.len() == 1));
    assert!(view.read_with(cx, |v, _| v.git.running.is_empty() && matches!(v.git.result, Some(Ok(_)))));
    assert_eq!(view.read_with(cx, |v, _| v.git.status.as_ref().unwrap().entries[0].path.clone()), "b.txt");
    assert!(view.read_with(cx, |v, _| v.git.diffs.is_empty()), "a committed file's diff closes");
}

/// Ctrl+Tab steps through live sessions in sidebar order and wraps; Ctrl+J jumps to the one waiting for a permission.
#[gpui::test]
fn step_and_attention_jump(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("perm_edit", Some("edit it"))));
    let a = view.read_with(cx, |v, _| v.uid);
    view.update(cx, |v, cx| v.new_session(folder("b"), cx));
    view.update(cx, |v, cx| v.submit("hi".into(), cx)); // an empty session is dropped when left; give B a conversation
    let b = view.read_with(cx, |v, _| v.uid);
    view.update(cx, |v, cx| v.step_session(1, cx));
    assert_eq!(view.read_with(cx, |v, _| v.uid), a, "wraps around");
    view.update(cx, |v, cx| v.step_session(-1, cx));
    assert_eq!(view.read_with(cx, |v, _| v.uid), b);
    wait_for(&view, cx, "permission in A", |v| v.parked.iter().any(|p| p.uid == a && !p.transcript.permissions.is_empty()));
    view.update(cx, |v, cx| v.jump_to_attention(cx));
    assert_eq!(view.read_with(cx, |v, _| v.uid), a);
}

/// Ctrl+W closes the session on screen: a dialog over it goes first, a busy one takes a second press, and a lone
/// blank one stays.
#[gpui::test]
fn ctrl_w_closes_the_session_on_screen(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("perm_edit", None)));
    cx.update(|_, cx| cx.bind_keys([gpui::KeyBinding::new("ctrl-w", CloseSession, None), gpui::KeyBinding::new("escape", Interrupt, None)]));
    cx.update(|w, cx| w.focus(&view.read(cx).composer.focus_handle(cx)));
    let a = view.read_with(cx, |v, _| v.uid);
    cx.simulate_keystrokes("ctrl-w");
    assert_eq!(view.read_with(cx, |v, _| v.uid), a, "nothing to close");
    view.update(cx, |v, cx| v.submit("edit it".into(), cx));
    wait_for(&view, cx, "permission", |v| !v.transcript.permissions.is_empty());
    view.update(cx, |v, _| v.settings_open = true);
    cx.simulate_keystrokes("ctrl-w");
    view.read_with(cx, |v, _| assert!(!v.settings_open && v.uid == a && v.confirm_close.is_none()));
    cx.simulate_keystrokes("ctrl-w");
    view.read_with(cx, |v, _| assert!(v.uid == a && v.confirm_close == Some(a), "busy: asked first"));
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |v, _| assert!(v.uid == a && v.confirm_close.is_none() && !v.transcript.permissions.is_empty(), "called off, card untouched"));
    cx.simulate_keystrokes("ctrl-w ctrl-w");
    view.read_with(cx, |v, _| {
        assert_ne!(v.uid, a);
        assert_eq!(v.live_rows().len(), 1);
    });
}

/// X3 and X4: the background indexer feeds the search overlay and the token history.
#[gpui::test]
fn search_overlay_and_token_history(cx: &mut TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let d = tempfile::tempdir().unwrap();
    let proj = d.path().join("projects").join("p1");
    std::fs::create_dir_all(&proj).unwrap();
    let ts = |m: u32| format!("2026-12-05T06:{m:02}:00Z");
    let lines = [
        serde_json::json!({"type":"user","uuid":"u1","timestamp":ts(0),"cwd":"C:\\dev\\ccx","message":{"role":"user","content":[{"type":"text","text":"refactor the borrow checker handling"}]}}),
        serde_json::json!({"type":"assistant","uuid":"a1","timestamp":ts(1),"message":{"id":"m1","model":"claude-haiku-5-5","role":"assistant","content":[{"type":"text","text":"done refactoring"}],"usage":{"input_tokens":3,"output_tokens":9,"cache_read_input_tokens":50,"cache_creation_input_tokens":5}}}),
    ];
    std::fs::write(proj.join("s1.jsonl"), lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, _| {
        v.idx.db = d.path().join("index.db");
        v.idx.projects = Some(d.path().join("projects"));
    });
    let wait = |cx: &mut gpui::VisualTestContext, view: &Entity<ChatView>, f: &dyn Fn(&ChatView) -> bool| {
        for _ in 0..200 {
            cx.run_until_parked();
            if view.read_with(cx, |v, _| f(v)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out");
    };
    view.update(cx, |v, cx| v.index_update(cx));
    wait(cx, &view, &|v| v.idx.messages.is_some() && !v.idx.running);
    assert_eq!(view.read_with(cx, |v, _| v.idx.messages), Some(2));
    // Search: typing a query fills the hits, and a filter-only query works too.
    cx.update(|w, app| view.update(app, |v, cx| v.toggle_search(Some("borrow"), w, cx)));
    wait(cx, &view, &|v| v.gsearch.shown_for == "borrow" && !v.gsearch.hits.is_empty());
    let h = view.read_with(cx, |v, _| v.gsearch.hits[0].clone());
    assert_eq!((h.session.as_str(), h.env_name.as_str()), ("s1", "ccx"));
    assert!(h.snippet.contains('«'));
    assert!(view.read_with(cx, |v, _| v.find_item(Some("borrow"), "user", "").is_none()), "nothing loaded yet, so no item to jump to");
    // Token history: totals come from the usage table, once per API message.
    view.update(cx, |v, cx| {
        v.usage.range_days = 3650;
        v.toggle_usage(cx);
    });
    wait(cx, &view, &|v| v.usage.data.is_some());
    let t = view.read_with(cx, |v, _| v.usage.data.as_ref().unwrap().total);
    assert_eq!((t.messages, t.input, t.output, t.cache_read, t.cache_write), (1, 3, 9, 50, 5));
    assert!(view.read_with(cx, |v, _| v.usage.data.as_ref().unwrap().days.len() > 100), "one column per day, gaps filled");
    // A range picked while a load is running is loaded after it, not dropped.
    view.update(cx, |v, cx| {
        v.usage_load(cx);
        v.usage_set_range(7, cx);
    });
    wait(cx, &view, &|v| !v.usage.loading);
    assert!(view.read_with(cx, |v, _| v.usage.data.as_ref().unwrap().days.len() <= 8), "shows the range picked last");
}

/// A parked session's highlight results wake the UI no faster than its events do (M9.2).
#[test]
fn parked_highlight_results_are_rate_limited() {
    let (tx, rx) = async_channel::unbounded();
    let started = Instant::now();
    let waker = Arc::new(Waker::new(tx));
    waker.visible.store(1, Ordering::Relaxed);
    let mut md = ccx_md::IncrementalMd::new(Some(waker.highlighter(2)));
    md.push("```rust\nfn main() {}\n```\n\ntail");
    md.refresh();
    rx.recv_blocking().expect("highlight never woke the UI");
    assert!(started.elapsed() >= BG_WAKE_GAP, "woke after {:?}", started.elapsed());
}

/// Settings > Plugins lists the session's MCP servers; Disconnect asks the process, which reports the server as
/// disabled, and Connect brings it back. No prompt is sent, so a real CLI would spend no tokens.
#[gpui::test]
fn mcp_servers_disconnect_and_reconnect_from_settings(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, cx| v.load_mcp_servers(cx));
    wait_for(&view, cx, "server list", |v| v.transcript.mcp_servers().iter().any(|m| m.name == "claude.ai Gmail" && m.status == "connected"));
    let status = |v: &ChatView| v.transcript.mcp_servers().iter().find(|m| m.name == "claude.ai Gmail").map(|m| m.status.clone());
    view.update(cx, |v, cx| v.set_mcp_server("claude.ai Gmail", false, cx));
    wait_for(&view, cx, "disabled", |v| status(v).as_deref() == Some("disabled"));
    view.update(cx, |v, cx| {
        v.settings_page = SettingsPage::Plugins;
        assert!(v.plugin_settings_rows(cx).iter().any(|r| r.0 == "MCP servers"));
    });
    view.update(cx, |v, cx| v.set_mcp_server("claude.ai Gmail", true, cx));
    wait_for(&view, cx, "connected again", |v| status(v).as_deref() == Some("connected"));
    assert_eq!(view.read_with(cx, |v, _| v.turns), 0);
}

/// X6: a server the user disconnected is remembered for the session; a process started for that session (resume) comes
/// up with it connected, and ccx turns it off again once, with a notice. A reconnect drops it from the list, and nothing
/// is connected that the user had not chosen. No prompt is sent.
#[gpui::test]
fn mcp_servers_turned_off_in_a_session_are_turned_off_again_when_it_restarts(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    let status = |v: &ChatView| v.transcript.mcp_servers().iter().find(|m| m.name == "claude.ai Gmail").map(|m| m.status.clone());
    // Saved by an earlier run of this session; the new process starts with the server connected.
    view.update(cx, |v, cx| {
        v.state.set_mcp_off("s1", &["claude.ai Gmail".to_owned()].into_iter().collect());
        v.stop_session(); // the idle process started ahead of time knows nothing of s1
        v.resume = Some("s1".into());
        v.load_mcp_servers(cx);
    });
    wait_for(&view, cx, "turned off again", |v| status(v).as_deref() == Some("disabled"));
    view.read_with(cx, |v, _| {
        assert!(v.mcp_off.contains("claude.ai Gmail"));
        assert_eq!(v.turns, 0);
        assert!(v.transcript.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(t)) if t.contains("Disconnected again") && t.contains("claude.ai Gmail"))));
    });
    // Reconnecting is the user's choice and sticks: the list forgets the server and nothing turns it off again.
    view.update(cx, |v, cx| v.set_mcp_server("claude.ai Gmail", true, cx));
    wait_for(&view, cx, "connected again", |v| status(v).as_deref() == Some("connected"));
    view.update(cx, |v, _| {
        assert!(v.mcp_off.is_empty());
        v.pump_apply();
    });
    assert_eq!(view.read_with(cx, |v, _| status(v)).as_deref(), Some("connected"));
}

/// The task list is not paused between turns while a background task runs, nor in the moment before its end starts the
/// next turn.
#[gpui::test]
fn a_task_list_keeps_working_while_a_background_task_runs(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, cx| v.submit("go".into(), cx));
    wait_for(&view, cx, "the turn to end", |v| v.turns == 1 && !v.busy() && !v.turn_active);
    view.update(cx, |v, _| {
        assert!(!v.tasks_working(), "nothing runs: an open list is paused");
        v.transcript.background.push(ccx_proto::BackgroundTask { task_id: "b1".into(), task_type: "local_bash".into(), description: "tests".into() });
        assert!(v.tasks_working());
        v.transcript.background.clear();
        v.transcript.background_ended = Some(Instant::now());
        assert!(v.tasks_working(), "the task's notification turn may still start");
    });
}

/// A long list folds its older finished tasks into one line above the composer, and a click opens them.
#[gpui::test]
fn older_finished_tasks_fold_and_open_on_a_click(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, cx| {
        let todos: Vec<_> = (0..10).map(|n| serde_json::json!({ "content": format!("task {n}"), "status": if n < 6 { "completed" } else { "in_progress" }, "activeForm": "a" })).collect();
        v.transcript.push_history_tool("t1", "TodoWrite", serde_json::json!({ "todos": todos }), Some("ok".into()), false);
        v.splice_list();
        v.sync_task_lists();
        cx.notify();
    });
    cx.run_until_parked();
    let folded = cx.debug_bounds("task-fold").expect("the fold line shows");
    cx.simulate_click(folded.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.tasks_unfolded.len()), 1);
    let open = cx.debug_bounds("task-fold").expect("it stays, to close them again");
    assert!(open.top() < folded.top(), "the card grew upwards: {folded:?} {open:?}");
}

/// A settings change that needs a restart leaves a process with a background task running, and restarts it once the
/// task (and the settle time after it) is over.
#[gpui::test]
fn a_settings_restart_waits_for_background_tasks(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
    view.update(cx, |v, cx| v.submit("go".into(), cx));
    wait_for(&view, cx, "the turn to end", |v| v.turns == 1 && !v.busy() && !v.turn_active);
    view.update(cx, |v, cx| {
        v.transcript.background.push(ccx_proto::BackgroundTask { task_id: "b1".into(), task_type: "local_bash".into(), description: "tests".into() });
        v.set_effort(Some("high"), cx);
        v.pump(cx);
        assert!(v.session.is_some(), "restarting now would kill the task");
        assert!(v.waiting_to_act());
        v.transcript.background.clear();
        v.transcript.background_ended = Some(Instant::now());
        v.pump(cx);
        assert!(v.session.is_some(), "the task's notification turn may still start");
        v.transcript.background_ended = None;
        v.pump(cx);
        assert!(v.session.is_none() && v.restart_pending.is_empty());
    });
}

/// A click on "Run in background" shows as pending at once, and the request goes out without waiting.
#[gpui::test]
fn run_in_background_is_pending_at_once_and_ends_the_call(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("slow_bash", Some("run it"))));
    let running = |v: &ChatView| v.transcript.items.iter().find_map(|i| match i { Item::Tool(t) if t.status == ToolStatus::Running && t.input.is_some() => Some(t.id.clone()), _ => None });
    wait_for(&view, cx, "a running command", |v| running(v).is_some());
    let id = view.read_with(cx, |v, _| running(v).unwrap());
    view.update(cx, |v, cx| v.background_tool(&id, cx));
    assert!(view.read_with(cx, |v, _| v.bg_asked.contains(&id)), "the button is pending before any reply");
    wait_for(&view, cx, "the command's result", |v| running(v).is_none());
}

#[test]
fn a_local_model_id_survives_the_picker_lookup_and_a_foreign_name_does_not() {
    assert_eq!(defaults::model_id(Some("ollama:a:1b")), Some("ollama:a:1b"));
    assert_eq!(defaults::model_id(Some("ollama:a:1b")).map(|a| a.as_ptr()), defaults::model_id(Some("ollama:a:1b")).map(|a| a.as_ptr()));
    assert_eq!(defaults::model_id(Some("llama3")), None);
}

/// Hovering a reply shows its token count in the margin right of it: no row moves or grows. A pointer only passing
/// through leaves nothing behind, one that rested there leaves a count that fades out.
#[gpui::test]
fn hovering_a_reply_shows_its_token_count_without_moving_any_text(cx: &mut TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, cx| {
        v.live_from = usize::MAX; // no entry animation, so rows have their final size at once
        v.transcript.begin_frame();
        v.transcript.push_user("go");
        for i in 1..=60 {
            v.transcript.push_history_text(&format!("Reply {i}."));
            v.transcript.tokens.insert(i, 1986);
        }
        v.splice_list();
        v.list.scroll_to(ListOffset { item_ix: usize::MAX, offset_in_item: px(0.) });
        cx.notify();
    });
    cx.run_until_parked();
    // One row each: the hovered reply and the one under it, both near the bottom of the screen.
    let rows = |cx: &mut gpui::VisualTestContext| view.update(cx, |v, _| (v.list.bounds_for_item(58).unwrap(), v.list.bounds_for_item(59).unwrap()));
    let (reply, next) = rows(cx);
    let over = point(reply.center().x, reply.bottom() - px(8.));
    let away = point(px(2.), px(2.));
    assert!(cx.debug_bounds("reply-tokens").is_none());
    cx.simulate_mouse_move(over, None, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(rows(cx), (reply, next), "nothing moves");
    let note = cx.debug_bounds("reply-tokens").expect("the count shows");
    assert!(note.left() > reply.center().x && note.right() <= reply.right(), "in the right margin: {note:?} {reply:?}");
    assert!(note.top() >= reply.top() && note.bottom() <= reply.bottom(), "level with its reply only: {note:?} {reply:?}");

    // Gone again at once: it was never fully visible, so there is nothing to fade out. The hover is dated ahead, as a
    // loaded machine can take longer than the fade over the checks above.
    view.update(cx, |v, _| v.hovered_reply.as_mut().unwrap().2 += Duration::from_secs(60));
    cx.simulate_mouse_move(away, None, Modifiers::default());
    cx.run_until_parked();
    // Asked of the state: GPUI never clears `debug_bounds`, so a count drawn in an earlier frame may still be listed.
    assert!(view.update(cx, |v, _| v.hovered_reply.is_none() && v.left_reply.is_none()));

    // After a rest it fades out instead.
    cx.simulate_mouse_move(over, None, Modifiers::default());
    cx.run_until_parked();
    view.update(cx, |v, _| v.hovered_reply.as_mut().unwrap().2 -= Duration::from_secs(1));
    cx.simulate_mouse_move(away, None, Modifiers::default());
    cx.run_until_parked();
    assert!(view.update(cx, |v, _| v.hovered_reply.is_none() && v.left_reply.is_some()));
    assert_eq!(rows(cx), (reply, next));
}
