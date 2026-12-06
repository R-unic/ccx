//! What Claude is told about ccx itself, so "make my theme pink" and "add X, then hot reload ccx" just work.
//!
//! No MCP tool (its schema would cost tokens on every turn): two short paragraphs in the system prompt, cached with
//! the rest, and plain files that ccx watches (`theme.json`, `reload`). Off with Settings > Appearance > "Claude can
//! restyle ccx".

use std::path::Path;

/// The identity and theme paragraph. `{theme}` and `{settings}` are the files' full paths.
const THEME: &str = "# You are running inside ccx
ccx is the desktop app the user talks to you through (not the terminal CLI). \"My ccx\", \"the app\", \"my theme\" mean it: configure it, don't ask what it is.
- Theme (\"make my ccx theme pink\"): write JSON to {theme}; it applies within a second, no restart. Colours are \"#rrggbb\" or a name. `accent` alone is enough (the rest is derived); also bg, panel, sidebar, surface, border, text, dim, link, user_bg, code_bg. Put per-mode values under \"dark\" / \"light\". Contrast is fixed automatically; ok/warn/danger cannot change. Delete the file to reset. Edit, don't overwrite, an existing file.
- Other ccx settings (zoom, width, fps, tray, notifications, model/effort defaults...): edit {settings}; it applies live. Keep it valid JSON, change only the keys asked for.
";

/// The rebuild paragraph. `{root}` is ccx's source folder, `{reload}` the request file.
const RELOAD: &str = "- ccx's source is {root} (keys and features: docs/08-settings-and-features.md). After changing it, when the user wants it live (\"hot reload ccx\"), finish the edits and create the empty file {reload} (PowerShell: ni -Force '{reload}'). ccx rebuilds when your turn ends, restarts into this session, and sends you the compiler errors if the build fails.
";

/// Fills the path placeholders of [`THEME`].
fn theme_text(theme: &Path, settings: &Path) -> String {
    THEME.replace("{theme}", &theme.display().to_string()).replace("{settings}", &settings.display().to_string())
}

/// The text appended to Claude's system prompt, or `None` when both parts are off.
pub fn system_prompt(efficiency: bool, customize: bool) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if efficiency {
        parts.push(crate::efficiency::PROMPT.to_owned());
    }
    if customize {
        if let Some(t) = crate::theme_file::path() {
            let settings = crate::settings::Settings::path().unwrap_or_else(|| t.clone());
            let mut s = theme_text(&t, &settings);
            let reload = crate::hot::reload_request_path();
            if let (Some(root), Some(r)) = (crate::hot::workspace_root(), reload) {
                s.push_str(&RELOAD.replace("{root}", &root.display().to_string()).replace("{reload}", &r.display().to_string()));
            }
            parts.push(s);
        }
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
    fn stays_small_and_names_the_files() {
        let s = render(Path::new(r"C:\Users\x\AppData\Roaming\ccx\theme.json"), Path::new(r"C:\dev\ccx"), Path::new(r"C:\Users\x\AppData\Roaming\ccx\reload"));
        // Rides along with every API call (cached): keep it near 400 tokens.
        assert!(s.len() < 2000, "{} bytes", s.len());
        assert!(s.contains("theme.json") && s.contains(r"ccx\reload") && !s.contains("{theme}") && !s.contains("{root}") && !s.contains("{reload}") && !s.contains("{settings}") && s.contains("running inside ccx") && s.contains("settings.json"));
    }

    #[test]
    fn both_parts_can_be_off() {
        assert!(system_prompt(false, false).is_none());
        assert_eq!(system_prompt(true, false).as_deref(), Some(crate::efficiency::PROMPT));
    }
}
