//! What the `claude` CLI picks for model and effort when ccx passes no `--model` / `--effort`, so the composer chips
//! can say "Default · Opus 5.5" instead of an ambiguous "Default".
//!
//! Precedence follows the Claude Code docs (model-config, settings):
//! - model: `ANTHROPIC_MODEL`, then `model` in settings (project local, project, user), then `ANTHROPIC_DEFAULT_MODEL`.
//!   Otherwise the account default, which only the running CLI knows (its `init` message reports it).
//! - effort: `CLAUDE_CODE_EFFORT_LEVEL` (beats even `--effort`), then the level saved for the model in user
//!   `modelSettings`, then `effortLevel` in settings (the user file's top-level key is ignored for the 5.x models),
//!   then the model's own default.
//! Managed (enterprise) settings are not read.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// Environment the CLI would see: ccx's extra variables first (they override the process environment at spawn).
pub struct Env<'a> {
    pub extra: &'a [(String, String)],
}

impl Env<'_> {
    fn get(&self, k: &str) -> Option<String> {
        self.extra.iter().rev().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone()).or_else(|| std::env::var(k).ok()).filter(|v| !v.trim().is_empty())
    }
}

/// Settings files that apply in `cwd`, highest precedence first: (is the user file, parsed JSON).
fn settings(cwd: &Path) -> Vec<(bool, Value)> {
    let read = |p: PathBuf| std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let mut out = Vec::new();
    for name in ["settings.local.json", "settings.json"] {
        if let Some(v) = read(cwd.join(".claude").join(name)) {
            out.push((false, v));
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        if let Some(v) = read(PathBuf::from(home).join(".claude").join("settings.json")) {
            out.push((true, v));
        }
    }
    out
}

/// What the CLI resolves for model and effort when ccx leaves them unset.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CliDefaults {
    /// Model from env or settings (None: the account default, known once the CLI reports it).
    pub model: Option<String>,
    /// `CLAUDE_CODE_EFFORT_LEVEL`, which overrides any `--effort`.
    pub effort_env: Option<String>,
    files: Vec<(bool, Value)>,
}

impl CliDefaults {
    pub fn load(cwd: &Path, env: &Env) -> CliDefaults {
        let files = settings(cwd);
        let from_files = files.iter().find_map(|(_, v)| v.get("model").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_owned));
        let model = env.get("ANTHROPIC_MODEL").or(from_files).or_else(|| env.get("ANTHROPIC_DEFAULT_MODEL"));
        CliDefaults { model, effort_env: env.get("CLAUDE_CODE_EFFORT_LEVEL").map(|s| s.trim().to_lowercase()), files }
    }

    /// Effort the CLI uses for `model` without `--effort` (None when the model is not known yet).
    pub fn effort(&self, model: Option<&str>) -> Option<String> {
        if let Some(e) = &self.effort_env {
            return Some(e.clone());
        }
        let model = model?;
        let base = model.split('[').next().unwrap_or(model);
        let saved = self.files.iter().filter(|(user, _)| *user).find_map(|(_, v)| {
            let m = v.get("modelSettings")?.as_object()?;
            [model, base].iter().find_map(|k| m.get(*k)).and_then(|s| s.get("effortLevel")).and_then(Value::as_str).map(str::to_owned)
        });
        let top = self.files.iter().filter(|(user, _)| !user || !is_5x(base)).find_map(|(_, v)| v.get("effortLevel").and_then(Value::as_str).map(str::to_owned));
        saved.or(top).or_else(|| default_effort(base).map(str::to_owned))
    }
}

/// Current-generation models, whose top-level `effortLevel` in user settings the CLI ignores.
fn is_5x(model: &str) -> bool {
    let m = model.strip_prefix("claude-").unwrap_or(model);
    ["fable", "opus", "sonnet", "haiku"].iter().any(|f| {
        m == *f || m.strip_prefix(f).and_then(|r| r.strip_prefix("-5")).is_some_and(|r| r.is_empty() || r.starts_with('-'))
    })
}

