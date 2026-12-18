//! Workflow files: one TOML file per workflow, in `%APPDATA%\ccx\workflows\` (global) or `<repo>\.ccx\workflows\`
//! (per project). Format in `docs/design/automation.md` (W5).
//!
//! Parsing is strict (`deny_unknown_fields`) so a typo in a key is an error rather than a silently ignored setting.
//! A bad file never stops the others from loading: [`load_dir`] returns one result per file.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Most iterations a goal loop may ask for. A loop that has not converged in 10 rounds needs a person.
pub const MAX_ITERATIONS_CAP: u8 = 10;
/// Iterations when a step has a `check` but no `max_iterations` (same as `hot.rs` `MAX_AUTO_FIXES`).
pub const DEFAULT_ITERATIONS: u8 = 3;
/// Default timeout for a check command.
pub const DEFAULT_CHECK_TIMEOUT_SECS: u32 = 600;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// Folder the job runs in. `"."` = the repo a project workflow lives in. Global workflows need an absolute path.
    #[serde(default = "dot")]
    pub env: String,
    #[serde(default)]
    pub model: Option<String>,
    /// The agent that runs the job: `"claude"` or `"codex"`. Unset = the `workflow_agent` setting. A Codex run ignores
    /// `model` (Claude's names) and `allowed_tools` (Claude's rules).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    /// Passed as `--allowedTools`. Nothing else is pre-approved; other tools still ask.
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub trigger: Trigger,
    #[serde(default)]
    pub budget: Budget,
    /// Run in a throwaway git worktree (needs X2c; refused until then).
    #[serde(default)]
    pub worktree: bool,
    /// Run a schedule that was missed while ccx was closed once on start.
    #[serde(default)]
    pub catch_up: bool,
    #[serde(rename = "step")]
    pub steps: Vec<Step>,
}

fn dot() -> String {
    ".".into()
}

/// The modes a workflow may use. `bypassPermissions` is deliberately not a variant (hard rule 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum PermissionMode {
    #[default]
    #[serde(rename = "default")]
    Default,
    #[serde(rename = "acceptEdits")]
    AcceptEdits,
    #[serde(rename = "plan")]
    Plan,
}

impl PermissionMode {
    /// The value for `--permission-mode`.
    pub fn cli(self) -> &'static str {
        match self {
            PermissionMode::Default => "default",
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::Plan => "plan",
        }
    }
}

impl<'de> Deserialize<'de> for PermissionMode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        match s.as_str() {
            "default" => Ok(PermissionMode::Default),
            "acceptEdits" => Ok(PermissionMode::AcceptEdits),
            "plan" => Ok(PermissionMode::Plan),
            "bypassPermissions" | "dontAsk" => Err(serde::de::Error::custom(format!(
                "permission_mode `{s}` is not allowed in a workflow: permissions stay interactive (list safe tools in allowed_tools instead)"
            ))),
            _ => Err(serde::de::Error::custom(format!("unknown permission_mode `{s}` (use default, acceptEdits or plan)"))),
        }
    }
}

/// When a workflow starts. Exactly one of the fields is set; an empty table means manual.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Trigger {
    #[serde(default)]
    pub manual: bool,
    /// Five-field cron expression, local time. Evaluated in W5.P1.
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub on: Option<Event>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    SessionEnd,
    TurnEnd,
    GitCommit,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    #[serde(default)]
    pub max_turns: Option<u32>,
    #[serde(default)]
    pub max_minutes: Option<u32>,
    /// Stop before a step when the active account's 5-hour usage is over this percentage (read-only, never switches).
    #[serde(default)]
    pub stop_if_5h_usage_over: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub prompt: String,
    /// Shell command run after the step (`cmd /c`); exit 0 = done, otherwise its output goes back to Claude.
    #[serde(default)]
    pub check: Option<String>,
    #[serde(default)]
    pub max_iterations: Option<u8>,
    #[serde(default)]
    pub check_timeout_secs: Option<u32>,
    /// Sent once when the check still fails after its last round (instead of just stopping): write down what is
    /// stuck, so the next run starts from it. The run still ends as `CheckFailed`.
    #[serde(default)]
    pub on_fail: Option<String>,
    /// Run the check before the first turn: if it already passes, the step costs no turn at all; if it fails, the
    /// prompt is sent with `{{check_output}}` filled in (the hot-reload loop: build first, ask Claude only on errors).
    #[serde(default)]
    pub check_first: bool,
}

impl Step {
    /// Total turns this step may take: the first try plus fix rounds. 1 without a check.
    pub fn iterations(&self) -> u8 {
        if self.check.is_none() {
            1
        } else {
            self.max_iterations.unwrap_or(DEFAULT_ITERATIONS)
        }
    }
    pub fn check_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.check_timeout_secs.unwrap_or(DEFAULT_CHECK_TIMEOUT_SECS).into())
    }
}

/// Where a workflow file came from, which decides what `env = "."` means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Global,
    /// The repo root (the folder holding `.ccx\workflows\`).
    Project(PathBuf),
}

