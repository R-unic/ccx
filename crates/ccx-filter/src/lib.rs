//! Output filters for shell commands: ccx's built-in RTK (docs/design/token-saving.md, section 2).
//!
//! Pure: no I/O. [`wrap_target`] decides whether the PreToolUse hook should route a Bash command through
//! `ccx filter`, [`classify`] picks the filter for an argument list, and [`filter`] turns raw output into what the
//! model sees. A filter only removes noise (progress lines, hints, passing-test lines, the middle of huge output);
//! when it drops anything with information in it, [`Filtered::lossy`] is set so the runner can point at the full
//! output on disk. Error and warning lines are never dropped.

mod cargo;
pub mod chain;
mod generic;
mod git;
pub mod perm;
mod runners;

/// Which filter a command gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FilterId {
    GitStatus,
    GitLog,
    /// `git diff` and `git show`.
    GitDiff,
    GitBranch,
    GitAdd,
    /// `cargo build`, `check`, `clippy`.
    CargoBuild,
    CargoTest,
    DotnetBuild,
    DotnetTest,
    Pytest,
    /// vitest and jest, also through `npm test`, `pnpm test` and `npx`.
    JsTest,
    Generic,
}

impl FilterId {
    pub fn name(self) -> &'static str {
        match self {
            FilterId::GitStatus => "git-status",
            FilterId::GitLog => "git-log",
            FilterId::GitDiff => "git-diff",
            FilterId::GitBranch => "git-branch",
            FilterId::GitAdd => "git-add",
            FilterId::CargoBuild => "cargo-build",
            FilterId::CargoTest => "cargo-test",
            FilterId::DotnetBuild => "dotnet-build",
            FilterId::DotnetTest => "dotnet-test",
            FilterId::Pytest => "pytest",
            FilterId::JsTest => "js-test",
            FilterId::Generic => "generic",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        ALL.iter().copied().find(|f| f.name() == s)
    }

    /// Lines kept at the start and end of very long output, before the failure bias doubles them.
    fn window(self) -> (usize, usize) {
        match self {
            FilterId::GitLog => (250, 0),
            FilterId::GitDiff => (600, 100),
            FilterId::CargoBuild | FilterId::DotnetBuild => (300, 100),
            FilterId::CargoTest | FilterId::DotnetTest | FilterId::Pytest | FilterId::JsTest => (200, 150),
            FilterId::GitStatus | FilterId::GitBranch | FilterId::GitAdd | FilterId::Generic => (100, 80),
        }
    }
}

pub const ALL: [FilterId; 12] = [
    FilterId::GitStatus,
    FilterId::GitLog,
    FilterId::GitDiff,
    FilterId::GitBranch,
    FilterId::GitAdd,
    FilterId::CargoBuild,
    FilterId::CargoTest,
    FilterId::DotnetBuild,
    FilterId::DotnetTest,
    FilterId::Pytest,
    FilterId::JsTest,
    FilterId::Generic,
];

/// Filtered output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filtered {
    pub text: String,
    /// Something with information in it was dropped (elided lines, passing test names, commit body lines). Noise
    /// such as ANSI codes, progress lines and `git` hints does not count.
    pub lossy: bool,
}

/// The filter for a command given as an argument list (program first), or `None` to leave it alone.
/// Only native Windows programs (and `.cmd` shims such as `npm`) are classified: Git Bash rewrites POSIX-looking arguments when it starts a native
/// program, so wrapping one of its own tools (`grep "/api"`, `find /usr`) in `ccx.exe` would change what it gets.
pub fn classify(argv: &[String]) -> Option<FilterId> {
    let prog = argv.first()?;
    let base = prog.rsplit(['/', '\\']).next().unwrap_or(prog).to_ascii_lowercase();
    let base = base.strip_suffix(".exe").unwrap_or(&base);
    let rest = &argv[1..];
    match base {
        "git" => {
            // Global options before the subcommand; `-C dir` and `-c key=value` take a value.
            let mut i = 0;
            while i < rest.len() && rest[i].starts_with('-') {
                i += if matches!(rest[i].as_str(), "-C" | "-c") { 2 } else { 1 };
            }
            match rest.get(i)?.as_str() {
                "status" => Some(FilterId::GitStatus),
                "log" => Some(FilterId::GitLog),
                "diff" | "show" => Some(FilterId::GitDiff),
                "branch" => Some(FilterId::GitBranch),
                // `-p`, `-i` and `-e` wait for input, and a filtered run shows nothing until the command ends.
                "add" => (!rest.iter().any(|a| matches!(a.as_str(), "-p" | "-i" | "-e" | "--patch" | "--interactive" | "--edit"))).then_some(FilterId::GitAdd),
                _ => None,
            }
        }
        "cargo" => {
            let sub = rest.iter().find(|a| !a.starts_with('-') && !a.starts_with('+'))?;
            match sub.as_str() {
                "build" | "b" | "check" | "c" | "clippy" => Some(FilterId::CargoBuild),
                "test" | "t" => Some(FilterId::CargoTest),
                _ => None,
            }
        }
        "dotnet" => match rest.first()?.as_str() {
            "build" => Some(FilterId::DotnetBuild),
            "test" => Some(FilterId::DotnetTest),
            _ => None,
        },
        "pytest" => pytest(rest),
        "python" | "python3" | "py" => {
            let m = rest.iter().position(|a| a == "-m")?;
            // Only `-m pytest` itself, not a script that is passed its own `-m`.
            (rest[..m].iter().all(|a| a.starts_with('-')) && rest.get(m + 1)? == "pytest").then(|| pytest(&rest[m + 2..]))?
        }
        "vitest" | "jest" => js_test(rest),
        "npx" => matches!(rest.first()?.as_str(), "vitest" | "jest").then(|| js_test(&rest[1..]))?,
        "npm" | "pnpm" => {
            let (script, args) = match rest.first()?.as_str() {
                "run" => (rest.get(1)?.as_str(), &rest[2..]),
                s => (s, &rest[1..]),
            };
            let test = matches!(script, "test" | "t") || script.starts_with("test:") || (base == "pnpm" && matches!(script, "vitest" | "jest"));
            test.then(|| js_test(args))?
        }
        _ => None,
    }
}

