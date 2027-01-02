use super::view::*;
use super::*;


#[test]
fn plan_usage_helpers() {
    assert_eq!(countdown(30), "<1m");
    assert_eq!(countdown(12 * 60), "12m");
    assert_eq!(countdown(97 * 60), "1h 37m");
    assert_eq!(countdown(2 * 86_400 + 3 * 3600 + 59), "2d 3h");
    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
    let l = |pct: f64, secs: u64, live: bool| Limit { pct, resets_at: Some(5_000), seen: t0 + Duration::from_secs(secs), live };
    // The newer figure wins, whichever source it comes from.
    assert_eq!(freshest(Some(l(10., 5, true)), Some(l(20., 9, false))).unwrap().pct, 20.);
    assert_eq!(freshest(Some(l(10., 9, true)), Some(l(20., 5, false))).unwrap().pct, 10.);
    assert_eq!(freshest(None, Some(l(20., 5, false))).unwrap().pct, 20.);
    assert_eq!(freshest(None, None), None);
    // A slightly lower later reading of the same window is lag, not a drop; after a reset it is real.
    assert_eq!(freshest(Some(l(23., 5, true)), Some(l(20., 9, false))).unwrap().pct, 23.);
    let next = Limit { resets_at: Some(23_000), ..l(2., 9, true) };
    assert_eq!(freshest(Some(l(8., 5, true)), Some(next)).unwrap().pct, 2.);
    // A window whose reset time has passed no longer counts.
    assert!(!l(50., 0, true).has_reset(SystemTime::UNIX_EPOCH + Duration::from_secs(4_999)));
    assert!(l(50., 0, true).has_reset(SystemTime::UNIX_EPOCH + Duration::from_secs(5_000)));
}

#[test]
fn live_rate_limits_beat_a_stale_cswap_figure() {
    let w = Arc::new(Waker::new(async_channel::unbounded().0));
    let mut a = AccountsState::with_cswap(None, w);
    assert_eq!(a.limit(1, FIVE_HOUR), None);
    a.set_running(1, Some(Run { account: 3, isolated: true }));
    let ev = ccx_proto::parse_line(r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","utilization":0.95,"resetsAt":20,"unifiedWindows":{"five_hour":{"utilization":0.12,"resetsAt":10},"seven_day":{"utilization":0.95,"resetsAt":20}}}}"#).unwrap().unwrap();
    let ccx_proto::Event::RateLimit(r) = ev.event else { panic!() };
    a.observe(1, &r);
    let five = a.limit(1, FIVE_HOUR).unwrap();
    assert!((five.pct - 12.0).abs() < 1e-9 && five.live && five.resets_at == Some(10));
    assert!((a.limit(1, SEVEN_DAY).unwrap().pct - 95.0).abs() < 1e-9);
    // Filed under the account that process runs on, not another one.
    assert_eq!(a.limit_of(3, FIVE_HOUR), Some(five));
    assert_eq!(a.limit_of(1, FIVE_HOUR), None);
    a.observe(2, &r); // a session with no known account: nowhere to file it
    assert_eq!(a.live.len(), 1);
}

#[test]
fn session_use_is_the_rise_since_the_session_started() {
    let w = Arc::new(Waker::new(async_channel::unbounded().0));
    let mut a = AccountsState::with_cswap(None, w);
    a.set_running(1, Some(Run { account: 3, isolated: true }));
    let ev = |five: f64, reset: u64| {
        let line = format!(r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"allowed","rateLimitType":"five_hour","utilization":{five},"resetsAt":{reset},"unifiedWindows":{{"five_hour":{{"utilization":{five},"resetsAt":{reset}}}}}}}}}"#);
        let ccx_proto::Event::RateLimit(r) = ccx_proto::parse_line(&line).unwrap().unwrap().event else { panic!() };
        r
    };
    let future = epoch(SystemTime::now()) + 3_600;
    assert_eq!(a.session_used(1, FIVE_HOUR), None);
    a.observe(1, &ev(0.10, future));
    assert!(a.session_used(1, FIVE_HOUR).unwrap().0.abs() < 1e-9, "first reading is the baseline");
    a.observe(1, &ev(0.16, future));
    assert!((a.session_used(1, FIVE_HOUR).unwrap().0 - 6.0).abs() < 1e-9);
    // A second session on the same account starts from the last figure known for it (16%), so its first reading counts
    // what it used since then.
    a.set_running(2, Some(Run { account: 3, isolated: true }));
    a.observe(2, &ev(0.20, future));
    assert!((a.session_used(2, FIVE_HOUR).unwrap().0 - 4.0).abs() < 1e-9);
    // Session 1 reading the same 20% again is not credited with session 2's rise: the shares never exceed the account's.
    a.observe(1, &ev(0.20, future));
    assert!((a.session_used(1, FIVE_HOUR).unwrap().0 - 6.0).abs() < 1e-9);
    assert!((a.session_used(2, FIVE_HOUR).unwrap().0 - 4.0).abs() < 1e-9);
    // Moving to another account drops the figure until that account reports.
    a.set_running(1, Some(Run { account: 4, isolated: true }));
    assert_eq!(a.session_used(1, FIVE_HOUR), None);
}

