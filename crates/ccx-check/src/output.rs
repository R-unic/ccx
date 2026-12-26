//! Which tests failed or passed in the output of `cargo nextest run` or `cargo test`, raw or cut down by rtk or ccx's
//! own filter (recorded in `fixtures/test-output`).

/// One failed test.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Failure {
    /// The test's path, e.g. `tests::adds`.
    pub name: String,
    /// nextest's binary id (`pkg`, `pkg::target`), when nextest ran it.
    pub binary: Option<String>,
    /// The package cargo names in its "to rerun pass `-p ..`" line.
    pub hint: Option<String>,
    /// The panic message, from `thread '..' panicked at` on.
    pub panic: Vec<String>,
    /// Where it panicked: a path relative to the workspace root and a line.
    pub at: Option<(String, u32)>,
}

impl Failure {
    /// The package it belongs to, when the output says.
    pub fn package(&self) -> Option<&str> {
        self.binary.as_deref().map(|b| b.split("::").next().unwrap_or(b)).or(self.hint.as_deref())
    }
    /// `pkg::target test::name`. When the output names no package, the file it panicked in tells two tests of one name
    /// apart: `test::name (crate/src/lib.rs)`.
    pub fn label(&self) -> String {
        match (self.binary.as_deref().or(self.hint.as_deref()), &self.at) {
            (Some(b), _) => format!("{b} {}", self.name),
            (None, Some((file, _))) => format!("{} ({file})", self.name),
            (None, None) => self.name.clone(),
        }
    }
    /// A documentation test (`src/lib.rs - item (line 3)`), which cannot be picked by name like the others.
    pub fn is_doc(&self) -> bool {
        self.name.contains(" - ") && self.name.contains("(line ")
    }
}

/// Lines without ANSI colour codes or carriage returns.
pub(crate) fn lines(output: &str) -> impl Iterator<Item = String> + '_ {
    output.lines().map(|l| {
        let l = l.trim_end_matches('\r');
        if !l.contains('\u{1b}') {
            return l.to_owned();
        }
        let mut out = String::with_capacity(l.len());
        let mut chars = l.chars();
        while let Some(c) = chars.next() {
            if c == '\u{1b}' {
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    })
}

/// A nextest status line (`FAIL [ 0.02s] (2/5) binary test`): the binary id and the test.
fn status_line<'a>(line: &'a str, statuses: &[&str]) -> Option<(&'a str, &'a str)> {
    let mut t = line.trim_start();
    if let Some(r) = t.strip_prefix("TRY ") {
        t = r.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start();
    }
    let status = statuses.iter().find(|s| t.strip_prefix(**s).is_some_and(|r| r.trim_start().starts_with('[')))?;
    let mut rest = t[status.len()..].split_once(']')?.1.trim_start();
    if rest.starts_with('(') {
        rest = rest.split_once(')')?.1.trim_start();
    }
    let (binary, name) = rest.split_once(' ')?;
    Some((binary, name.trim()))
}

const FAILED_STATUSES: [&str; 7] = ["FAIL", "FAIL + LEAK", "LEAK-FAIL", "TIMEOUT", "SIGSEGV", "ABORT", "XPASS"];

/// The name in a top-level `test NAME ... <result>` line. Captured output inside a nextest block is indented, so it
/// does not count.
fn cargo_line<'a>(line: &'a str, result: &str) -> Option<&'a str> {
    let name = line.strip_prefix("test ")?.strip_suffix(result)?.strip_suffix(" ... ")?;
    Some(name.strip_suffix(" - should panic").unwrap_or(name))
}

/// `thread 'name' (123) panicked at path:line:col:` as (name, path, line).
fn panic_head(line: &str) -> Option<(&str, &str, u32)> {
    let rest = line.trim_start().strip_prefix("thread '")?;
    let (name, rest) = rest.split_once('\'')?;
    let at = rest.split_once("panicked at ")?.1.trim_end_matches(':');
    let mut parts = at.rsplitn(3, ':');
    let (_col, line, path) = (parts.next()?, parts.next()?, parts.next()?);
    Some((name, path, line.parse().ok()?))
}

