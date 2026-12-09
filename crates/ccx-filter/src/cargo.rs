//! Filters for `cargo build` / `check` / `clippy` and `cargo test`.

/// Cargo's right-aligned progress statuses. A line is only dropped when it is indented and starts with one of these,
/// so `warning:` / `error:` lines (which start at column 0) can never match.
const PROGRESS: [&str; 16] = [
    "Compiling", "Checking", "Fresh", "Downloading", "Downloaded", "Locking", "Updating", "Adding", "Removing", "Documenting", "Blocking", "Packaging", "Unpacking", "Building", "Dirty", "Scraping",
];

fn is_progress(l: &str) -> bool {
    if !l.starts_with(' ') {
        return false;
    }
    let t = l.trim_start();
    PROGRESS.iter().any(|p| t.strip_prefix(p).is_some_and(|r| r.starts_with(' ')))
}

/// Build, check, clippy: the `Compiling foo v1.0` style progress lines go; diagnostics and `Finished` stay.
pub fn build(lines: Vec<String>) -> Vec<String> {
    lines.into_iter().filter(|l| !is_progress(l)).collect()
}

/// `test path ... ok`, the line for one passing test.
fn is_passing_test(l: &str) -> bool {
    l.starts_with("test ") && l.ends_with(" ... ok")
}

/// `cargo test`: progress lines, passing-test lines and whole test binaries with no tests go. Failures, their output,
/// ignored tests, `Running` headers and every `test result:` line with real tests stay.
pub fn test(lines: Vec<String>) -> (Vec<String>, bool) {
    let mut lines = build(lines);
    // A binary with no tests: its `Running ...` / `Doc-tests ...` header, `running 0 tests`, and its result line.
    let mut drop = vec![false; lines.len()];
    for i in 0..lines.len() {
        if lines[i].trim() != "running 0 tests" {
            continue;
        }
        drop[i] = true;
        for j in (i.saturating_sub(2)..i).rev() {
            let t = lines[j].trim_start();
            if t.starts_with("Running ") || t.starts_with("Doc-tests ") {
                drop[j] = true;
                break;
            }
        }
        for j in i + 1..lines.len() {
            let t = lines[j].trim();
            if t.is_empty() {
                continue;
            }
            if t.starts_with("test result:") {
                drop[j] = true;
            }
            break;
        }
    }
    let mut i = 0;
    lines.retain(|_| {
        i += 1;
        !drop[i - 1]
    });
    let before = lines.len();
    lines.retain(|l| !is_passing_test(l));
    let lossy = lines.len() != before;
    // A green run needs one line; nothing in it is worth a pointer to the full output.
    if let Some(one) = green_line(&lines) {
        return (vec![one], false);
    }
    (lines, lossy)
}

/// What is left of a fully green `cargo test` (only `Running` / `Doc-tests` headers, `running N tests`, `Finished`
/// and `test result: ok.` lines) as `ccx: 24 passed, 2 ignored (3 suites, 0.01s)`. `None` when anything else is there
/// (a warning, test output, an ignored-test line, a failure), so nothing but boilerplate is ever collapsed.
fn green_line(lines: &[String]) -> Option<String> {
    let (mut passed, mut ignored, mut suites, mut secs) = (0u64, 0u64, 0u64, 0f64);
    for l in lines {
        let t = l.trim();
        if t.is_empty() || t.starts_with("Finished ") || t.starts_with("Running ") || t.starts_with("Doc-tests ") || (t.starts_with("running ") && t.ends_with(" tests")) || t == "running 1 test" {
            continue;
        }
        let rest = t.strip_prefix("test result: ok. ")?;
        let mut failed = 1;
        for part in rest.trim_end_matches('.').split(';') {
            let part = part.trim();
            let num = |key: &str| part.strip_suffix(key).and_then(|n| n.trim().parse::<u64>().ok());
            if let Some(n) = num(" passed") {
                passed += n;
            } else if let Some(n) = num(" ignored") {
                ignored += n;
            } else if let Some(n) = num(" failed") {
                failed = n;
            } else if let Some(s) = part.strip_prefix("finished in ").and_then(|s| s.strip_suffix('s')) {
                secs += s.parse::<f64>().ok()?;
            }
        }
        if failed != 0 {
            return None;
        }
        suites += 1;
    }
    if suites == 0 {
        return None;
    }
    let ign = if ignored > 0 { format!(", {ignored} ignored") } else { String::new() };
    Some(format!("ccx: {passed} passed{ign} ({suites} suite{}, {secs:.2}s)", if suites == 1 { "" } else { "s" }))
}