#[test]
fn session_use_restarts_with_the_window() {
    let l = |pct: f64, reset: u64| Limit { pct, resets_at: Some(reset), seen: SystemTime::now(), live: true };
    let mut s = SessionUse { account: 1, points: 20.0, last: l(30., 5_000) };
    assert!((s.points(SystemTime::UNIX_EPOCH) - 20.0).abs() < 1e-9);
    assert_eq!(s.points(SystemTime::UNIX_EPOCH + Duration::from_secs(5_000)), 0.0);
    s.advance(l(4., 23_000), 4.0);
    assert!((s.points(SystemTime::UNIX_EPOCH) - 4.0).abs() < 1e-9, "a new window counts from zero");
}

use core::prelude::v1::test; // `gpui::*` also exports a `test` macro; the harness attribute must be the std one
use std::time::Duration;

fn mock_cswap(dir: &std::path::Path) -> Cswap {
    let exe = crate::test_mock::exe("mock-cswap");
    assert!(exe.exists(), "build mock-cswap first: cargo build -p mock-cswap ({exe:?})");
    let mut c = Cswap::new(exe);
    c.env.push(("MOCK_CSWAP_STATE".into(), dir.join("state.json").into()));
    c.env.push(("MOCK_CSWAP_LOG".into(), dir.join("calls.jsonl").into()));
    c
}

fn waker() -> Arc<Waker> {
    let (tx, _rx) = async_channel::unbounded();
    Arc::new(Waker::new(tx))
}

fn wait(a: &mut AccountsState, done: impl Fn(&AccountsState) -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !done(a) {
        assert!(Instant::now() < end, "timed out waiting for the accounts worker");
        std::thread::sleep(Duration::from_millis(10));
        a.drain();
    }
}

#[test]
fn lists_then_switches_and_flags_the_change() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
    wait(&mut a, |a| a.list.is_some());
    assert_eq!(a.list.as_ref().unwrap().active, Some(1));
    // Running on #1 before the switch.
    a.set_running(7, Some(Run { account: 1, isolated: false }));
    assert!(!a.restart_due(7));
    a.start_switch(2);
    assert_eq!(a.switching, Some(2));
    wait(&mut a, |a| a.list.as_ref().is_some_and(|l| l.active == Some(2)));
    assert!(a.restart_due(7), "a changed active account must trigger session restarts");
    assert!(a.last_switch.as_deref().is_some_and(|s| s.contains("#2")));
    // The chip names the account each session runs on: the old one until it restarts, else the active one.
    assert_eq!(a.session_account(7).map(|x| x.number), Some(1));
    assert_eq!(a.session_account(8).map(|x| x.number), Some(2));
    // Only the commands we mean to run (never add/remove/purge/...).
    let calls = std::fs::read_to_string(dir.path().join("calls.jsonl")).unwrap();
    for l in calls.lines() {
        let v: Vec<String> = serde_json::from_str(l).unwrap();
        assert!(["list", "switch"].contains(&v[0].as_str()), "{v:?}");
    }
}

#[test]
fn switching_to_an_expired_account_signs_in_first_and_then_asks() {
    let dir = tempfile::tempdir().unwrap();
    let mut state: serde_json::Value = serde_json::from_str(include_str!("../../../../../fixtures/cswap/list.json")).unwrap();
    for a in state["accounts"].as_array_mut().unwrap() {
        a["loginExpiresAt"] = "2099-01-01T00:00:00Z".into();
    }
    state["accounts"][2]["usageStatus"] = "relogin_required".into();
    std::fs::write(dir.path().join("state.json"), state.to_string()).unwrap();
    let mut a = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
    wait(&mut a, |a| a.list.is_some());
    a.request_switch(2);
    assert!(a.confirm == Some(Confirm::Switch(2)), "a valid login goes straight to the confirmation");
    a.confirm = None;
    a.request_switch(3);
    assert!(a.logging_in && a.confirm.is_none(), "an expired login signs in first");
    wait(&mut a, |a| !a.logging_in && !a.loading && !a.login_expired(3));
    assert!(a.confirm == Some(Confirm::Switch(3)));
}