/// The model's own default effort (Claude Code docs, "Adjust effort level"). Aliases follow the newest version.
pub fn default_effort(model: &str) -> Option<&'static str> {
    let m = model.split('[').next().unwrap_or(model);
    if m == "default" {
        None
    } else if is_5x(m) {
        Some("medium")
    } else if m.contains("opus-4-7") {
        Some("xhigh")
    } else {
        Some("high")
    }
}

/// "claude-opus-5-5[1m]" -> "Opus 5.5 (1M)", "sonnet" -> "Sonnet · latest"; anything else is shown as is.
pub fn model_name(id: &str) -> String {
    let (base, one_m) = match id.split_once('[') {
        Some((b, rest)) => (b, rest.eq_ignore_ascii_case("1m]")),
        None => (id, false),
    };
    let cap = |s: &str| s.get(..1).map(|c| c.to_uppercase() + &s[1..]).unwrap_or_default();
    let name = if let Some(rest) = base.strip_prefix("claude-") {
        // family-major-minor, possibly with a date suffix: claude-sonnet-4-5-20250929
        let parts: Vec<&str> = rest.split('-').collect();
        match parts.as_slice() {
            [fam, maj, min, ..] if maj.chars().all(|c| c.is_ascii_digit()) && min.len() <= 2 && min.chars().all(|c| c.is_ascii_digit()) => format!("{} {maj}.{min}", cap(fam)),
            [fam, maj, ..] if maj.chars().all(|c| c.is_ascii_digit()) => format!("{} {maj}", cap(fam)),
            _ => base.to_owned(),
        }
    } else if ["fable", "opus", "sonnet", "haiku"].contains(&base) {
        format!("{} · latest", cap(base))
    } else {
        base.to_owned()
    };
    if one_m { format!("{name} (1M)") } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_defaults() {
        assert_eq!(model_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_name("claude-fable-5-2[1m]"), "Fable 5.2 (1M)");
        assert_eq!(model_name("claude-sonnet-4-5-20250929"), "Sonnet 4.5");
        assert_eq!(model_name("sonnet"), "Sonnet · latest");
        assert_eq!(model_name("claude-opus-5-6"), "Opus 5.6");
        assert_eq!(default_effort("claude-opus-5-5"), Some("medium"));
        assert_eq!(default_effort("claude-opus-5-6"), Some("medium"));
        assert_eq!(default_effort("claude-sonnet-5-6[1m]"), Some("medium"));
        assert_eq!(default_effort("claude-opus-4-7"), Some("xhigh"));
        assert_eq!(default_effort("claude-opus-4-5"), Some("high"));
        assert_eq!(default_effort("default"), None);
    }

    #[test]
    fn effort_precedence() {
        let user = serde_json::json!({"effortLevel": "low", "modelSettings": {"claude-opus-4-5": {"effortLevel": "max"}}});
        let proj = serde_json::json!({"effortLevel": "high"});
        let d = CliDefaults { model: None, effort_env: None, files: vec![(true, user.clone())] };
        // The user file's top-level key is ignored for 5.x; a per-model saved level wins.
        assert_eq!(d.effort(Some("claude-sonnet-5-5")).as_deref(), Some("medium"));
        assert_eq!(d.effort(Some("claude-haiku-4-5")).as_deref(), Some("low"));
        assert_eq!(d.effort(Some("claude-opus-4-5")).as_deref(), Some("max"));
        assert_eq!(d.effort(None), None);
        let d = CliDefaults { model: None, effort_env: None, files: vec![(false, proj), (true, user)] };
        assert_eq!(d.effort(Some("claude-sonnet-5-5")).as_deref(), Some("high"));
        let d = CliDefaults { model: None, effort_env: Some("xhigh".into()), files: vec![] };
        assert_eq!(d.effort(None).as_deref(), Some("xhigh"));
    }
}
