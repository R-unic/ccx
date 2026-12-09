use std::time::{Duration, Instant};
use super::*;
use std::sync::atomic::AtomicUsize;

fn spawn(shell: Shell) -> Terminal {
    Terminal::spawn(
        Options_ { shell, cwd: std::env::current_dir().unwrap(), env: vec![], cols: 100, rows: 30 },
        || {},
    )
    .unwrap()
}

fn wait<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let t = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "timed out");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn pal() -> Palette {
    Palette { fg: Rgb(200, 200, 200), bg: Rgb(0, 0, 0), ansi: [Rgb(1, 2, 3); 16] }
}

#[test]
fn fence_languages() {
    assert_eq!(Lang::from_fence("bash"), Some(Lang::Bash));
    assert_eq!(Lang::from_fence("PowerShell title"), Some(Lang::PowerShell));
    assert_eq!(Lang::from_fence("rust"), None);
}

#[test]
fn powershell_run_reports_exit_and_output() {
    let t = spawn(Shell::PowerShell);
    // Wait for the prompt before typing so the helper is defined.
    wait(|| t.tail_text(5).contains("PS ").then_some(()));
    t.run(Lang::PowerShell, "Write-Output 'hello term'\nWrite-Output 'second'").unwrap();
    let r = wait(|| t.poll_run());
    assert_eq!(r.exit, Some(0), "{r:?}");
    assert_eq!(r.output, "hello term\nsecond");
    t.run(Lang::PowerShell, "cmd /c exit 7").unwrap();
    let r = wait(|| t.poll_run());
    assert_eq!(r.exit, Some(7), "{r:?}");
    // A second run while the first is tracked is refused.
    t.run(Lang::PowerShell, "Start-Sleep 30").unwrap();
    assert!(t.run(Lang::PowerShell, "1").is_err());
    let snap = t.snapshot_run().unwrap();
    assert_eq!(snap.exit, None);
    t.forget_run();
}

/// A native command that failed earlier does not fail a block whose last statement succeeded, and a failing last
/// statement (native or cmdlet) still does.
#[test]
fn powershell_exit_follows_the_last_statement() {
    let t = spawn(Shell::PowerShell);
    wait(|| t.tail_text(5).contains("PS ").then_some(()));
    for (code, want) in [
        ("cmd /c exit 5\nWrite-Output 'fine'", 0),
        ("Write-Output 'a'\ncmd /c exit 6", 6),
        ("Get-Item 'C:/definitely/not/here' -ErrorAction SilentlyContinue\nGet-Item 'C:/definitely/not/here'", 1),
    ] {
        t.run(Lang::PowerShell, code).unwrap();
        let r = wait(|| t.poll_run());
        assert_eq!(r.exit, Some(want), "{code:?} -> {r:?}");
    }
}

#[test]
fn shell_state_persists_between_runs() {
    let t = spawn(Shell::PowerShell);
    wait(|| t.tail_text(5).contains("PS ").then_some(()));
    t.run(Lang::PowerShell, "$global:ccxv = 41").unwrap();
    wait(|| t.poll_run());
    t.run(Lang::PowerShell, "$global:ccxv + 1").unwrap();
    assert_eq!(wait(|| t.poll_run()).output, "42");
}

#[test]
fn bash_block_runs_in_powershell() {
    if find_git_bash().is_none() {
        return;
    }
    let t = spawn(Shell::PowerShell);
    wait(|| t.tail_text(5).contains("PS ").then_some(()));
    t.run(Lang::Bash, "echo from bash; exit 3").unwrap();
    let r = wait(|| t.poll_run());
    assert_eq!(r.exit, Some(3), "{r:?}");
    assert_eq!(r.output, "from bash");
}

#[test]
fn git_bash_shell_runs_blocks() {
    if find_git_bash().is_none() {
        return;
    }
    let t = spawn(Shell::GitBash);
    wait(|| (!t.tail_text(5).is_empty()).then_some(()));
    std::thread::sleep(Duration::from_millis(800));
    t.run(Lang::Bash, "echo hi; false").unwrap();
    let r = wait(|| t.poll_run());
    assert_eq!(r.exit, Some(1), "{r:?}");
    assert_eq!(r.output, "hi");
}

#[test]
fn screen_snapshot_has_colour_and_cursor() {
    let t = spawn(Shell::PowerShell);
    wait(|| t.tail_text(5).contains("PS ").then_some(()));
    let s = t.screen(&pal());
    assert_eq!(s.rows.len(), 30);
    assert!(s.rows.iter().any(|r| r.iter().any(|sp| sp.text.contains("PS "))));
    assert!(s.cursor.is_some());
}

#[test]
fn dropping_ends_the_shell_tree() {
    let t = spawn(Shell::PowerShell);
    let pid = t.pid();
    wait(|| ccx_proc::is_alive(pid).then_some(()));
    drop(t);
    wait(|| (!ccx_proc::is_alive(pid)).then_some(()));
}

#[test]
fn wake_is_throttled_until_taken() {
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    let t = Terminal::spawn(
        Options_ { shell: Shell::PowerShell, cwd: std::env::current_dir().unwrap(), env: vec![], cols: 80, rows: 24 },
        move || {
            n2.fetch_add(1, Ordering::Relaxed);
        },
    )
    .unwrap();
    wait(|| t.tail_text(5).contains("PS ").then_some(()));
    // Output arrived many times, but the dirty flag was never taken, so the wake fired once.
    assert_eq!(n.load(Ordering::Relaxed), 1);
    assert!(t.take_dirty());
}
