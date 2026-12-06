//! What Claude is told about ccx itself, so "make my theme pink" and "add X, then hot reload ccx" just work.
//!
//! No MCP tool (its schema would cost tokens on every turn): two short paragraphs in the system prompt, cached with
//! the rest, and plain files that ccx watches (`theme.json`, `reload`). Off with Settings > Appearance > "Claude can
//! restyle ccx".

use std::path::Path;

/// The identity and theme paragraph. `{theme}` and `{settings}` are the files' full paths.
const THEME: &str = "# Running inside ccx
You run inside the ccx desktop client (not the terminal CLI). Only \"ccx\" (\"my ccx theme\") means it, never the user's project.
- Theme: write JSON to {theme}; applies live. Colours \"#rrggbb\" or a name; `accent` alone suffices; also bg, panel, sidebar, surface, border, text, dim, link, user_bg, code_bg; per-mode under \"dark\"/\"light\". Delete to reset. Edit, don't overwrite.
- Other settings (zoom, ui_font, code_font, density compact|normal|roomy, corner_radius 0-200, animations, width, fps, tray, model...): edit {settings}; applies live. Valid JSON, only the asked keys.
";

/// The rebuild paragraph. `{root}` is ccx's source folder, `{reload}` the request file.
const RELOAD: &str = "- ccx source: {root} (docs/08-settings-and-features.md). To make source edits live (\"hot reload ccx\"), create the empty file {reload} (PowerShell: ni -Force '{reload}'); ccx rebuilds after your turn and reports compile errors.
";

/// Fills the path placeholders of [`THEME`].
fn theme_text(theme: &Path, settings: &Path) -> String {
    THEME.replace("{theme}", &theme.display().to_string()).replace("{settings}", &settings.display().to_string())
}

/// The text appended to Claude's system prompt, or `None` when both parts are off.
pub fn system_prompt(efficiency: bool, terse: bool, customize: bool) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if efficiency {
        parts.push(crate::efficiency::PROMPT.to_owned());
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
        // Rides along with every API call (cached): keep it near 250 tokens.
        assert!(s.len() < 1100, "{} bytes", s.len());
        assert!(s.contains("theme.json") && s.contains(r"ccx\reload") && !s.contains("{theme}") && !s.contains("{root}") && !s.contains("{reload}") && !s.contains("{settings}") && s.contains("inside ccx") && s.contains("settings.json"));
    }

    #[test]
    fn both_parts_can_be_off() {
        assert!(system_prompt(false, false, false).is_none());
        assert_eq!(system_prompt(true, false, false).as_deref(), Some(crate::efficiency::PROMPT));
    }
}