#[test]
fn an_expired_login_is_shown_and_signing_in_again_clears_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut state: serde_json::Value = serde_json::from_str(include_str!("../../../../../fixtures/cswap/list.json")).unwrap();
    for a in state["accounts"].as_array_mut().unwrap() {
        a["loginExpiresAt"] = "2099-01-01T00:00:00Z".into();
    }
    state["accounts"][2]["usageStatus"] = "relogin_required".into();
    std::fs::write(dir.path().join("state.json"), state.to_string()).unwrap();
    let mut a = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
    wait(&mut a, |a| a.list.is_some());
    assert!(a.login_expired(3) && !a.login_expired(1) && !a.login_expired(2));
    a.start_login(Some(3));
    wait(&mut a, |a| !a.logging_in && !a.loading && !a.login_expired(3));
    assert!(a.last_switch.as_deref().is_some_and(|s| s.contains("#3")));
    let calls = std::fs::read_to_string(dir.path().join("calls.jsonl")).unwrap();
    assert!(calls.lines().any(|l| l == r#"["login","3"]"#), "{calls}");

    // A turn refused by the API marks the session's account even while cswap still says ok, and a re-list keeps it.
    a.set_running(7, Some(Run { account: 2, isolated: true }));
    assert_eq!(a.turn_login(7, true), Some(2), "told once");
    wait(&mut a, |a| !a.loading);
    assert!(a.login_expired(2));
    assert_eq!(a.turn_login(7, true), None);
    wait(&mut a, |a| !a.loading);
    assert_eq!(a.turn_login(7, false), None);
    assert!(!a.login_expired(2), "a turn that works clears it");
}

#[test]
fn a_failed_switch_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = mock_cswap(dir.path());
    c.env.push(("MOCK_CSWAP_FAIL".into(), "switch".into()));
    let mut a = AccountsState::with_cswap(Some(c), waker());
    wait(&mut a, |a| a.list.is_some());
    a.start_switch(2);
    wait(&mut a, |a| a.switching.is_none());
    assert!(a.error.is_some());
    assert_eq!(a.list.as_ref().unwrap().active, Some(1));
}

#[test]
fn removes_a_stored_account_but_never_the_active_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
    wait(&mut a, |a| a.list.is_some());
    a.start_remove(1);
    assert_eq!(a.removing, None, "the active account is not removable from ccx");
    a.confirm = Some(Confirm::Remove(3));
    a.start_remove(3);
    assert!(a.removing == Some(3) && a.confirm.is_none());
    wait(&mut a, |a| a.removing.is_none() && !a.loading && a.list.as_ref().is_some_and(|l| l.get(3).is_none()));
    assert_eq!(a.account_count(), 2);
    assert!(a.error.is_none());
    assert!(a.last_switch.as_deref().is_some_and(|s| s.contains("Removed account #3")));
    let calls = std::fs::read_to_string(dir.path().join("calls.jsonl")).unwrap();
    let removes: Vec<&str> = calls.lines().filter(|l| l.contains("remove")).collect();
    assert_eq!(removes, [r#"["remove","3"]"#]);
}

#[test]
fn remove_text_says_what_goes_and_what_stays() {
    let t = remove_text(2, Some("a@example.com"));
    assert!(t.contains("cswap remove 2") && t.contains("#2 (a@example.com)") && t.contains("not affected"));
    assert!(remove_text(4, None).contains("account #4"));
}

#[test]
fn no_cswap_means_no_features() {
    let a = AccountsState::with_cswap(None, waker());
    assert!(a.list.is_none() && !a.loading);
}

#[test]
fn auto_watch_only_never_switches() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = mock_cswap(dir.path());
    c.env.push(("MOCK_CSWAP_AUTO_SWITCH_TO".into(), "3".into()));
    let mut a = AccountsState::with_cswap(Some(c), waker());
    wait(&mut a, |a| a.list.is_some());
    a.start_auto(true, &AutoOptions::default());
    wait(&mut a, |a| a.auto_last.as_deref().is_some_and(|s| s.starts_with("No switch")));
    a.stop_auto();
    assert!(a.auto.is_none());
    assert_eq!(a.list.as_ref().unwrap().active, Some(1));
}

#[test]
fn steppers_stay_in_range_and_describe() {
    let mut o = AutoOptions::default();
    for _ in 0..60 {
        step_interval(&mut o, false);
        step_threshold(&mut o, true);
        step_cooldown(&mut o, true);
    }
    assert_eq!((o.interval, o.threshold, o.cooldown), (Some(15), Some(99.0), Some(3600)));
    step_weekly(&mut o, false);
    assert_eq!(o.weekly_threshold, Some(94.0)); // starts from the 5h threshold (99) when unset
    o.strategy = Some(Strategy::Best);
    assert_eq!(describe(&AutoOptions::default()), "cswap defaults");
    assert!(describe(&o).contains("every 15 s") && describe(&o).contains("best"));
}

