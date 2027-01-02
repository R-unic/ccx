//! What Claude is told about ccx itself, so "make my theme pink" and "add X, then hot reload ccx" just work.
//!
//! No MCP tool (its schema would cost tokens on every turn): two short paragraphs in the system prompt, cached with
//! the rest, and plain files that ccx watches (`theme.json`, `reload`). Off with Settings > Appearance > "Claude can
//! restyle ccx".

use ccx_session::Agent;
use std::path::Path;

/// The identity and theme paragraph. `{theme}` and `{settings}` are the files' full paths.
const THEME: &str = "# Running inside ccx
You run inside the ccx desktop client (not the terminal CLI). Only \"ccx\" (\"my ccx theme\") means it, never the user's project.
- Theme: write JSON to {theme}; applies live. Colours \"#rrggbb\" or a name; `accent` alone suffices; also bg, panel, sidebar, surface, border, text, dim, link, user_bg, code_bg; per-mode under \"dark\"/\"light\". Delete to reset. Edit, don't overwrite.
- Other settings (zoom, ui_font, code_font, density compact|normal|roomy, corner_radius 0-200, animations, width, fps, tray, model...): edit {settings}; applies live. Valid JSON, only the asked keys.
";

/// The rebuild paragraph. `{root}` is ccx's source folder, `{reload}` the request file.
const RELOAD: &str = "- ccx source: {root} (docs/settings.md). To make source edits live (\"hot reload ccx\"), create the empty file {reload} (PowerShell: ni -Force '{reload}'); ccx rebuilds after your turn and reports compile errors.
";

/// How to ask for a follow-up session (`handoff::next_task` reads the block).
const NEXT: &str = "- Follow-up session: only when the user asks you to hand off, or to do a task in a new session or on another account when you are done, end your final reply with that task between a ````ccx-next line and a ```` line, nothing after it. If they name an account for it, open with ````ccx-next account=<its number or email, as they said it>. Make it self-contained (goal, files, constraints, any later hand-off asked for). ccx starts it; don't do that task yourself.
";

/// Fills the path placeholders of [`THEME`].
fn theme_text(theme: &Path, settings: &Path) -> String {
    THEME.replace("{theme}", &theme.display().to_string()).replace("{settings}", &settings.display().to_string())
}

/// Added whenever the global `rtk` hook is installed. rtk leaves commands that already start with `rtk` alone, so
/// auto mode checks exactly what runs instead of a command the hook rewrites afterwards. Added in every mode, not only
/// auto, so switching to auto mode mid-session needs no restart.
pub const RTK: &str = "# rtk
An rtk hook rewrites Bash commands. Write the rtk form yourself so what runs is what was checked (auto mode can refuse a rewritten call and the calls sent with it): `rtk read <file>` (not cat/head/tail), `rtk ls`, `rtk git ...`; for full unfiltered output, `rtk proxy <cmd>`. Search with the Grep tool: it is faster than `rtk grep`, which garbles quotes and escaped brackets (in a pipe: `\\grep`).
";

/// Added when "Merge separate copies" is on, so Claude does not tell the user a worktree was left unmerged.
pub const AUTO_MERGE: &str = "# Worktree merge
ccx merges a session worktree's commits into the main checkout itself after each turn. Commit your work there; don't merge into master, and don't say it is unmerged.
";

/// ChatGPT sessions only, for two stumbles seen live (docs/findings/m15-chatgpt-2026-12-21.md). Codex's sandbox runs commands
/// with `.git` read-only: an approved `git commit` still failed there, and in "Ask before running" the model gave up after it.
/// Asked for up front, the approval covers it. And it joined commands with `&&`, which Windows PowerShell rejects.
pub const CODEX_SHELL: &str = "# Shell
- Commands run in a sandbox that keeps `.git` read-only. Run a command that writes it (`git add`, `git commit`, `ccx commit-mine`...) with escalated permissions on the first call, with a one-line justification. If the user declines, stop and say so.
- Join commands with `;`: Windows PowerShell rejects `&&` and `||`.
";

/// The text appended to the agent's system prompt, or `None` when every part is off. `rtk`: the global rtk hook is on.
/// Lines the user took from what several of their projects learnt, as a prompt addition. Ones `claude_md` (the
/// session's project) already says are not sent twice.
pub fn learned(lines: &[String], claude_md: Option<&str>) -> Option<String> {
    let new: String = lines
        .iter()
        .map(|l| l.trim().trim_start_matches("- "))
        .filter(|l| !l.is_empty() && !claude_md.is_some_and(|md| ccx_workflow::inbox::already_in_claude_md(md, l)))
        .map(|l| format!("- {l}\n"))
        .collect();
    (!new.is_empty()).then(|| format!("Lessons from this user's other projects. They apply unless this project says otherwise:\n{new}"))
}

