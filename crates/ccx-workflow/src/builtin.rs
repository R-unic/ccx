//! Built-in workflow templates. They are listed in the app's Workflows card and can be run as they are; "Copy to my
//! workflows" writes one to `%APPDATA%\ccx\workflows\` where it can be edited (a file there with the same name wins).
//!
//! The commands come from the folder: [`detect`] looks at the project files (Cargo.toml, package.json, ...) and the
//! templates use that project's build, test and lint commands instead of assuming `cargo`. The loops are
//! self-improving in two small ways: a prompt can embed `{{past_runs}}` (what earlier runs of the same workflow did, so
//! a run does not repeat a dead end), and a step can have `on_fail`, which leaves a note for the next run when the
//! check cannot be made to pass.

use std::path::Path;

use crate::spec::Workflow;

/// The built-in check that builds ccx itself from its source (the `--hot` loop), run by the app instead of a shell
/// command. Exit 0 = built; otherwise the compiler errors are the output.
pub const CHECK_REBUILD_CCX: &str = "builtin:rebuild-ccx";

/// What a folder is, from its project files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub kind: &'static str,
    pub build: &'static str,
    pub test: &'static str,
    /// A lint or static-analysis command, when the ecosystem has one by default.
    pub lint: Option<&'static str>,
    /// `Bash(...)` rules for exactly the commands above (nothing broader).
    pub tools: &'static [&'static str],
}

/// The project in `folder`, or `None` when no known project file is there.
pub fn detect(folder: &Path) -> Option<Project> {
    let has = |f: &str| folder.join(f).exists();
    let any_ext = |ext: &str| std::fs::read_dir(folder).is_ok_and(|rd| rd.flatten().any(|e| e.path().extension().is_some_and(|x| x == ext)));
    if has("Cargo.toml") {
        Some(Project {
            kind: "Rust (cargo)",
            build: "cargo build",
            test: "cargo test --workspace",
            lint: Some("cargo clippy --workspace --all-targets"),
            tools: &["Bash(cargo build:*)", "Bash(cargo check:*)", "Bash(cargo test:*)", "Bash(cargo clippy:*)", "Bash(cargo fmt:*)"],
        })
    } else if has("package.json") {
        Some(Project {
            kind: "Node (npm)",
            build: "npm run build",
            test: "npm test",
            lint: Some("npm run lint"),
            tools: &["Bash(npm run build:*)", "Bash(npm test:*)", "Bash(npm run lint:*)"],
        })
    } else if has("go.mod") {
        Some(Project { kind: "Go", build: "go build ./...", test: "go test ./...", lint: Some("go vet ./..."), tools: &["Bash(go build:*)", "Bash(go test:*)", "Bash(go vet:*)"] })
    } else if has("pyproject.toml") || has("pytest.ini") || has("setup.py") {
        Some(Project { kind: "Python", build: "python -m compileall -q .", test: "python -m pytest -q", lint: None, tools: &["Bash(python -m pytest:*)", "Bash(python -m compileall:*)"] })
    } else if any_ext("sln") || any_ext("csproj") {
        Some(Project { kind: ".NET", build: "dotnet build", test: "dotnet test", lint: None, tools: &["Bash(dotnet build:*)", "Bash(dotnet test:*)"] })
    } else {
        None
    }
}

fn toml_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn tools_list(read_only: &[&str], extra: &[&str]) -> String {
    read_only.iter().chain(extra.iter()).map(|t| format!("\"{}\"", toml_str(t))).collect::<Vec<_>>().join(", ")
}