impl Source {
    /// From a workflow file's path: `<repo>\.ccx\workflows\x.toml` is a project file, anything else global.
    pub fn of_file(file: &Path) -> Source {
        let dir = file.parent();
        let ccx = dir.and_then(Path::parent);
        match (dir.and_then(Path::file_name), ccx.and_then(Path::file_name), ccx.and_then(Path::parent)) {
            (Some(w), Some(c), Some(repo)) if w == "workflows" && c == ".ccx" => Source::Project(repo.to_path_buf()),
            _ => Source::Global,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoadError {
    pub file: PathBuf,
    pub message: String,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.file.display(), self.message)
    }
}

impl std::error::Error for LoadError {}

impl Workflow {
    /// Parse and validate one workflow file's text.
    pub fn parse(text: &str) -> Result<Workflow, String> {
        let wf: Workflow = toml::from_str(text).map_err(|e| e.message().to_owned())?;
        wf.validate()?;
        Ok(wf)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || !self.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(format!("name `{}` must be non-empty and use only letters, digits, `-` and `_`", self.name));
        }
        if self.steps.is_empty() {
            return Err("a workflow needs at least one [[step]]".into());
        }
        if let Some(a) = &self.agent {
            if !["claude", "codex"].contains(&a.trim().to_ascii_lowercase().as_str()) {
                return Err(format!("agent `{a}` must be \"claude\" or \"codex\""));
            }
        }
        for (i, s) in self.steps.iter().enumerate() {
            let n = i + 1;
            if s.prompt.trim().is_empty() {
                return Err(format!("step {n}: prompt is empty"));
            }
            if let Some(c) = &s.check {
                if c.trim().is_empty() {
                    return Err(format!("step {n}: check is empty (remove it for a step without a check)"));
                }
            } else if s.max_iterations.is_some() {
                return Err(format!("step {n}: max_iterations needs a check"));
            }
            if let Some(m) = s.max_iterations {
                if m == 0 || m > MAX_ITERATIONS_CAP {
                    return Err(format!("step {n}: max_iterations must be 1..={MAX_ITERATIONS_CAP}"));
                }
            }
            if s.check_first && s.check.is_none() {
                return Err(format!("step {n}: check_first needs a check"));
            }
            if let Some(f) = &s.on_fail {
                if s.check.is_none() {
                    return Err(format!("step {n}: on_fail needs a check"));
                }
                if f.trim().is_empty() {
                    return Err(format!("step {n}: on_fail is empty"));
                }
            }
            if s.check_timeout_secs == Some(0) {
                return Err(format!("step {n}: check_timeout_secs must be above 0"));
            }
        }
        let t = &self.trigger;
        let set = t.manual as u8 + t.schedule.is_some() as u8 + t.on.is_some() as u8;
        if set > 1 {
            return Err("trigger: set only one of manual, schedule, on".into());
        }
        if let Some(s) = &t.schedule {
            if s.split_whitespace().count() != 5 {
                return Err(format!("trigger.schedule `{s}` must be a five-field cron expression (min hour day month weekday)"));
            }
            crate::cron::Cron::parse(s).map_err(|e| format!("trigger.schedule `{s}`: {e}"))?;
        }
        if let Some(p) = self.budget.stop_if_5h_usage_over {
            if p == 0 || p > 100 {
                return Err("budget.stop_if_5h_usage_over must be 1..=100".into());
            }
        }
        if self.budget.max_turns == Some(0) || self.budget.max_minutes == Some(0) {
            return Err("budget: max_turns and max_minutes must be above 0".into());
        }
        if self.allowed_tools.iter().any(|t| t.trim().is_empty()) {
            return Err("allowed_tools has an empty entry".into());
        }
        Ok(())
    }

    /// The folder the job runs in, for a file from `source`.
    pub fn resolve_env(&self, source: &Source) -> Result<PathBuf, String> {
        let p = Path::new(&self.env);
        if p.is_absolute() {
            return Ok(p.to_path_buf());
        }
        match source {
            Source::Project(repo) => Ok(if self.env == "." { repo.clone() } else { repo.join(p) }),
            Source::Global => Err(format!("env `{}`: a global workflow needs an absolute folder", self.env)),
        }
    }

    /// Effective trigger: an empty `trigger` table means manual.
    pub fn is_manual(&self) -> bool {
        self.trigger.manual || (self.trigger.schedule.is_none() && self.trigger.on.is_none())
    }
}

