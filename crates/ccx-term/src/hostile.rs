//! Hostile-input tests: bytes fed straight into the grid, and runs that outgrow the scrollback.

use super::*;
use alacritty_terminal::event::VoidListener;
use alacritty_terminal::vte::ansi::Processor;
use std::time::Duration;

fn grid(cols: usize, rows: usize, bytes: &[u8]) -> Term<VoidListener> {
    let mut term = Term::new(Config { scrolling_history: 50, ..Config::default() }, &Size(cols, rows), VoidListener);
    Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut term, bytes);
    term
}

fn text(term: &Term<VoidListener>) -> Vec<String> {
    let mut lines = screen::text_lines(term, 0, i32::MAX);
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

fn pal() -> Palette {
    Palette { fg: Rgb(200, 200, 200), bg: Rgb(0, 0, 0), ansi: [Rgb(1, 2, 3); 16], selection_bg: Rgb(9, 9, 99), selection_fg: Rgb(250, 250, 250) }
}

#[test]
fn a_tab_reads_back_as_the_gap_it_drew() {
    let t = grid(40, 4, b"a\tb\r\n\tindented");
    assert_eq!(text(&t), ["a       b", "        indented"]);
    let s = screen::snapshot(&t, &pal());
    assert_eq!(s.rows[0].iter().map(|s| s.text.as_str()).collect::<String>(), "a       b");
}

#[test]
fn combining_marks_and_joiners_are_not_dropped() {
    let src = "e\u{301}x \u{2764}\u{fe0f}!";
    let t = grid(40, 4, src.as_bytes());
    assert_eq!(text(&t), [src]);
    let s = screen::snapshot(&t, &pal());
    assert_eq!(s.rows[0].iter().map(|s| s.text.as_str()).collect::<String>(), src);
}

#[test]
fn random_escape_soup_keeps_the_spans_inside_the_grid() {
    const ATOMS: &[&str] = &[
        "\x1b", "[", "]", "?", ";", "0", "1", "9", "999999", "m", "H", "J", "K", "h", "l", "r", "S", "T", "L", "M", "@", "P",
        "X", "b", "1049", "2004", "38;5;", "48;2;", "\r", "\n", "\t", "\x08", "\x07", "\x0e", "\x0f", "a", " ", "é", "漢", "🎉",
        "\u{301}", "\u{200d}", "\x7f", "\0",
    ];
    let mut seed = 0x1234_5678_9abc_def1_u64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for _ in 0..1500 {
        let (cols, rows) = (2 + below(12), 1 + below(5));
        let soup: String = (0..below(120)).map(|_| ATOMS[below(ATOMS.len())]).collect();
        let mut t = grid(cols, rows, soup.as_bytes());
        let _ = text(&t);
        let s = screen::snapshot(&t, &pal());
        assert_eq!(s.rows.len(), rows, "{soup:?}");
        for row in &s.rows {
            let mut at = 0;
            for span in row {
                assert!(span.col >= at && span.col + span.cells <= cols, "{span:?} in {cols} columns from {soup:?}");
                at = span.col + span.cells;
            }
        }
        // Shrinking and growing with this content in the grid must hold up too.
        t.resize(Size(2 + below(20), 1 + below(8)));
        let _ = screen::snapshot(&t, &pal());
        let _ = text(&t);
    }
}

fn spawn(shell: Shell) -> Terminal {
    Terminal::spawn(Options_ { shell, cwd: std::env::current_dir().unwrap(), env: vec![], cols: 100, rows: 30 }, || {}).unwrap()
}

fn wait<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let t = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(t.elapsed() < Duration::from_secs(60), "timed out");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn runs_still_finish_once_the_scrollback_is_full() {
    let t = spawn(Shell::PowerShell);
    wait(|| t.tail_text(5).contains("PS ").then_some(()));
    // More output than the scrollback holds: the typed call itself scrolls away.
    t.run(Lang::PowerShell, "1..2500 | ForEach-Object { \"n$_\" }").unwrap();
    let r = wait(|| t.poll_run());
    assert_eq!(r.exit, Some(0));
    assert!(r.output.ends_with("n2499\nn2500"), "{:?}", &r.output[r.output.len().saturating_sub(60)..]);
    // And with it full, the next run's lines move while it runs.
    t.run(Lang::PowerShell, "1..40 | ForEach-Object { \"m$_\" }").unwrap();
    let r = wait(|| t.poll_run());
    assert_eq!(r.output, (1..=40).map(|i| format!("m{i}")).collect::<Vec<_>>().join("\n"));
}

#[test]
fn a_run_that_clears_the_screen_still_finishes() {
    let t = spawn(Shell::PowerShell);
    wait(|| t.tail_text(5).contains("PS ").then_some(()));
    t.run(Lang::PowerShell, "1..60 | ForEach-Object { \"old$_\" }").unwrap();
    wait(|| t.poll_run());
    t.run(Lang::PowerShell, "Clear-Host; Write-Output 'fresh'").unwrap();
    let r = wait(|| t.poll_run());
    assert_eq!(r.exit, Some(0));
    assert!(r.output.contains("fresh") && !r.output.contains("old"), "{:?}", r.output);
}

#[test]
fn a_powershell_block_keeps_its_non_ascii_text_in_git_bash() {
    if find_git_bash().is_none() {
        return;
    }
    let t = spawn(Shell::GitBash);
    wait(|| (!t.tail_text(5).is_empty()).then_some(()));
    std::thread::sleep(Duration::from_millis(800));
    t.run(Lang::PowerShell, "Write-Output ('é'.Length)").unwrap();
    let r = wait(|| t.poll_run());
    assert_eq!(r.output.trim(), "1", "{r:?}");
}

#[test]
fn a_terminal_with_no_room_still_starts() {
    let t = Terminal::spawn(
        Options_ { shell: Shell::PowerShell, cwd: std::env::current_dir().unwrap(), env: vec![], cols: 0, rows: 0 },
        || {},
    )
    .unwrap();
    assert!(t.size().0 >= 2 && t.size().1 >= 1);
    std::thread::sleep(Duration::from_millis(500));
    let _ = t.tail_text(5);
}