#[gpui::test]
fn sessions_restart_when_quiet_after_a_switch(cx: &mut gpui::TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "stream:200".into()), ("MOCK_CLAUDE_DELAY_MS".into(), "5".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    let dir = tempfile::tempdir().unwrap();
    view.update(cx, |v, cx| {
        v.accounts = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
        wait(&mut v.accounts, |a| a.list.is_some());
        v.submit("go".into(), cx)
    });
    // Mid-turn: the account changes, but the working session is left alone.
    view.update(cx, |v, _| {
        assert!(v.busy());
        assert_eq!(v.accounts.running(v.uid), Some(Run { account: 1, isolated: false }), "recorded at spawn");
        v.accounts.set_running(v.uid, Some(Run { account: 3, isolated: false })); // as if #1 became active after it started
        v.pump_accounts();
        v.restart_if_due();
        assert!(v.session.is_some(), "a working session must finish its turn first");
        assert!(v.accounts.restart_due(v.uid));
    });
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < end, "never restarted");
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
        let done = view.update(cx, |v, cx| {
            v.pump(cx);
            v.session.is_none()
        });
        if done {
            break;
        }
    }
    view.read_with(cx, |v, _| {
        assert_eq!(v.accounts.running(v.uid), None);
        assert!(v.transcript.init.is_some(), "history and session id stay, so the next message resumes");
        assert!(v.transcript.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(s)) if s.contains("moves to account #1") && s.contains("cold"))));
    });
}

#[test]
fn switch_text_names_the_real_cost() {
    let s = switch_text(2, 3, 241_600, 1);
    assert!(s.contains("3 running sessions re-read their context (~242k tokens) uncached"), "{s}");
    assert!(s.contains("1 is still working"), "{s}");
    let quiet = switch_text(2, 1, 400, 0);
    assert!(quiet.contains("1 running session re-reads its context uncached") && !quiet.contains('~') && !quiet.contains("still working"), "{quiet}");
    assert!(!switch_text(2, 0, 0, 0).contains("running session"));
}

/// "Switch now" does not wait for a working session pinned to the target: it stops it and switches.
#[gpui::test]
fn switch_now_stops_a_working_pinned_session_and_switches_at_once(cx: &mut gpui::TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.json");
    let env = vec![("MOCK_CLAUDE_SCENARIO".into(), "stream:200".into()), ("MOCK_CLAUDE_DELAY_MS".into(), "50".into()), ("MOCK_CSWAP_STATE".into(), state.into_os_string())];
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env, model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, cx| {
        v.accounts = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
        wait(&mut v.accounts, |a| a.list.is_some());
        v.stop_session(); // a prewarmed process would run unpinned
        v.set_session_pin(Some(2));
        v.submit("go".into(), cx);
        assert!(v.busy());
        assert_eq!(v.accounts.running(v.uid), Some(Run { account: 2, isolated: true }));
        v.switch_now(2);
        assert!(v.session.is_none(), "the pinned process stops at once");
        assert_eq!(v.accounts.switching, Some(2));
        assert_eq!(v.accounts.queued_switch, None);
        assert_eq!(v.accounts.wanted(v.uid), Some(Run { account: 2, isolated: false }), "no second copy while the switch runs");
    });
}

/// "Switch after turns" holds `cswap switch` while a session is mid-turn and runs it once the turn ends.
#[gpui::test]
fn a_queued_switch_waits_for_the_running_turn(cx: &mut gpui::TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "stream:200".into()), ("MOCK_CLAUDE_DELAY_MS".into(), "5".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    let dir = tempfile::tempdir().unwrap();
    view.update(cx, |v, cx| {
        v.accounts = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
        wait(&mut v.accounts, |a| a.list.is_some());
        v.submit("go".into(), cx);
        assert!(v.busy() && v.unfinished_count() == 1);
        v.accounts.queue_switch(2);
        v.pump_accounts();
        assert_eq!(v.accounts.switching, None, "a session is mid-turn: the switch waits");
        assert_eq!(v.accounts.queued_switch, Some(2));
    });
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < end, "the queued switch never ran");
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
        let done = view.update(cx, |v, cx| {
            v.pump(cx);
            v.accounts.list.as_ref().is_some_and(|l| l.active == Some(2))
        });
        if done {
            break;
        }
    }
    view.read_with(cx, |v, _| {
        assert_eq!(v.accounts.queued_switch, None);
        assert!(!v.busy(), "the switch ran only after the turn ended");
    });
}

#[test]
fn forecast_line_is_hidden_without_samples_and_shows_a_range_with_them() {
    let mut a = AccountsState::with_cswap(None, waker());
    let acc = ccx_accounts::parse_list(
        r#"{"schemaVersion":1,"accounts":[{"number":1,"active":true,"usageStatus":"ok","usageAgeSeconds":1,"usage":{"fiveHour":{"pct":40.0,"resetsAt":"2099-01-01T00:00:00Z"}}}]}"#,
    )
    .unwrap()
    .accounts
    .remove(0);
    assert_eq!(a.forecast_line(&acc), None);
    let now = epoch(SystemTime::now());
    for i in 0..10u64 {
        a.series.push(1, ccx_accounts::Window::FiveHour, ccx_accounts::Sample { t: now - 3000 + i * 300, pct: 20.0 + i as f64 * 2.0 });
    }
    let line = a.forecast_line(&acc).unwrap();
    assert!(line.starts_with("5-hour: runs out in about "), "{line}");
}

