//! Built-in workflow templates. They are listed in the app's Workflows card and can be run as they are; "Copy to my
//! workflows" writes one to `%APPDATA%\ccx\workflows\` where it can be edited (a file there with the same name wins).

use crate::spec::Workflow;

/// `(name, TOML)`. Every template must parse (see the test), so a typo here cannot ship.
pub const TEMPLATES: &[(&str, &str)] = &[
    (
        "rebuild-and-fix",
        r#"name = "rebuild-and-fix"
description = "Build the project; while the build fails, have Claude fix it (the hot-reload loop, as a workflow)."
env = "."
allowed_tools = ["Read", "Grep", "Glob", "Edit", "Bash(cargo build:*)", "Bash(cargo check:*)"]
trigger = { manual = true }
budget = { max_turns = 8, max_minutes = 30 }

[[step]]
prompt = "Run `cargo build`. If it fails, fix the errors."
check = "cargo build"
max_iterations = 3
"#,
    ),
    (
        "test-until-green",
        r#"name = "test-until-green"
description = "Run the tests and fix failures until they pass. Edit `check` to your project's test command."
env = "."
allowed_tools = ["Read", "Grep", "Glob", "Edit", "Bash(cargo test:*)"]
trigger = { manual = true }
budget = { max_turns = 10, max_minutes = 45, stop_if_5h_usage_over = 85 }

[[step]]
prompt = "Run `cargo test --workspace`. If anything fails, find the cause and fix it."
check = "cargo test --workspace"
max_iterations = 4

[[step]]
prompt = "Summarise what you changed in five bullets."
"#,
    ),
    (
        "review-diff",
        r#"name = "review-diff"
description = "Review the uncommitted diff and write findings to REVIEW.md. Read-only apart from that file."
env = "."
permission_mode = "default"
allowed_tools = ["Read", "Grep", "Glob", "Bash(git diff:*)", "Bash(git status:*)", "Bash(git log:*)"]
trigger = { manual = true }
budget = { max_turns = 4, max_minutes = 15 }

[[step]]
prompt = "Review the uncommitted changes (`git diff`). List correctness bugs first, then risky or unclear code. Write the findings to REVIEW.md. Do not edit any other file."
"#,
    ),
];

/// The template called `name`, parsed.
pub fn template(name: &str) -> Option<Workflow> {
    TEMPLATES.iter().find(|(n, _)| *n == name).and_then(|(_, t)| Workflow::parse(t).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_parses_and_is_named_right() {
        for (name, text) in TEMPLATES {
            let wf = Workflow::parse(text).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(&wf.name, name);
            assert!(wf.is_manual(), "{name} must not start by itself");
        }
    }
}
