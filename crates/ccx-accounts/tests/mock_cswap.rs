//! End-to-end against `tools/mock-cswap` (built by `cargo build -p mock-cswap`, or by `cargo test --workspace`).
//! Nothing here can touch a real account: the program is always the mock, and its argv log proves what ran.

use ccx_accounts::{AutoKind, AutoMsg, AutoOptions, AutoRun, Cswap, Target};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn mock_exe() -> PathBuf {
    // Newer cargo can put test binaries under `build/<pkg>/<hash>/out`, so search every ancestor.
    let name = format!("mock-cswap{}", std::env::consts::EXE_SUFFIX);
    let start = std::env::current_exe().unwrap();
    let found = start.ancestors().skip(1).map(|d| d.join(&name)).find(|c| c.exists());
    found.unwrap_or_else(|| panic!("build the mock first: cargo build -p mock-cswap (looked above {})", start.display()))
}

struct Rig {
    cswap: Cswap,
    log: PathBuf,
    _dir: tempfile::TempDir,
}

fn rig(extra: &[(&str, &str)]) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("calls.jsonl");
    let mut c = Cswap::new(mock_exe());
    c.env.push(("MOCK_CSWAP_STATE".into(), dir.path().join("state.json").into()));
    c.env.push(("MOCK_CSWAP_LOG".into(), log.clone().into()));
    for (k, v) in extra {
        c.env.push(((*k).into(), (*v).into()));
    }
    Rig { cswap: c, log, _dir: dir }
}

fn calls(r: &Rig) -> Vec<Vec<String>> {
    std::fs::read_to_string(&r.log).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[test]
fn list_status_and_switch_round_trip() {
    let r = rig(&[]);
    let l = r.cswap.list().unwrap();
    assert_eq!((l.accounts.len(), l.active), (3, Some(1)));
    r.cswap.switch(Target::Number(2)).unwrap();
    let l = r.cswap.list().unwrap();
    assert_eq!(l.active, Some(2));
    assert!(l.get(2).unwrap().active && !l.get(1).unwrap().active);
    assert_eq!(r.cswap.status().unwrap().unwrap().number, 2);
    assert!(r.cswap.switch(Target::Number(9)).is_err(), "unknown account is an error");
    // Only the commands we mean to run were run.
    let cmds: Vec<String> = calls(&r).into_iter().map(|c| c[0].clone()).collect();
    assert!(cmds.iter().all(|c| ["list", "status", "switch"].contains(&c.as_str())), "{cmds:?}");
}

#[test]
fn remove_answers_the_prompt_and_checks_the_list() {
    let r = rig(&[]);
    r.cswap.remove(Target::Number(3)).unwrap();
    let l = r.cswap.list().unwrap();
    assert_eq!(l.accounts.len(), 2);
    assert!(l.get(3).is_none() && l.active == Some(1));
    assert!(r.cswap.remove(Target::Number(9)).is_err(), "unknown account is an error");
    let removes: Vec<Vec<String>> = calls(&r).into_iter().filter(|c| c[0] == "remove").collect();
    assert_eq!(removes, vec![vec!["remove".to_string(), "3".into()], vec!["remove".to_string(), "9".into()]]);
}

#[test]
fn a_cancelled_remove_is_an_error() {
    // Without the `y` cswap prints "Cancelled" and still exits 0; the re-list must catch it.
    let r = rig(&[]);
    let o = r.cswap.run(&["remove", "2"]).unwrap();
    assert_eq!(o.code, Some(0));
    assert!(o.stdout.contains("Cancelled"));
    assert!(r.cswap.list().unwrap().get(2).is_some());
}

#[test]
fn failures_surface_as_errors() {
    let r = rig(&[("MOCK_CSWAP_FAIL", "list,switch")]);
    assert!(r.cswap.list().unwrap_err().contains("exited"));
    assert!(r.cswap.switch(Target::Number(2)).is_err());
}

fn collect(run: &AutoRun, want: impl Fn(&[AutoMsg]) -> bool) -> Vec<AutoMsg> {
    let start = Instant::now();
    let mut all = Vec::new();
    while start.elapsed() < Duration::from_secs(10) {
        all.extend(run.drain());
        if want(&all) {
            return all;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out; got {all:?}");
}

#[test]
fn auto_run_streams_events_and_stops() {
    let r = rig(&[]);
    let run = AutoRun::start(&r.cswap, &AutoOptions { dry_run: true, ..Default::default() }, || {}).unwrap();
    let msgs = collect(&run, |m| m.iter().filter(|x| matches!(x, AutoMsg::Event(_))).count() >= 2);
    let kinds: Vec<_> = msgs.iter().filter_map(|m| if let AutoMsg::Event(e) = m { Some(e.kind.clone()) } else { None }).collect();
    assert_eq!(kinds, [AutoKind::Poll, AutoKind::NoSwitch]);
    run.stop();
    collect(&run, |m| m.iter().any(|x| matches!(x, AutoMsg::Exited(_))));
    let c = calls(&r);
    assert_eq!(c.len(), 1);
    assert_eq!(c[0], ["auto", "--json", "--dry-run"]);
}

#[test]
fn auto_switch_changes_only_the_mock_state() {
    let r = rig(&[("MOCK_CSWAP_AUTO_SWITCH_TO", "3")]);
    let run = AutoRun::start(&r.cswap, &AutoOptions::default(), || {}).unwrap();
    collect(&run, |m| m.iter().any(|x| matches!(x, AutoMsg::Event(e) if e.name() == "switched")));
    assert_eq!(r.cswap.list().unwrap().active, Some(3));
}

#[test]
fn dry_run_never_switches() {
    let r = rig(&[("MOCK_CSWAP_AUTO_SWITCH_TO", "3")]);
    let run = AutoRun::start(&r.cswap, &AutoOptions { dry_run: true, ..Default::default() }, || {}).unwrap();
    collect(&run, |m| m.iter().filter(|x| matches!(x, AutoMsg::Event(_))).count() >= 2);
    drop(run);
    assert_eq!(r.cswap.list().unwrap().active, Some(1));
}