/// The failed tests, each once, in the order first seen.
pub fn failures(output: &str) -> Vec<Failure> {
    let all: Vec<String> = lines(output).collect();
    let mut out: Vec<Failure> = Vec::new();
    // The failure whose nextest block the lines are in, and those no package line has followed yet.
    let (mut current, mut unhinted): (Option<usize>, Vec<usize>) = (None, Vec::new());
    // A package line with no failure before it: stdout and stderr were not interleaved, so no line can be trusted.
    let mut apart = false;
    let add = |out: &mut Vec<Failure>, binary: Option<&str>, name: &str| {
        let at = out.iter().position(|f| f.name == name && (binary.is_none() || f.binary.as_deref() == binary));
        at.unwrap_or_else(|| {
            out.push(Failure { name: name.to_owned(), binary: binary.map(str::to_owned), ..Default::default() });
            out.len() - 1
        })
    };
    let mut i = 0;
    while i < all.len() {
        let line = &all[i];
        if let Some((binary, name)) = status_line(line, &FAILED_STATUSES) {
            current = Some(add(&mut out, Some(binary), name));
        } else if status_line(line, &["PASS", "FLAKY", "SLOW", "LEAK"]).is_some() {
            current = None;
        } else if let Some(name) = cargo_line(line, "FAILED").or_else(|| line.strip_prefix("---- ").and_then(|r| r.strip_suffix(" stdout ----"))) {
            let n = add(&mut out, None, name);
            if out[n].hint.is_none() && !unhinted.contains(&n) {
                unhinted.push(n);
            }
        } else if let Some(args) = line.strip_prefix("error: test failed, to rerun pass `").and_then(|r| r.strip_suffix('`')) {
            let package = args.split_whitespace().skip_while(|w| *w != "-p").nth(1);
            apart |= unhinted.is_empty();
            for n in unhinted.drain(..) {
                out[n].hint = package.map(str::to_owned);
            }
        } else if let Some((thread, path, row)) = panic_head(line) {
            let owner = current.filter(|n| out[*n].name == thread).or_else(|| out.iter().position(|f| f.name == thread));
            if let Some(n) = owner.filter(|n| out[*n].panic.is_empty()) {
                let indent = line.len() - line.trim_start().len();
                out[n].at = Some((path.replace('\\', "/"), row));
                out[n].panic.push(line[indent..].to_owned());
                while let Some(next) = all.get(i + 1).filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with("note: ") && out[n].panic.len() < 30) {
                    out[n].panic.push(next.get(indent..).unwrap_or(next.trim_start()).to_owned());
                    i += 1;
                }
            }
        }
        i += 1;
    }
    if apart {
        out.iter_mut().for_each(|f| f.hint = None);
    }
    out
}

/// The tests that passed, as (nextest binary id, name).
pub fn passed(output: &str) -> Vec<(Option<String>, String)> {
    lines(output)
        .filter_map(|l| {
            if let Some((binary, name)) = status_line(&l, &["PASS", "LEAK"]) {
                return Some((Some(binary.to_owned()), name.to_owned()));
            }
            cargo_line(&l, "ok").map(|name| (None, name.to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../../fixtures/test-output/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn labels(name: &str) -> Vec<String> {
        failures(&fixture(name)).iter().map(Failure::label).collect()
    }

    #[test]
    fn every_recorded_form_names_the_two_failures() {
        let nextest = ["toy-core tests::broken_sum", "toy-slow tests::needs_the_flag_free"];
        assert_eq!(labels("nextest.txt"), nextest);
        assert_eq!(labels("rtk-nextest.txt"), nextest);
        assert_eq!(labels("cargo-test.txt"), nextest);
        assert_eq!(labels("ccx-filter-cargo-test.txt"), nextest);
        // rtk drops the lines that name the package.
        assert_eq!(labels("rtk-cargo-test.txt"), ["tests::broken_sum (core/src/lib.rs)", "tests::needs_the_flag_free (slow/src/lib.rs)"]);
    }

    #[test]
    fn the_panic_and_its_place() {
        for file in ["nextest.txt", "rtk-nextest.txt", "cargo-test.txt", "rtk-cargo-test.txt"] {
            let f = &failures(&fixture(file))[0];
            assert_eq!(f.at, Some(("core/src/lib.rs".into(), 14)), "{file}");
            assert!(f.panic[0].starts_with("thread 'tests::broken_sum'"), "{file}: {:?}", f.panic);
            assert_eq!(&f.panic[1..], ["assertion `left == right` failed: the sum is wrong", "  left: 4", " right: 5"], "{file}");
        }
    }

    #[test]
    fn a_green_or_unrelated_output_has_none() {
        assert!(failures("test result: ok. 3 passed; 0 failed\n    FAIL [ indented mention in a log ]\nerror[E0308]: mismatched types").is_empty());
    }

    #[test]
    fn odd_lines() {
        let f = failures("test a::b - should panic ... FAILED\ntest src/lib.rs - add (line 3) ... FAILED\n  \u{1b}[31;1mTRY 2 FAIL\u{1b}[0m [ 0.1s] p::t x::y\n TIMEOUT [ 60.0s] p z\n");
        assert_eq!(f.iter().map(Failure::label).collect::<Vec<_>>(), ["a::b", "src/lib.rs - add (line 3)", "p::t x::y", "p z"]);
        assert!(f[1].is_doc() && !f[0].is_doc());
        assert_eq!(f[2].package(), Some("p"));
    }

    #[test]
    fn package_lines_after_all_the_output_name_no_package() {
        let all = fixture("cargo-test.txt");
        let (hints, rest): (Vec<&str>, Vec<&str>) = all.lines().partition(|l| l.starts_with("error: test failed"));
        let apart = format!("{}\n{}", rest.join("\n"), hints.join("\n"));
        assert_eq!(failures(&apart).iter().map(Failure::package).collect::<Vec<_>>(), [None, None]);
    }

    #[test]
    fn a_rerun_says_what_passed() {
        assert_eq!(passed(&fixture("rerun-nextest.txt")), [(Some("toy-slow".to_owned()), "tests::needs_the_flag_free".to_owned())]);
        assert_eq!(passed(&fixture("rerun-cargo-test.txt")), [(None, "tests::needs_the_flag_free".to_owned())]);
    }
}
