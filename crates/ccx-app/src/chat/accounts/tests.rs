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
    // A window whose reset time has passed no longer counts.
    assert!(!l(50., 0, true).has_reset(SystemTime::UNIX_EPOCH + Duration::from_secs(4_999)));
    assert!(l(50., 0, true).has_reset(SystemTime::UNIX_EPOCH + Duration::from_secs(5_000)));
}

#[test]
fn live_rate_limits_beat_a_stale_cswap_figure() {
    let w = Arc::new(Waker { tx: async_channel::unbounded().0, pending: AtomicBool::new(false) });
    let mut a = AccountsState::with_cswap(None, w);
    assert_eq!(a.limit(FIVE_HOUR), None);
    let ev = ccx_proto::parse_line(r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","utilization":0.95,"resetsAt":20,"unifiedWindows":{"five_hour":{"utilization":0.12,"resetsAt":10},"seven_day":{"utilization":0.95,"resetsAt":20}}}}"#).unwrap().unwrap();
    let ccx_proto::Event::RateLimit(r) = ev.event else { panic!() };
    a.observe(&r);
    let five = a.limit(FIVE_HOUR).unwrap();
    assert!((five.pct - 12.0).abs() < 1e-9 && five.live && five.resets_at == Some(10));
    assert!((a.limit(SEVEN_DAY).unwrap().pct - 95.0).abs() < 1e-9);
}

use core::prelude::v1::test; // `gpui::*` also exports a `test` macro; the harness attribute must be the std one
use std::time::Duration;

fn mock_cswap(dir: &std::path::Path) -> Cswap {
    let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("mock-cswap.exe");
    assert!(exe.exists(), "build mock-cswap first: cargo build -p mock-cswap ({exe:?})");
    let mut c = Cswap::new(exe);
    c.env.push(("MOCK_CSWAP_STATE".into(), dir.join("state.json").into()));
    c.env.push(("MOCK_CSWAP_LOG".into(), dir.join("calls.jsonl").into()));
    c
}

fn waker() -> Arc<Waker> {
    let (tx, _rx) = async_channel::unbounded();
    Arc::new(Waker { tx, pending: AtomicBool::new(false) })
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
    assert!(!a.active_changed);
    a.start_switch(2);
    assert_eq!(a.switching, Some(2));
    wait(&mut a, |a| a.list.as_ref().is_some_and(|l| l.active == Some(2)));
    assert!(a.active_changed, "a changed active account must trigger session restarts");
    assert!(a.last_switch.as_deref().is_some_and(|s| s.contains("#2")));
    // The chip names the account each session runs on: the old one until it restarts, else the active one.
    a.needs_restart.insert(7);
    assert_eq!(a.previous, Some(1));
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
fn a_failed_switch_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = mock_cswap(dir.path());
    c.env.push(("MOCK_CSWAP_FAIL".into(), "switch".into()));
    let mut a = AccountsState::with_cswap(Some(c), waker());
    wait(&mut a, |a| a.list.is_some());
    a.start_switch(2);
    wait(&mut a, |a| a.switching.is_none());
    assert!(a.error.is_some() && !a.active_changed);
    assert_eq!(a.list.as_ref().unwrap().active, Some(1));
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
    cycle_strategy(&mut o);
    assert_eq!(o.strategy, Some(Strategy::Best));
    assert_eq!(describe(&AutoOptions::default()), "cswap defaults");
    assert!(describe(&o).contains("every 15 s") && describe(&o).contains("best"));
}

#[gpui::test]
fn sessions_restart_when_quiet_after_a_switch(cx: &mut gpui::TestAppContext) {
    let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("mock-claude.exe");
    cx.executor().allow_parking();
    let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "stream:200".into()), ("MOCK_CLAUDE_DELAY_MS".into(), "5".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, cx| v.submit("go".into(), cx));
    // Mid-turn: the account changes, but the working session is left alone.
    view.update(cx, |v, _| {
        assert!(v.busy());
        v.accounts.active_changed = true;
        v.pump_accounts();
        v.restart_if_due();
        assert!(v.session.is_some(), "a working session must finish its turn first");
        assert!(v.accounts.needs_restart.contains(&v.uid));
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
        assert!(v.accounts.needs_restart.is_empty());
        assert!(v.transcript.init.is_some(), "history and session id stay, so the next message resumes");
        assert!(v.transcript.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(s)) if s.contains("account changed"))));
    });
}