/// Every `*.toml` in `dir`, sorted by file name, parsed and validated, with its source and running folder.
/// A missing folder is empty. Duplicate names: the first file wins, later ones are errors.
pub fn load_dir(dir: &Path) -> Vec<Result<(PathBuf, Workflow), LoadError>> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> =
        rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "toml")).collect();
    files.sort();
    let mut seen = std::collections::HashSet::new();
    files
        .into_iter()
        .map(|file| {
            let err = |message: String| LoadError { file: file.clone(), message };
            let text = std::fs::read_to_string(&file).map_err(|e| err(e.to_string()))?;
            let wf = Workflow::parse(&text).map_err(err)?;
            wf.resolve_env(&Source::of_file(&file)).map_err(err)?;
            if !seen.insert(wf.name.clone()) {
                return Err(err(format!("another workflow is already named `{}`", wf.name)));
            }
            Ok((file, wf))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"
name = "fix-failing-tests"
env = "."
model = "sonnet"
permission_mode = "default"
allowed_tools = ["Read", "Grep", "Edit", "Bash(cargo test:*)"]
trigger = { manual = true }
budget = { max_turns = 8, max_minutes = 30, stop_if_5h_usage_over = 80 }

[[step]]
prompt = "Run `cargo test --workspace`. If anything fails, fix it."
check = "cargo test --workspace"
max_iterations = 3

[[step]]
prompt = "Summarise what you changed in five bullets."
"#;

    #[test]
    fn parses_the_documented_example() {
        let wf = Workflow::parse(FULL).unwrap();
        assert_eq!(wf.name, "fix-failing-tests");
        assert_eq!(wf.steps.len(), 2);
        assert_eq!(wf.steps[0].iterations(), 3);
        assert_eq!(wf.steps[1].iterations(), 1);
        assert_eq!(wf.budget.max_turns, Some(8));
        assert_eq!(wf.permission_mode.cli(), "default");
        assert!(wf.is_manual());
    }

    #[test]
    fn the_agent_key_is_claude_or_codex_and_optional() {
        assert_eq!(Workflow::parse(FULL).unwrap().agent, None);
        let with = |a: &str| FULL.replacen("name = ", &format!("agent = \"{a}\"\nname = "), 1);
        assert_eq!(Workflow::parse(&with("codex")).unwrap().agent.as_deref(), Some("codex"));
        assert!(Workflow::parse(&with("gemini")).unwrap_err().contains("agent"));
    }

    #[test]
    fn never_accepts_bypass_permissions() {
        let t = FULL.replace("permission_mode = \"default\"", "permission_mode = \"bypassPermissions\"");
        let e = Workflow::parse(&t).unwrap_err();
        assert!(e.contains("not allowed"), "{e}");
    }

    #[test]
    fn rejects_typos_and_bad_values() {
        let typo = FULL.replace("max_turns", "max_turn");
        assert!(Workflow::parse(&typo).is_err());
        assert!(Workflow::parse(&FULL.replace("max_iterations = 3", "max_iterations = 50")).unwrap_err().contains("1..="));
        assert!(Workflow::parse("name = \"x\"\nstep = []").unwrap_err().contains("at least one"));
        assert!(Workflow::parse("name = \"a b\"\n[[step]]\nprompt = \"p\"").unwrap_err().contains("name"));
        let both = FULL.replace("{ manual = true }", "{ manual = true, on = \"session_end\" }");
        assert!(Workflow::parse(&both).unwrap_err().contains("only one"));
        let cron = FULL.replace("{ manual = true }", "{ schedule = \"0 9 *\" }");
        assert!(Workflow::parse(&cron).unwrap_err().contains("five-field"));
        let iters = "name = \"x\"\n[[step]]\nprompt = \"p\"\nmax_iterations = 2";
        assert!(Workflow::parse(iters).unwrap_err().contains("needs a check"));
    }

    #[test]
    fn env_resolution_depends_on_where_the_file_lives() {
        let f = Path::new(r"C:\code\repo\.ccx\workflows\a.toml");
        assert_eq!(Source::of_file(f), Source::Project(PathBuf::from(r"C:\code\repo")));
        assert_eq!(Source::of_file(Path::new(r"C:\Users\u\AppData\Roaming\ccx\workflows\a.toml")), Source::Global);
        let wf = Workflow::parse(FULL).unwrap();
        assert_eq!(wf.resolve_env(&Source::of_file(f)).unwrap(), PathBuf::from(r"C:\code\repo"));
        assert!(wf.resolve_env(&Source::Global).is_err());
    }

    #[test]
    fn load_dir_reports_bad_files_without_dropping_good_ones() {
        let d = tempfile::tempdir().unwrap();
        let wf = d.path().join(".ccx").join("workflows");
        std::fs::create_dir_all(&wf).unwrap();
        std::fs::write(wf.join("a.toml"), FULL).unwrap();
        std::fs::write(wf.join("b.toml"), "name = ").unwrap();
        std::fs::write(wf.join("c.toml"), FULL).unwrap(); // same name as a.toml
        std::fs::write(wf.join("notes.txt"), "ignored").unwrap();
        let r = load_dir(&wf);
        assert_eq!(r.len(), 3);
        assert!(r[0].is_ok());
        assert!(r[1].is_err());
        assert!(r[2].as_ref().unwrap_err().message.contains("already named"));
        assert!(load_dir(&d.path().join("missing")).is_empty());
    }
}
