//! A `cargo test` or `cargo nextest run` command: what of it a rerun of single tests has to keep.

/// Flags that change what is built, with a value.
const VALUED: [&str; 17] = ["-p", "--package", "--exclude", "-F", "--features", "-P", "--profile", "--cargo-profile", "--target", "--target-dir", "--manifest-path", "--test", "--bin", "--example", "--bench", "--config", "-Z"];
/// Flags that change what is built, alone.
const PLAIN: [&str; 16] = ["--workspace", "--all", "--all-features", "--no-default-features", "--release", "-r", "--lib", "--bins", "--tests", "--all-targets", "--examples", "--benches", "--locked", "--offline", "--frozen", "--cargo-quiet"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runner {
    Nextest,
    Cargo,
}

/// One test command.
#[derive(Debug, Clone, PartialEq)]
pub struct TestRun {
    pub runner: Runner,
    /// `+nightly`, when the command names a toolchain.
    pub toolchain: Option<String>,
    /// Its flags that decide what is built. Test filters and output options are left out.
    pub keep: Vec<String>,
}

impl TestRun {
    /// Read the words of one simple command (`cargo` first). `None` when it is not a test run, or when it asks for
    /// ignored tests (they are ignored for a reason, such as spending money, so nothing runs them a second time),
    /// documentation tests only, or no run at all.
    pub fn parse(words: &[String]) -> Option<TestRun> {
        let program = words.first()?.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
        if program.trim_end_matches(".exe") != "cargo" {
            return None;
        }
        let mut rest = &words[1..];
        let toolchain = rest.first().filter(|w| w.starts_with('+')).cloned();
        if toolchain.is_some() {
            rest = &rest[1..];
        }
        let (runner, rest) = match rest.first()?.as_str() {
            "test" | "t" => (Runner::Cargo, &rest[1..]),
            "nextest" if matches!(rest.get(1).map(String::as_str), Some("run" | "r")) => (Runner::Nextest, &rest[2..]),
            _ => return None,
        };
        if rest.iter().any(|a| matches!(a.as_str(), "--ignored" | "--include-ignored" | "--no-run" | "--doc" | "--list") || a.starts_with("--run-ignored")) {
            return None;
        }
        let mut keep = Vec::new();
        let mut args = rest.iter().take_while(|a| *a != "--");
        while let Some(a) = args.next() {
            if PLAIN.contains(&a.as_str()) {
                keep.push(a.clone());
            } else if VALUED.contains(&a.as_str()) {
                keep.push(a.clone());
                keep.extend(args.next().cloned());
            } else if VALUED.iter().any(|f| f.starts_with("--") && a.strip_prefix(f).is_some_and(|v| v.starts_with('='))) || ["-p", "-F"].iter().any(|f| a.len() > 2 && a.starts_with(f)) {
                keep.push(a.clone());
            }
        }
        Some(TestRun { runner, toolchain, keep })
    }

    fn start(&self) -> Vec<String> {
        let words = if self.runner == Runner::Nextest { &["nextest", "run"][..] } else { &["test"][..] };
        self.toolchain.iter().cloned().chain(words.iter().map(|w| (*w).to_owned())).chain(self.keep.iter().cloned()).chain(["--no-fail-fast", "--color", "never"].map(str::to_owned)).collect()
    }

    /// Cargo's arguments to run these nextest tests one after the other, each in its own process.
    pub fn nextest_alone(&self, tests: &[(&str, &str)]) -> Vec<String> {
        let filter = tests.iter().map(|(binary, name)| format!("(binary_id(={binary}) & test(={name}))")).collect::<Vec<_>>().join(" | ");
        let mut args = self.start();
        args.extend(["--test-threads", "1", "--status-level", "pass", "-E"].map(str::to_owned));
        args.push(filter);
        args
    }

    /// Cargo's arguments to run the `cargo test` test `name` and nothing else.
    pub fn cargo_alone(&self, name: &str) -> Vec<String> {
        let mut args = self.start();
        args.extend(["--", "--exact", name, "--test-threads", "1"].map(str::to_owned));
        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(cmd: &str) -> Option<TestRun> {
        TestRun::parse(&cmd.split(' ').map(str::to_owned).collect::<Vec<_>>())
    }

    #[test]
    fn keeps_what_is_built_and_drops_the_filters() {
        let r = parse("cargo +nightly test -p a --features=x,y --release --lib some_filter --color always -- --nocapture").unwrap();
        assert_eq!((r.runner, r.toolchain.as_deref()), (Runner::Cargo, Some("+nightly")));
        assert_eq!(r.keep, ["-p", "a", "--features=x,y", "--release", "--lib"]);
        let r = parse("cargo nextest run --workspace --no-fail-fast -E test(=a) -j 4").unwrap();
        assert_eq!((r.runner, r.keep), (Runner::Nextest, vec!["--workspace".to_owned()]));
        assert_eq!(parse("C:/rust/cargo.exe t -pfoo").unwrap().keep, ["-pfoo"]);
    }

    #[test]
    fn what_is_not_rerun() {
        for cmd in ["cargo build", "cargo nextest list", "cargo test -- --ignored", "cargo test -- --include-ignored", "cargo nextest run --run-ignored all", "cargo test --no-run", "cargo test --doc", "dotnet test", "echo cargo test"] {
            assert_eq!(parse(cmd), None, "{cmd}");
        }
    }

    #[test]
    fn the_rerun_arguments() {
        let r = parse("cargo nextest run --workspace").unwrap();
        assert_eq!(r.nextest_alone(&[("a", "x::y"), ("b::t", "z")]).join(" "), "nextest run --workspace --no-fail-fast --color never --test-threads 1 --status-level pass -E (binary_id(=a) & test(=x::y)) | (binary_id(=b::t) & test(=z))");
        let r = parse("cargo test -p a").unwrap();
        assert_eq!(r.cargo_alone("x::y").join(" "), "test -p a --no-fail-fast --color never -- --exact x::y --test-threads 1");
    }
}