/// Every template for `folder`, as `(name, TOML)`. The build, test and lint ones appear only when the folder is a
/// project we recognise (a template with a made-up command would just fail). Every template must parse (see the
/// test), so a typo here cannot ship.
pub fn templates_for(folder: &Path) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    if let Some(p) = detect(folder) {
        let edit = ["Read", "Grep", "Glob", "Edit"];
        let notes = "On the way out, write what you tried and what is still failing to `.ccx/last-failure.md` (create the folder if needed), so the next run starts from it.";
        v.push((
            "fix-build".into(),
            format!(
                r#"name = "fix-build"
description = "{kind}: build the project; while it fails, have the agent fix it. Learns from earlier runs."
env = "."
allowed_tools = [{tools}]
trigger = {{ manual = true }}
budget = {{ max_turns = 8, max_minutes = 30 }}

[[step]]
prompt = """Run `{build}` and fix every error, changing nothing unrelated.

Earlier runs of this workflow in {{{{project}}}}:
{{{{past_runs}}}}

Do not repeat an approach that already failed there."""
check = "{build}"
max_iterations = 3
on_fail = """{notes} Last check output:
{{{{check_output}}}}"""
"#,
                kind = p.kind,
                tools = tools_list(&edit, p.tools),
                build = toml_str(p.build),
                notes = notes,
            ),
        ));
        v.push((
            "test-until-green".into(),
            format!(
                r#"name = "test-until-green"
description = "{kind}: run the tests and fix failures until they pass. Reads earlier failures, leaves a note when stuck."
env = "."
allowed_tools = [{tools}]
trigger = {{ manual = true }}
budget = {{ max_turns = 10, max_minutes = 45, stop_if_5h_usage_over = 85 }}

[[step]]
prompt = """Run `{test}`. If anything fails, find the root cause and fix the code (not the test) unless the test is wrong.

Earlier runs of this workflow in {{{{project}}}}:
{{{{past_runs}}}}

Do not repeat an approach that already failed there."""
check = "{test}"
max_iterations = 4
on_fail = """{notes} Last check output:
{{{{check_output}}}}"""

[[step]]
prompt = "Summarise what you changed in five bullets, and name any test you now think is flaky or wrong."
"#,
                kind = p.kind,
                tools = tools_list(&edit, p.tools),
                test = toml_str(p.test),
                notes = notes,
            ),
        ));
        if let Some(lint) = p.lint {
            v.push((
                "fix-lint".into(),
                format!(
                    r#"name = "fix-lint"
description = "{kind}: run the linter and fix what it reports without changing behaviour; then re-run the tests."
env = "."
allowed_tools = [{tools}]
trigger = {{ manual = true }}
budget = {{ max_turns = 8, max_minutes = 30 }}

[[step]]
prompt = "Run `{lint}` and fix every warning it reports. Keep behaviour identical; if a warning is a false positive, silence that one line with a comment saying why."
check = "{lint}"
max_iterations = 3

[[step]]
prompt = "Run `{test}` to confirm nothing changed."
check = "{test}"
max_iterations = 2
"#,
                    kind = p.kind,
                    tools = tools_list(&edit, p.tools),
                    lint = toml_str(lint),
                    test = toml_str(p.test),
                ),
            ));
        }
    }
    if folder.join("crates").join("ccx-app").join("Cargo.toml").is_file() {
        v.push((
            "rebuild-and-fix".into(),
            format!(
                r#"name = "rebuild-and-fix"
description = "ccx's own source: build it; if that fails, have the agent fix the errors and build again, then restart into the new build. No turn is spent when the build already passes."
env = "."
allowed_tools = [{tools}]
trigger = {{ manual = true }}
budget = {{ max_turns = 4, max_minutes = 45 }}

[[step]]
prompt = """ccx does not build. Fix every error below, changing nothing unrelated, then stop: ccx is built again when you finish.

{{{{check_output}}}}

Earlier runs of this workflow in {{{{project}}}}:
{{{{past_runs}}}}

Do not repeat an approach that already failed there."""
check = "{check}"
check_first = true
max_iterations = 3
check_timeout_secs = 1800
on_fail = """Write what is still failing to `.ccx/last-failure.md` (create the folder if needed). Last build output:
{{{{check_output}}}}"""
"#,
                tools = tools_list(&["Read", "Grep", "Glob", "Edit"], &["Bash(cargo check:*)"]),
                check = CHECK_REBUILD_CCX,
            ),
        ));
    }
    let read_git = ["Read", "Grep", "Glob", "Bash(git diff:*)", "Bash(git status:*)", "Bash(git log:*)"];
    v.push((
        "review-diff".into(),
        format!(
            r#"name = "review-diff"
description = "Review the uncommitted diff and write findings to REVIEW.md. Read-only apart from that file."
env = "."
permission_mode = "default"
allowed_tools = [{}]
trigger = {{ manual = true }}
budget = {{ max_turns = 4, max_minutes = 15 }}

[[step]]
prompt = "Review the uncommitted changes (`git diff`). List correctness bugs first, then risky or unclear code. Write the findings to REVIEW.md. Do not edit any other file."
"#,
            tools_list(&read_git, &[])
        ),
    ));
    v.push((
        "claude-md-audit".into(),
        format!(
            r#"name = "claude-md-audit"
description = "Check CLAUDE.md against the repo: find lines that are stale, contradict the code, or are vague. Writes CLAUDE.audit.md; changes nothing else."
env = "."
permission_mode = "default"
allowed_tools = [{}]
trigger = {{ manual = true }}
budget = {{ max_turns = 4, max_minutes = 15 }}

[[step]]
prompt = """Audit this project's CLAUDE.md. Read it, then verify each concrete claim (file paths, commands, crate or module names, conventions) against the repo with Grep and Read.

Write CLAUDE.audit.md with three lists, each item citing the CLAUDE.md line and what you found:
1. Stale or wrong (the repo contradicts it).
2. Vague (cannot be acted on; say what a specific version would be).
3. Missing (something every session here keeps needing that CLAUDE.md does not say; only if the repo makes it obvious).

Do not edit CLAUDE.md itself and do not edit any other file."""
"#,
            tools_list(&["Read", "Grep", "Glob", "Bash(git log:*)"], &[])
        ),
    ));
    v
}