fn two_accounts(active_five: f64, other_five: f64) -> AccountList {
    let acct = |n: u32, five: f64, active: bool| {
        serde_json::json!({"number": n, "email": format!("a{n}@example.com"), "active": active, "usageStatus": "ok", "usageAgeSeconds": 20.0, "plan": {"label": "Pro"},
        "usage": {"fiveHour": {"pct": five, "resetsAt": "2099-01-01T00:00:00Z"}, "sevenDay": {"pct": 10.0, "resetsAt": "2099-01-05T00:00:00Z"}}})
    };
    ccx_accounts::parse_list(&serde_json::json!({"schemaVersion": 1, "activeAccountNumber": 1, "accounts": [acct(1, active_five, true), acct(2, other_five, false)]}).to_string()).unwrap()
}

fn mock_view(cx: &mut gpui::TestAppContext) -> (Entity<ChatView>, &mut gpui::VisualTestContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    cx.add_window_view(|window, cx| ChatView::new(window, cx, opts))
}

#[gpui::test]
fn banner_advice_is_quiet_unless_heavy_and_near_a_limit_and_never_switches(cx: &mut gpui::TestAppContext) {
    let (view, cx) = mock_view(cx);
    view.update(cx, |v, _| {
        v.turns = 1; // a session already under way: routing rules for session start do not apply
        v.accounts.list = Some(two_accounts(75.0, 20.0));
        assert!(v.route_advice(10).is_none(), "a light prompt is never warned about");
        let (msg, target, _, _) = v.route_advice(5000).expect("heavy prompt at 75% with a roomier account");
        assert_eq!(target, Some(2));
        assert!(msg.contains("75%") && msg.contains("#2"), "{msg}");
        // Plenty of room: nothing to say even for a heavy prompt.
        v.accounts.list = Some(two_accounts(30.0, 20.0));
        assert!(v.route_advice(5000).is_none());
        // A single account has nowhere to go: no banner at all.
        let mut one = two_accounts(90.0, 20.0);
        one.accounts.truncate(1);
        v.accounts.list = Some(one);
        assert!(v.route_advice(5000).is_none());
        assert!(v.accounts.switching.is_none() && v.accounts.confirm.is_none(), "advice never starts or arms a switch");
    });
}

#[gpui::test]
fn routing_rules_and_folder_preference_only_ask(cx: &mut gpui::TestAppContext) {
    let (view, cx) = mock_view(cx);
    view.update(cx, |v, _| {
        v.accounts.list = Some(two_accounts(20.0, 20.0));
        assert!(v.route_advice(10).is_none());
        // Folder preference (X8.3) at session start.
        let env = ccx_history::Environment::from_path(&v.cwd);
        v.state.set_preferred_account(&env, Some(2));
        let (msg, target, _, _) = v.route_advice(10).expect("asks once at session start");
        assert_eq!(target, Some(2));
        assert!(msg.contains("preferred account") && msg.contains("Switching restarts"), "{msg}");
        // Mid-session it stays quiet unless the prompt is heavy.
        v.turns = 2;
        assert!(v.route_advice(10).is_none());
        // An explicit rule beats the preference.
        v.turns = 0;
        v.settings.route_rules = vec![ccx_accounts::Rule { pick: Some(ccx_accounts::Pick::Account(1)), ..Default::default() }];
        assert!(v.route_advice(10).is_none(), "rule names the active account");
        assert!(v.accounts.switching.is_none() && v.accounts.confirm.is_none());
    });
}

#[gpui::test]
fn live_sessions_are_tagged_with_their_account_and_forks_are_recorded(cx: &mut gpui::TestAppContext) {
    let (view, cx) = mock_view(cx);
    view.update(cx, |v, cx| {
        v.accounts.list = Some(two_accounts(20.0, 20.0));
        v.submit("hello".into(), cx);
    });
    let end = Instant::now() + Duration::from_secs(20);
    let id = loop {
        assert!(Instant::now() < end, "no session id");
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
        let id = view.update(cx, |v, cx| {
            v.pump(cx);
            v.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty())
        });
        if let Some(id) = id {
            break id;
        }
    };
    view.update(cx, |v, _| {
        v.pending_fork = Some(("parent-session".into(), "uuid-7".into()));
        v.pump_session();
        assert_eq!(v.state.session_account(&id), Some(1), "tagged by account number");
        let f = &v.state.forks[&id];
        assert_eq!((f.parent.as_str(), f.at.as_str()), ("parent-session", "uuid-7"));
        assert!(v.pending_fork.is_none());
        // After a switch the tag list grows; the email never enters the state.
        v.accounts.list.as_mut().unwrap().active = Some(2);
        for a in &mut v.accounts.list.as_mut().unwrap().accounts {
            a.active = a.number == 2;
        }
        // Tags follow the process: one started on #2 (here: as if restarted) adds #2.
        v.accounts.set_running(v.uid, Some(Run { account: 2, isolated: false }));
        v.pump_session();
        assert_eq!(v.state.session_accounts(&id), [1, 2]);
        // A ChatGPT session runs on none of cswap's accounts.
        v.state.accounts.clear();
        v.agent = ccx_session::Agent::Codex;
        v.pump_session();
        assert!(v.state.session_accounts(&id).is_empty());
        assert!(!serde_json::to_string(&v.state).unwrap().contains('@'));
    });
}

