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
    Palette { fg: Rgb(200, 200, 200), bg: Rgb(0, 0, 0), ansi: [Rgb(1, 2, 3); 16], selection_bg: Rgb(9, 9, 99), selection_fg: Rgb(250, 250, 250) }
}

fn ready(t: &Terminal) {
    wait(|| t.tail_text(5).contains("PS ").then_some(()));
}

fn type_line(t: &Terminal, s: &str) {
    t.write(format!("{s}\r").into_bytes());
}

fn on_screen(t: &Terminal, needle: &str) -> bool {
    t.tail_text(40).contains(needle)
}

#[test]
fn a_y_n_prompt_reads_the_typed_answer() {
    let t = spawn(Shell::PowerShell);
    ready(&t);
    type_line(&t, "$r = Read-Host 'Proceed? (y/N)'; Write-Output \"answer=$r\"");
    wait(|| t.tail_text(5).lines().any(|l| l.starts_with("Proceed? (y/N):")).then_some(()));
    type_line(&t, "y");
    wait(|| on_screen(&t, "answer=y").then_some(()));
}

#[test]
fn a_python_repl_keeps_state_between_lines() {
    if std::process::Command::new("python").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        return;
    }
    let t = spawn(Shell::PowerShell);
    ready(&t);
    type_line(&t, "python -q -i");
    wait(|| t.tail_text(5).lines().any(|l| l.trim() == ">>>").then_some(()));
    type_line(&t, "x = 6");
    type_line(&t, "x * 7");
    wait(|| t.tail_text(10).lines().any(|l| l.trim() == "42").then_some(()));
    // Leaving the REPL returns to the shell prompt.
    type_line(&t, "exit()");
    wait(|| t.tail_text(3).lines().last().is_some_and(|l| l.starts_with("PS ")).then_some(()));
}

#[test]
fn a_pager_uses_the_alternate_screen_and_pages() {
    if std::process::Command::new("less").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        return;
    }
    let t = spawn(Shell::PowerShell);
    ready(&t);
    // More lines than the 30-row screen, so the pager stays open (what `git log` does through its pager).
    type_line(&t, "1..120 | ForEach-Object { \"line $_\" } | less");
    wait(|| t.screen(&pal()).alt_screen.then_some(()));
    wait(|| on_screen(&t, "line 1").then_some(()));
    // Space is one page down: the first line scrolls away and a later one shows.
    t.write(b" ".to_vec());
    wait(|| t.screen(&pal()).rows.iter().any(|r| r.iter().any(|s| s.text.contains("line 31"))).then_some(()));
    assert!(t.mouse_mode().alt_screen);
    t.write(b"q".to_vec());
    wait(|| (!t.screen(&pal()).alt_screen).then_some(()));
    ready(&t);
}

#[test]
fn selecting_cells_copies_their_text() {
    let t = spawn(Shell::PowerShell);
    ready(&t);
    type_line(&t, "Write-Output 'zzqq-pick me'");
    let row = wait(|| t.screen(&pal()).rows.iter().position(|r| r.first().is_some_and(|s| s.text.starts_with("zzqq-pick me"))));
    assert_eq!(t.selection_text(), None);
    t.select_start(SelKind::Simple, row, 5, false);
    t.select_update(row, 8, true);
    assert_eq!(t.selection_text().as_deref(), Some("pick"));
    // Selected cells are drawn in the selection colours.
    let s = t.screen(&pal());
    assert!(s.rows[row].iter().any(|sp| sp.bg == Some(Rgb(9, 9, 99)) && sp.text == "pick"), "{:?}", s.rows[row]);
    t.select_start(SelKind::Word, row, 1, false);
    assert_eq!(t.selection_text().as_deref(), Some("zzqq-pick"));
    t.select_clear();
    assert_eq!(t.selection_text(), None);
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

/// A process started by something that disabled Ctrl+C (a build tool, a test runner) passes that on to its children,
/// shells included. Cleared here so the tests see what a normally launched ccx sees.
fn allow_ctrl_c() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetConsoleCtrlHandler(handler: *const core::ffi::c_void, add: i32) -> i32;
    }
    // SAFETY: a null handler with `add` false only restores the default Ctrl+C handling of this process.
    unsafe { SetConsoleCtrlHandler(std::ptr::null(), 0) };
}

/// Ctrl+C (byte 3, as the panel and `terminal_write` keys send it) ends a tracked command, which reports exit code
/// 130 instead of staying "running" for good, and the shell takes the next one.
#[test]
fn ctrl_c_ends_a_running_command_and_the_shell_takes_the_next() {
    allow_ctrl_c();
    let t = spawn(Shell::PowerShell);
    ready(&t);
    t.run(Lang::PowerShell, "Write-Output 'sleeping'; Start-Sleep 60").unwrap();
    wait(|| t.snapshot_run().filter(|s| s.output.contains("sleeping")).map(|_| ()));
    let at = Instant::now();
    t.write(vec![3u8]);
    let r = wait(|| t.poll_run());
    assert!(at.elapsed() < Duration::from_secs(15), "the interrupt took {:?}: {r:?}", at.elapsed());
    assert_eq!((r.exit, r.output.as_str()), (Some(130), "sleeping"), "{r:?}");
    t.run(Lang::PowerShell, "Write-Output 'next'").unwrap();
    let r = wait(|| t.poll_run());
    assert_eq!((r.exit, r.output.as_str()), (Some(0), "next"), "{r:?}");
}

/// A terminating error in a block ends the run (exit 1, the error in the output) instead of leaving it tracked forever.
#[test]
fn a_terminating_error_ends_the_run_with_exit_1() {
    let t = spawn(Shell::PowerShell);
    ready(&t);
    t.run(Lang::PowerShell, "throw 'boom'").unwrap();
    let r = wait(|| t.poll_run());
    assert_eq!(r.exit, Some(1), "{r:?}");
    assert!(r.output.contains("boom"), "{r:?}");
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