/// Names of the templates for `folder`.
pub fn names_for(folder: &Path) -> Vec<String> {
    templates_for(folder).into_iter().map(|(n, _)| n).collect()
}

/// The template called `name` for `folder`, parsed.
pub fn template(folder: &Path, name: &str) -> Option<Workflow> {
    templates_for(folder).into_iter().find(|(n, _)| n == name).and_then(|(_, t)| Workflow::parse(&t).ok())
}

/// The TOML text of the template called `name` for `folder`.
pub fn template_text(folder: &Path, name: &str) -> Option<String> {
    templates_for(folder).into_iter().find(|(n, _)| n == name).map(|(_, t)| t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[&str]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for f in files {
            std::fs::write(d.path().join(f), "").unwrap();
        }
        d
    }

    #[test]
    fn every_template_parses_for_every_project_kind_and_is_named_right() {
        for files in [&[][..], &["Cargo.toml"], &["package.json"], &["go.mod"], &["pyproject.toml"], &["app.sln"]] {
            let d = project(files);
            for (name, text) in templates_for(d.path()) {
                let wf = Workflow::parse(&text).unwrap_or_else(|e| panic!("{files:?} {name}: {e}"));
                assert_eq!(wf.name, name);
                assert!(wf.is_manual(), "{name} must not start by itself");
            }
        }
    }

    #[test]
    fn commands_come_from_the_project_not_from_cargo() {
        let d = project(&["package.json"]);
        let wf = template(d.path(), "test-until-green").unwrap();
        assert_eq!(wf.steps[0].check.as_deref(), Some("npm test"));
        assert!(wf.allowed_tools.iter().any(|t| t == "Bash(npm test:*)"));
        assert!(!wf.allowed_tools.iter().any(|t| t.contains("cargo")));
        assert!(wf.steps[0].on_fail.as_deref().is_some_and(|f| f.contains("{{check_output}}")));
        assert!(wf.steps[0].prompt.contains("{{past_runs}}"));
        assert!(template(d.path(), "fix-lint").is_some());
        let py = project(&["pyproject.toml"]);
        assert!(template(py.path(), "fix-lint").is_none(), "no default linter, so no lint template");
    }

    #[test]
    fn an_unknown_folder_gets_only_the_command_free_templates() {
        let d = project(&[]);
        let names = names_for(d.path());
        assert_eq!(names, ["review-diff", "claude-md-audit"]);
        assert_eq!(detect(d.path()), None);
    }

    #[test]
    fn rebuild_and_fix_is_offered_only_in_ccxs_own_source() {
        let other = project(&["Cargo.toml"]);
        assert!(template(other.path(), "rebuild-and-fix").is_none());
        let d = project(&["Cargo.toml"]);
        std::fs::create_dir_all(d.path().join("crates/ccx-app")).unwrap();
        std::fs::write(d.path().join("crates/ccx-app/Cargo.toml"), "").unwrap();
        let wf = template(d.path(), "rebuild-and-fix").expect("offered");
        assert!(wf.is_manual());
        assert!(wf.steps[0].check_first);
        assert_eq!(wf.steps[0].check.as_deref(), Some(CHECK_REBUILD_CCX));
        assert!(wf.steps[0].prompt.contains("{{check_output}}"));
    }

    #[test]
    fn allowed_tools_stay_narrow() {
        for files in [&["Cargo.toml"][..], &["package.json"], &["go.mod"], &["pyproject.toml"], &["app.csproj"]] {
            let d = project(files);
            for (name, text) in templates_for(d.path()) {
                let wf = Workflow::parse(&text).unwrap();
                for t in &wf.allowed_tools {
                    assert!(crate::retro::allow_rule_ok(t) || t.starts_with("Edit"), "{name}: {t}");
                }
            }
        }
    }
}