/// `error[E0308]: ...` or `error: ...` at column 0, other than cargo's own closing lines.
fn is_error_head(l: &str) -> bool {
    (l.starts_with("error[") || l.starts_with("error:")) && !l.starts_with("error: could not compile") && !l.starts_with("error: aborting due to") && !l.starts_with("error: build failed") && !l.starts_with("error: test failed") && !l.starts_with("error: process didn't exit")
}

/// `warning: ...` at column 0, other than the per-crate tallies (`warning: `x` (lib) generated 2 warnings`).
fn is_warning_head(l: &str) -> bool {
    l.starts_with("warning:") && !l.contains(" generated ") && !l.contains(" warning emitted") && !l.contains(" warnings emitted")
}

/// The `path:line:col` of the first `-->` line after the first error.
fn first_error_location(lines: &[String]) -> Option<String> {
    let at = lines.iter().position(|l| is_error_head(l))?;
    lines[at + 1..].iter().take(6).find_map(|l| l.trim_start().strip_prefix("--> ").map(|p| p.trim().to_owned()))
}

/// One line that tells the model where it stands before it reads the output, from the raw text only (exact counts, or
/// no line at all). For `cargo build|check|clippy`: only when there is an error, or warnings in long output.
pub fn build_summary(lines: &[String]) -> Option<String> {
    let errors = lines.iter().filter(|l| is_error_head(l)).count();
    let warnings = lines.iter().filter(|l| is_warning_head(l)).count();
    if errors == 0 && !(warnings > 0 && lines.len() > 40) {
        return None;
    }
    let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    let mut s = format!("ccx: {}, {}", plural(errors, "error"), plural(warnings, "warning"));
    if let Some(loc) = first_error_location(lines) {
        s.push_str(&format!("; first error at {loc}"));
    }
    Some(s)
}

/// `test a::b ... FAILED` names, in order.
fn failed_tests(lines: &[String]) -> Vec<&str> {
    lines.iter().filter_map(|l| l.strip_prefix("test ").and_then(|r| r.strip_suffix(" ... FAILED"))).collect()
}

/// Sum of `N passed; M failed` over every `test result:` line. `None` when there is none.
fn test_totals(lines: &[String]) -> Option<(u64, u64)> {
    let (mut p, mut f, mut seen) = (0u64, 0u64, false);
    for l in lines.iter().filter(|l| l.starts_with("test result:")) {
        let num = |key: &str| l.split(';').find_map(|part| part.trim().strip_suffix(key).and_then(|n| n.rsplit(char::is_whitespace).next()).and_then(|n| n.parse::<u64>().ok()));
        seen = true;
        p += num(" passed").unwrap_or(0);
        f += num(" failed").unwrap_or(0);
    }
    seen.then_some((p, f))
}

/// For `cargo test`: only when something failed (a green run needs no headline).
pub fn test_summary(lines: &[String]) -> Option<String> {
    let failed = failed_tests(lines);
    let (passed, nfailed) = test_totals(lines)?;
    if failed.is_empty() && nfailed == 0 {
        return None;
    }
    let mut names: Vec<&str> = failed.clone();
    names.dedup();
    let shown: Vec<&str> = names.iter().copied().take(8).collect();
    let more = if names.len() > shown.len() { format!(", +{} more", names.len() - shown.len()) } else { String::new() };
    Some(format!("ccx: {passed} passed, {nfailed} failed ({}{more})", shown.join(", ")))
}
