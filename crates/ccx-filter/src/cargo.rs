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
    (lines, lossy)
}