/// The debugger flags wait for input, and a filtered run shows nothing until the command ends.
fn pytest(args: &[String]) -> Option<FilterId> {
    (!args.iter().any(|a| a == "--pdb" || a == "--trace")).then_some(FilterId::Pytest)
}

/// Watch mode never ends, so it is left alone.
fn js_test(args: &[String]) -> Option<FilterId> {
    (!args.iter().any(|a| matches!(a.as_str(), "watch" | "dev" | "-w") || a.starts_with("--watch") || a == "--ui")).then_some(FilterId::JsTest)
}

/// Should the hook wrap this simple command? Only one with a known filter: no pipes, chains, redirections,
/// substitutions, variables, heredocs or leading `VAR=value` (that includes the `CCX_RAW=1` escape hatch), and
/// nothing already wrapped by `ccx` or `rtk`. Chains are split into such commands by [`chain::rewrite`].
pub fn wrap_target(command: &str) -> Option<FilterId> {
    let c = command.trim();
    if c.is_empty() || c.contains(['\n', '|', '&', ';', '<', '>', '(', ')', '$', '`']) {
        return None;
    }
    let words = split_words(c)?;
    let first = words.first()?;
    if first.contains('=') {
        return None;
    }
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first).to_ascii_lowercase();
    if matches!(base.as_str(), "ccx" | "ccx.exe" | "rtk" | "rtk.exe") {
        return None;
    }
    classify(&words)
}

/// Split a command line into words the way a POSIX shell would for the simple cases `wrap_target` accepts:
/// whitespace, single quotes, double quotes and backslash escapes. `None` for an unterminated quote.
pub fn split_words(s: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => cur.push(c),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\' | '$' | '`') => cur.push(c),
                            c => {
                                cur.push('\\');
                                cur.push(c);
                            }
                        },
                        c => cur.push(c),
                    }
                }
            }
            '\\' => {
                in_word = true;
                cur.push(chars.next()?);
            }
            c if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        out.push(cur);
    }
    Some(out)
}

/// Filter raw (stdout and stderr merged) output of a command that exited with `exit`.
pub fn filter(id: FilterId, raw: &str, exit: i32) -> Filtered {
    let lines = generic::clean(raw);
    let failed = exit != 0;
    // Counted on the raw lines, before anything is dropped, so the numbers are exact.
    let summary = match id {
        FilterId::CargoBuild => cargo::build_summary(&lines),
        FilterId::CargoTest => cargo::test_summary(&lines),
        _ => None,
    };
    let (lines, mut lossy) = match id {
        FilterId::GitStatus => (git::status(lines), false),
        FilterId::GitAdd => (git::add(lines), false),
        FilterId::GitLog => git::log(lines),
        FilterId::GitDiff => git::diff(lines),
        FilterId::CargoBuild => (cargo::build(lines), false),
        FilterId::CargoTest => cargo::test(lines),
        FilterId::DotnetBuild => (runners::dotnet_build(lines), false),
        FilterId::DotnetTest => runners::dotnet_test(lines),
        FilterId::Pytest => runners::pytest(lines),
        FilterId::JsTest => runners::js_test(lines),
        FilterId::GitBranch | FilterId::Generic => (lines, false),
    };
    let lines = generic::dedupe(lines);
    let (head, tail) = id.window();
    let (head, tail) = if failed { (head * 2, tail * 2) } else { (head, tail) };
    let (lines, capped) = generic::cap(lines, head, tail);
    lossy |= capped;
    let mut text = lines.join("\n");
    if let Some(sum) = summary {
        text = format!("{sum}\n{text}");
    }
    if !text.is_empty() {
        text.push('\n');
    }
    Filtered { text, lossy }
}

/// Does this line look like an error or warning? Such lines survive every filter.
pub(crate) fn is_signal(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    ["error", "warning", "fail", "panic", "exception", "traceback", "fatal", "denied", "not found", "conflict"].iter().any(|k| l.contains(k))
}

#[cfg(test)]
mod hostile;
#[cfg(test)]
mod tests;