#[gpui::test]
fn queue_until_reset_holds_the_message_then_sends_it_once(cx: &mut gpui::TestAppContext) {
    let (view, cx) = mock_view(cx);
    view.update(cx, |v, cx| {
        let soon = epoch(SystemTime::now()) + 3600;
        v.queue_until_reset("later".into(), soon, cx);
        assert_eq!(v.outbox.items.len(), 1);
        assert!(v.outbox.paused.is_some() && v.outbox.hold_until == Some(soon + 30));
        v.hold_tick_for_test(cx);
        assert_eq!(v.outbox.items.len(), 1, "nothing is sent before the reset");
        assert!(!v.turn_active && v.turns == 0, "no turn started (an idle warm process may exist)");
        v.queue_until_reset("   ".into(), soon, cx);
        assert_eq!(v.outbox.items.len(), 1, "a blank draft is not queued");
        // The time arrives: it is released and sent, once.
        v.outbox.hold_until = Some(1);
        v.hold_tick_for_test(cx);
        assert!(v.outbox.items.is_empty() && v.outbox.hold_until.is_none() && v.turn_active);
    });
}

#[gpui::test]
fn heavy_thresholds_and_the_cheaper_model_step(cx: &mut gpui::TestAppContext) {
    let (view, cx) = mock_view(cx);
    view.update(cx, |v, _| {
        assert!(!v.is_heavy(route_ui::HEAVY_CHARS - 1) && v.is_heavy(route_ui::HEAVY_CHARS), "a long prompt is heavy exactly at the limit");
        v.heavy_prompt = true;
        assert!(v.is_heavy(1) && !v.is_heavy(0), "a heavy library prompt in the box is a heavy send, an emptied box is not");
        v.heavy_prompt = false;
        for (model, want) in [("claude-opus-5-6", Some("claude-sonnet-5-6")), ("claude-opus-5-5", Some("claude-sonnet-5-6")), ("claude-fable-5-2", Some("claude-sonnet-5-6")), ("claude-sonnet-5-6", Some("claude-haiku-5-5")), ("claude-sonnet-5-5", Some("claude-haiku-5-5")), ("claude-haiku-5-5", None)] {
            v.model = Some(model);
            assert_eq!(v.smaller_model().map(|m| m.1), want, "{model}");
        }
    });
    assert!(route_ui::series_path().is_none(), "tests never touch the real usage series");
}

#[test]
fn a_pin_runs_isolated_unless_it_names_the_active_account() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
    wait(&mut a, |a| a.list.is_some());
    assert_eq!(a.wanted(1), Some(Run { account: 1, isolated: false }), "unpinned follows the active account");
    a.set_pin(1, Some(2));
    assert_eq!(a.wanted(1), Some(Run { account: 2, isolated: true }));
    a.set_pin(1, Some(1));
    assert_eq!(a.wanted(1), Some(Run { account: 1, isolated: false }), "a pin to the active account runs plain claude");
    // Changing a pin makes a restart due; a pinned process ignores a switch between other accounts.
    a.set_running(1, Some(Run { account: 1, isolated: false }));
    a.set_pin(1, Some(3));
    assert!(a.restart_due(1));
    a.set_running(1, Some(Run { account: 3, isolated: true }));
    assert!(!a.restart_due(1));
    assert_eq!(a.isolated_on(3), [1]);
    a.start_switch(2);
    wait(&mut a, |a| a.list.as_ref().is_some_and(|l| l.active == Some(2)));
    assert!(!a.restart_due(1), "a switch elsewhere leaves a pinned session alone");
    a.set_pin(1, None);
    assert_eq!(a.wanted(1), Some(Run { account: 2, isolated: false }));
    assert!(a.restart_due(1));
}