pub fn system_prompt(agent: Agent, efficiency: bool, terse: bool, customize: bool, rtk: bool, custom: &str) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if rtk {
        parts.push(RTK.to_owned());
    }
    if agent == Agent::Codex {
        parts.push(CODEX_SHELL.to_owned());
    }
    if efficiency {
        parts.push(crate::efficiency::prompt(agent));
    }
    if terse {
        parts.push(crate::efficiency::TERSE.to_owned());
    }
    if customize {
        if let Some(t) = crate::theme_file::path() {
            let settings = crate::settings::Settings::path().unwrap_or_else(|| t.clone());
            let mut s = theme_text(&t, &settings);
            let reload = crate::hot::reload_request_path();
            if let (Some(root), Some(r)) = (crate::hot::workspace_root(), reload) {
                s.push_str(&RELOAD.replace("{root}", &root.display().to_string()).replace("{reload}", &r.display().to_string()));
            }
            s.push_str(NEXT);
            parts.push(s);
        }
    }
    // Last, so the user's own instructions win over ccx's defaults.
    if !custom.trim().is_empty() {
        parts.push(custom.trim().to_owned());
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// Only used by tests that want a path-independent look at the wording.
#[cfg(test)]
fn render(theme: &Path, root: &Path, reload: &Path) -> String {
    theme_text(theme, &theme.with_file_name("settings.json")) + &RELOAD.replace("{root}", &root.display().to_string()).replace("{reload}", &reload.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learnt_lines_are_sent_unless_the_project_says_them() {
        let lines = vec!["- Read a file before editing it.".to_owned(), "Pass test flags after `--`.".to_owned()];
        let all = learned(&lines, None).unwrap();
        assert!(all.ends_with("- Read a file before editing it.\n- Pass test flags after `--`.\n"), "{all}");
        let some = learned(&lines, Some("## Rules\n- Read a file before editing it.\n")).unwrap();
        assert!(!some.contains("Read a file") && some.contains("test flags"), "{some}");
        assert_eq!(learned(&[], None), None);
    }

    #[test]
    fn stays_small_and_names_the_files() {
        let s = render(Path::new(r"C:\Users\x\AppData\Roaming\ccx\theme.json"), Path::new(r"C:\dev\ccx"), Path::new(r"C:\Users\x\AppData\Roaming\ccx\reload"));
        // Rides along with every API call (cached): keep it near 250 tokens.
        assert!(s.len() < 1100, "{} bytes", s.len());
        assert!(s.contains("theme.json") && s.contains(r"ccx\reload") && !s.contains("{theme}") && !s.contains("{root}") && !s.contains("{reload}") && !s.contains("{settings}") && s.contains("inside ccx") && s.contains("settings.json"));
    }

    #[test]
    fn the_follow_up_line_is_short() {
        // Rides along with every API call (cached).
        assert!(NEXT.len() < 520 && NEXT.contains("````ccx-next account="), "{} bytes", NEXT.len());
    }

    #[test]
    fn both_parts_can_be_off() {
        assert!(system_prompt(Agent::Claude, false, false, false, false, "").is_none());
        assert_eq!(system_prompt(Agent::Claude, true, false, false, false, "").as_deref(), Some(crate::efficiency::PROMPT));
    }

    #[test]
    fn only_chatgpt_hears_about_its_sandbox() {
        assert_eq!(system_prompt(Agent::Codex, false, false, false, false, "").as_deref(), Some(CODEX_SHELL));
        assert!(!system_prompt(Agent::Claude, true, true, false, true, "").unwrap().contains("sandbox"));
        assert!(CODEX_SHELL.len() < 400, "rides along with every call: {} bytes", CODEX_SHELL.len());
    }

    #[test]
    fn custom_text_goes_last() {
        assert_eq!(system_prompt(Agent::Claude, false, false, false, false, "  Be brief. ").as_deref(), Some("Be brief."));
        assert!(system_prompt(Agent::Claude, true, false, false, false, "Be brief.").unwrap().ends_with("Be brief."));
        assert!(system_prompt(Agent::Claude, false, false, false, false, "  \n").is_none());
    }

    #[test]
    fn the_merge_note_is_short() {
        assert!(AUTO_MERGE.contains("merges") && AUTO_MERGE.len() < 260, "{} bytes", AUTO_MERGE.len());
    }

    #[test]
    fn rtk_line_only_with_the_hook() {
        assert_eq!(system_prompt(Agent::Claude, false, false, false, true, "").as_deref(), Some(RTK));
        assert!(!system_prompt(Agent::Claude, true, true, false, false, "").unwrap().contains("rtk"));
        for w in ["rtk read", "the Grep tool", "`\\grep`", "rtk ls", "rtk git", "rtk proxy"] {
            assert!(RTK.contains(w), "{w}");
        }
        // Rides along with every API call (cached): keep it short.
        assert!(RTK.len() < 420, "{} bytes", RTK.len());
    }
}
