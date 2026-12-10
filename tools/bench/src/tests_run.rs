//! Running `cargo test` in a sandbox and reading which tests passed.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use ccx_proc::SpawnSpec;

use crate::proc::{program, run};

/// Longest one package's tests may build and run; a hang (a fix for a freeze, tried on its parent) ends here.
const LIMIT: Duration = Duration::from_secs(20 * 60);

#[derive(Default)]
pub struct TestRun {
    /// `package: test name` to whether it passed. Ignored tests are left out.
    pub tests: BTreeMap<String, bool>,
    /// Some test target did not compile.
    pub build_failed: bool,
    pub timed_out: bool,
}

impl TestRun {
    pub fn passed(&self, name: &str) -> bool {
        self.tests.get(name).copied().unwrap_or(false)
    }
}

pub fn parse(package: &str, stdout: &str, into: &mut BTreeMap<String, bool>) {
    for line in stdout.lines() {
        let Some((name, outcome)) = line.strip_prefix("test ").and_then(|l| l.split_once(" ... ")) else { continue };
        let name = name.strip_suffix(" - should panic").unwrap_or(name);
        let passed = match outcome.trim() {
            o if o.starts_with("ok") => true,
            o if o.starts_with("FAILED") => false,
            _ => continue,
        };
        // Two test binaries of one package can share a name; one failure fails it.
        let entry = into.entry(format!("{package}: {name}")).or_insert(true);
        *entry &= passed;
    }
}

fn cargo(dir: &Path, target: &Path, args: &[&str]) -> Result<crate::proc::Output, String> {
    let spec = SpawnSpec::new(program("cargo")?).cwd(dir).args(args).env("CARGO_TARGET_DIR", target.as_os_str()).env("CARGO_TERM_COLOR", "never");
    run(&spec, "", LIMIT)
}

pub fn test_packages(dir: &Path, target: &Path, packages: &[String]) -> Result<TestRun, String> {
    // Some tests start the mock CLIs. Commits from before the mocks existed fail here, which is fine.
    cargo(dir, target, &["build", "-q", "-p", "mock-claude", "-p", "mock-cswap"])?;
    let mut all = TestRun::default();
    for p in packages {
        let o = cargo(dir, target, &["test", "-p", p, "--no-fail-fast"])?;
        all.timed_out |= o.timed_out;
        all.build_failed |= o.stderr.contains("could not compile") || o.stderr.contains("error: failed to ");
        parse(p, &String::from_utf8_lossy(&o.stdout), &mut all.tests);
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_outcomes_and_keeps_a_failure_over_a_same_named_pass() {
        let mut m = BTreeMap::new();
        parse("a", "running 3 tests\ntest x::y ... ok\ntest z - should panic ... FAILED\ntest w ... ignored\ntest result: ok. 1 passed\n", &mut m);
        parse("a", "test z - should panic ... ok\n", &mut m);
        assert_eq!(m.into_iter().collect::<Vec<_>>(), vec![("a: x::y".to_owned(), true), ("a: z".to_owned(), false)]);
    }
}