/// X8 end to end against the mocks: a pinned session runs its turn through `cswap run`, and a switch to its account
/// stops it first (two copies of one login), then runs.
#[gpui::test]
fn a_pinned_session_runs_through_cswap_and_stops_before_a_switch_to_its_account(cx: &mut gpui::TestAppContext) {
    let exe = crate::test_mock::exe("mock-claude");
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.json");
    let env = vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into()), ("MOCK_CSWAP_STATE".into(), state.clone().into_os_string())];
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env, model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, cx| {
        v.accounts = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
        wait(&mut v.accounts, |a| a.list.is_some());
        v.settings.prewarm = true;
        v.outbox.prewarm_seen = false;
        v.prewarm();
        assert!(v.session.is_some(), "warm on the default login");
        v.set_session_pin(Some(2));
        v.restart_if_due(); // a prewarmed process on the default login moves before the first message
        assert!(v.session.is_none());
        assert!(v.transcript.items.is_empty() && v.worktree_choosable(), "pinning a new chat leaves it new: the Worktree chip stays");
        v.submit("go".into(), cx);
        let s = v.session.as_ref().expect("spawned");
        assert_eq!(s.config.pin.as_ref().map(|p| p.account), Some(2), "spawned through cswap run");
        assert_eq!(v.accounts.running(v.uid), Some(Run { account: 2, isolated: true }));
    });
    let pump_until = |cx: &mut gpui::VisualTestContext, what: &str, f: &dyn Fn(&ChatView) -> bool| {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < end, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(20));
            cx.run_until_parked();
            if view.update(cx, |v, cx| {
                v.pump(cx);
                f(v)
            }) {
                break;
            }
        }
    };
    pump_until(cx, "the pinned turn", &|v| v.transcript.last_result.is_some() && !v.busy());
    view.update(cx, |v, _| {
        assert!(v.session.as_ref().is_some_and(|s| s.is_alive()), "the wrapper keeps the process alive between turns");
        v.accounts.queue_switch(2);
        v.pump_accounts();
        assert_eq!(v.accounts.switching, None, "a pinned copy of #2 still runs: the switch waits");
    });
    pump_until(cx, "the switch to #2", &|v| v.accounts.list.as_ref().is_some_and(|l| l.active == Some(2)));
    view.read_with(cx, |v, _| {
        assert!(v.session.is_none(), "the pinned process stopped before #2 became the default login");
        assert_eq!(v.accounts.wanted(v.uid), Some(Run { account: 2, isolated: false }), "now it runs as plain claude");
        assert_eq!(v.accounts.evicting, None);
    });
}

