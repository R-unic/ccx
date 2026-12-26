//! Run failed tests again, each alone, to tell a flaky one from a real failure.

use crate::command::{Runner, TestRun};
use crate::exec::Ran;
use crate::output::{failures, passed, Failure};

/// More failures than this are not run again: that many at once are rarely flaky, and it would take long.
pub const MAX_RERUN: usize = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Passed on its own.
    Flaky,
    /// Failed on its own too.
    Real,
    /// Not run again, or the rerun said nothing about it (a build that failed, the time limit).
    Unknown,
}

/// The verdict for each of `failed`, in order. `cargo` runs cargo with the given arguments. All `Unknown` when there
/// are more than [`MAX_RERUN`].
pub fn alone(run: &TestRun, failed: &[Failure], mut cargo: impl FnMut(&[String]) -> Result<Ran, String>) -> Vec<Verdict> {
    let mut out = vec![Verdict::Unknown; failed.len()];
    if failed.is_empty() || failed.len() > MAX_RERUN {
        return out;
    }
    match run.runner {
        // One call for all: nextest gives every test its own process, and one thread runs them one at a time.
        Runner::Nextest => {
            let picked: Vec<(&str, &str)> = failed.iter().filter(|f| !f.is_doc()).filter_map(|f| Some((f.binary.as_deref()?, f.name.as_str()))).collect();
            if picked.is_empty() {
                return out;
            }
            let Ok(ran) = cargo(&run.nextest_alone(&picked)) else { return out };
            let (again, ok) = (failures(&ran.output), passed(&ran.output));
            for (f, v) in failed.iter().zip(&mut out) {
                if again.iter().any(|a| a.name == f.name && a.binary == f.binary) {
                    *v = Verdict::Real;
                } else if ok.iter().any(|(b, n)| *n == f.name && *b == f.binary) {
                    *v = Verdict::Flaky;
                }
            }
        }
        // `cargo test` runs a binary's tests in one process, so each test gets a call of its own.
        Runner::Cargo => {
            for (f, v) in failed.iter().zip(&mut out).filter(|(f, _)| !f.is_doc()) {
                let Ok(ran) = cargo(&run.cargo_alone(&f.name)) else { break };
                if failures(&ran.output).iter().any(|a| a.name == f.name) {
                    *v = Verdict::Real;
                } else if ran.ok() && passed(&ran.output).iter().any(|(_, n)| *n == f.name) {
                    *v = Verdict::Flaky;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../../fixtures/test-output/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn words(cmd: &str) -> Vec<String> {
        cmd.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn nextest_runs_them_in_one_call() {
        let run = TestRun::parse(&words("cargo nextest run")).unwrap();
        let mut calls = 0;
        let v = alone(&run, &failures(&fixture("nextest.txt")), |_| {
            calls += 1;
            Ok(Ran { code: Some(100), output: fixture("rerun-nextest.txt") })
        });
        assert_eq!((v, calls), (vec![Verdict::Real, Verdict::Flaky], 1));
    }

    #[test]
    fn cargo_test_runs_one_at_a_time() {
        let run = TestRun::parse(&words("cargo test")).unwrap();
        let v = alone(&run, &failures(&fixture("cargo-test.txt")), |args| {
            Ok(match args.contains(&"tests::needs_the_flag_free".to_owned()) {
                true => Ran { code: Some(0), output: fixture("rerun-cargo-test.txt") },
                false => Ran { code: Some(101), output: "test tests::broken_sum ... FAILED\n".into() },
            })
        });
        assert_eq!(v, [Verdict::Real, Verdict::Flaky]);
    }

    #[test]
    fn a_rerun_that_did_not_run_says_nothing() {
        let run = TestRun::parse(&words("cargo nextest run")).unwrap();
        let failed = failures(&fixture("nextest.txt"));
        assert_eq!(alone(&run, &failed, |_| Ok(Ran { code: Some(101), output: "error[E0425]: nope".into() })), [Verdict::Unknown; 2]);
        let many: Vec<Failure> = (0..=MAX_RERUN).map(|i| Failure { name: format!("t{i}"), binary: Some("p".into()), ..Default::default() }).collect();
        assert!(alone(&run, &many, |_| panic!("too many to run")).iter().all(|v| *v == Verdict::Unknown));
    }
}
