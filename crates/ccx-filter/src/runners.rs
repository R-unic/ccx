//! Filters for `dotnet build` / `test`, pytest, and JavaScript test runners (vitest, jest).

use std::collections::HashSet;

/// `dotnet` output: restore chatter, the preview-SDK notice, and the second copy of every diagnostic that the closing
/// summary prints go.
pub fn dotnet_build(lines: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    lines
        .into_iter()
        .filter(|l| !is_restore_noise(l) && !l.contains(": message NETSDK1057:"))
        .filter(|l| !is_diagnostic(l) || seen.insert(l.clone()))
        .collect()
}

fn is_restore_noise(l: &str) -> bool {
    let t = l.trim_start();
    t == "Determining projects to restore..." || t == "All projects are up-to-date for restore." || t.ends_with(" projects are up-to-date for restore.") || (t.starts_with("Restored ") && t.ends_with(")."))
}

fn is_diagnostic(l: &str) -> bool {
    l.contains(": warning ") || l.contains(": error ")
}

/// `dotnet test`: the build noise above, the runner preamble, xunit's early `[FAIL]` line for a test whose full
/// `Failed` block follows, passing tests, and reflection frames inside stack traces.
pub fn dotnet_test(lines: Vec<String>) -> (Vec<String>, bool) {
    let mut lines = dotnet_build(lines);
    let failed: HashSet<String> = lines.iter().filter_map(|l| l.strip_prefix("  Failed ")?.rsplit_once(" [").map(|(name, _)| name.to_owned())).collect();
    lines.retain(|l| {
        let early_fail = l.starts_with("[xUnit.net ") && l.strip_suffix(" [FAIL]").and_then(|x| x.split_once("] ")).is_some_and(|(_, name)| failed.contains(name.trim()));
        !early_fail && !l.starts_with("Test run for ") && !l.starts_with("A total of ")
    });
    let before = lines.len();
    lines.retain(|l| {
        let passed = l.starts_with("  Passed ") && l.ends_with(']');
        let t = l.trim_start();
        let reflection = t.starts_with("at System.Reflection.") || t.starts_with("at System.RuntimeMethodHandle.");
        !passed && !reflection
    });
    let lossy = lines.len() != before;
    (lines, lossy)
}

/// A progress line of dots, with or without its file: `tests\test_a.py ....s.. [ 23%]`. Lines with `F` or `E` stay.
fn is_pytest_progress(l: &str) -> bool {
    let Some(body) = l.strip_suffix("%]").and_then(|x| x.rsplit_once('[')).map(|(body, _)| body.trim_end()) else { return false };
    let (file, marks) = body.rsplit_once(' ').unwrap_or(("", body));
    (file.is_empty() || file.ends_with(".py")) && !marks.is_empty() && marks.chars().all(|c| matches!(c, '.' | 's' | 'x' | 'X'))
}

/// `tests/test_a.py::test_x PASSED   [  0%]`, the `-v` line for one passing test.
fn is_pytest_passed(l: &str) -> bool {
    l.contains("::") && l.ends_with("%]") && l.rsplit_once('[').is_some_and(|(head, _)| head.trim_end().ends_with(" PASSED"))
}

/// pytest: dot progress and `-v` passing lines go; failures, skips, captured output and the summary stay.
pub fn pytest(lines: Vec<String>) -> (Vec<String>, bool) {
    let mut lines = lines;
    lines.retain(|l| !is_pytest_progress(l));
    let before = lines.len();
    lines.retain(|l| !is_pytest_passed(l));
    let lossy = lines.len() != before;
    (lines, lossy)
}

/// vitest and jest: the line for each passing test or file goes (`✓`, or `√` as jest prints it on Windows); the
/// totals at the end still count them.
pub fn js_test(lines: Vec<String>) -> (Vec<String>, bool) {
    let mut lines = lines;
    let before = lines.len();
    lines.retain(|l| {
        let t = l.trim_start();
        !(t.starts_with("✓ ") || t.starts_with("√ "))
    });
    let lossy = lines.len() != before;
    (lines, lossy)
}