/// A saved session whose process only waits for its first message moves without a word: it has done nothing yet.
#[gpui::test]
fn a_saved_session_started_ahead_of_its_message_moves_without_a_notice(cx: &mut gpui::TestAppContext) {
    let (view, cx) = mock_view(cx);
    let (dir, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = project.path().join("old.jsonl");
    std::fs::write(&file, "{\"type\":\"user\",\"uuid\":\"u1\",\"sessionId\":\"old\",\"message\":{\"role\":\"user\",\"content\":\"hello\"}}\n").unwrap();
    let info = ccx_history::SessionInfo { id: "old".into(), path: file, env: ccx_history::Environment::from_path(project.path()), title: "t".into(), renamed: false, last_prompt: None, modified: SystemTime::now() - Duration::from_secs(86_400), bytes: 0 };
    view.update(cx, |v, cx| {
        v.accounts = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
        wait(&mut v.accounts, |a| a.list.is_some());
        (v.settings.prewarm, v.max_live) = (true, 8);
        v.open_saved(info.clone(), cx);
        v.saved = vec![info];
        v.expect_message(cx);
        v.prewarm();
        assert!(v.session.as_ref().is_some_and(|s| s.is_waiting_for_first_use() && s.config.pin.is_none()), "ahead, on the default login");
        let notices = |v: &ChatView| v.transcript.items.iter().filter(|i| matches!(i, Item::Notice(_))).count();
        let before = notices(v);
        v.set_session_pin(Some(2));
        v.restart_if_due();
        assert!(v.session.is_none() && v.resume.as_deref() == Some("old"));
        assert_eq!(notices(v), before, "no cold cache to warn about");
        v.prewarm();
        let s = v.session.as_ref().expect("ahead again");
        assert!(s.is_waiting_for_first_use() && s.config.resume.as_deref() == Some("old"));
        assert_eq!(s.config.pin.as_ref().map(|p| p.account), Some(2), "on the account it was given");
    });
}

/// A follow-up runs on the account named for it, or on the pin of the session it follows; an account that does not
/// exist starts nothing.
#[gpui::test]
fn a_follow_up_runs_on_the_named_account_and_never_on_another(cx: &mut gpui::TestAppContext) {
    let (view, cx) = mock_view(cx);
    let dir = tempfile::tempdir().unwrap();
    view.update(cx, |v, cx| {
        v.accounts = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
        wait(&mut v.accounts, |a| a.list.is_some());
        let active = v.accounts.active_number().unwrap();
        let other = v.accounts.list.as_ref().unwrap().accounts.iter().find(|a| a.number != active).unwrap().number;
        let end_turn = |v: &mut ChatView, account: String, cx: &mut Context<ChatView>| {
            v.transcript.push_user("add the parser, then hand off the docs to that account");
            v.offer.observe_reply(Some(&format!("Done.\n\n````ccx-next account={account}\nwrite the docs\n````")));
            v.offer_turn_ended(Some(true), cx);
            v.start_follow_ups(cx);
        };

        let old = v.uid;
        v.turns = 1;
        end_turn(v, "99".into(), cx);
        assert_eq!(v.uid, old);
        assert!(v.parked.is_empty(), "nothing started on another account");
        assert!(matches!(&v.offer.stage, crate::handoff::Stage::Suggested(f) if f.account.as_deref() == Some("99")), "the card stays");

        end_turn(v, other.to_string(), cx);
        assert_ne!(v.uid, old);
        assert_eq!(v.accounts.pin(v.uid), Some(other));
        assert_eq!(v.session.as_ref().and_then(|s| s.config.pin.as_ref()).map(|p| p.account), Some(other), "spawned through cswap run");
        assert_eq!(v.accounts.pin(old), None, "the old session is left alone");

        // With no account named, the follow-up of a pinned session keeps the pin.
        let pinned = v.uid;
        v.parked.retain(|p| p.uid != old);
        v.offer.start = Some(crate::handoff::FollowUp { task: "more".into(), account: None });
        v.start_follow_ups(cx);
        assert_ne!(v.uid, pinned);
        assert_eq!(v.accounts.pin(v.uid), Some(other));
    });
}

#[gpui::test]
fn a_pinned_session_is_advised_about_its_own_account(cx: &mut gpui::TestAppContext) {
    let (view, cx) = mock_view(cx);
    view.update(cx, |v, _| {
        v.accounts.list = Some(two_accounts(20.0, 80.0)); // #1 active with room, #2 at 80%
        v.accounts.fetched_at = Some(SystemTime::now());
        v.accounts.set_pin(v.uid, Some(2));
        let env = ccx_history::Environment::from_path(&v.cwd);
        v.state.set_preferred_account(&env, Some(2));
        assert!(v.route_advice(10).is_none(), "already pinned to the folder's preferred account");
        v.turns = 1;
        let (msg, target, _, _) = v.route_advice(5000).expect("heavy prompt on the pinned account at 80%");
        assert!(msg.contains("80%"), "{msg}");
        assert_eq!(target, Some(1), "the roomier account is the active one");
        assert_eq!(v.accounts.limit(v.uid, FIVE_HOUR).map(|l| l.pct), Some(80.0), "usage shown is the pinned account's");
        assert!(v.accounts.switching.is_none() && v.accounts.confirm.is_none());
    });
}

#[test]
fn the_switch_box_names_the_sessions_pinned_to_the_target() {
    let one = pinned_stop_text(2, &["Fix the parser".to_owned()]);
    assert!(one.contains("Stops \u{201c}Fix the parser\u{201d} (pinned to #2)"), "{one}");
    let two = pinned_stop_text(3, &["a".to_owned(), "b".to_owned()]);
    assert!(two.contains("\u{201c}a\u{201d}, \u{201c}b\u{201d}"), "{two}");
}

/// "Switch when idle" also waits for background tasks, and for the turn a finished one is about to start.
#[gpui::test]
fn a_queued_switch_waits_for_background_tasks(cx: &mut gpui::TestAppContext) {
    let (view, cx) = mock_view(cx);
    let dir = tempfile::tempdir().unwrap();
    view.update(cx, |v, cx| {
        v.accounts = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
        wait(&mut v.accounts, |a| a.list.is_some());
        v.submit("go".into(), cx);
    });
    let end = Instant::now() + Duration::from_secs(20);
    while view.update(cx, |v, cx| {
        v.pump(cx);
        v.busy() || v.turn_active
    }) {
        assert!(Instant::now() < end, "the turn never ended");
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
    }
    view.update(cx, |v, _| {
        v.transcript.background.push(ccx_proto::BackgroundTask { task_id: "b1".into(), task_type: "local_agent".into(), description: "review".into() });
        assert_eq!(v.unfinished_count(), 1);
        v.accounts.queue_switch(2);
        v.pump_accounts();
        assert_eq!(v.accounts.switching, None, "a background task is running: the switch waits");
        v.transcript.background.clear();
        v.transcript.background_ended = Some(Instant::now());
        v.pump_accounts();
        assert_eq!(v.accounts.switching, None, "its notification turn may still start");
        assert!(v.waiting_to_act(), "something has to tick until the settle time is over");
        v.transcript.background_ended = None;
        v.pump_accounts();
        assert_eq!(v.accounts.switching, Some(2));
    });
}
