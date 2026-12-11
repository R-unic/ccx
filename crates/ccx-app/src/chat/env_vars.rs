//! Per-environment (folder) variables: an editable `KEY=value` list kept in ccx's `state.json` and passed to every
//! `claude` process started in that folder. Order at spawn: settings.json `env`, then the folder's, then `--env`.

use super::*;

/// One `KEY=value` per line. Blank lines and lines starting with `#` are skipped; the value may be empty and may hold
/// `=`. A later duplicate key wins.
pub(crate) fn parse_env_vars(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!("Line {}: expected KEY=value", i + 1));
        };
        let k = k.trim();
        if k.is_empty() || k.chars().any(|c| c.is_whitespace() || c == '\0') {
            return Err(format!("Line {}: \"{k}\" is not a valid variable name", i + 1));
        }
        out.retain(|(x, _)| !x.eq_ignore_ascii_case(k)); // Windows names are case-insensitive
        out.push((k.to_owned(), v.trim().to_owned()));
    }
    Ok(out)
}

pub(crate) fn format_env_vars(vars: &[(String, String)]) -> String {
    vars.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n")
}

impl ChatView {
    /// The current folder's own variables.
    pub(super) fn folder_env_vars(&self) -> Vec<(String, String)> {
        self.state.env_vars(&ccx_history::Environment::from_path(&self.cwd))
    }

    /// Every extra variable for a `claude` started here: the context limit, settings.json, then the folder's, then `--env` (later wins).
    pub(super) fn spawn_env(&self) -> Vec<(String, String)> {
        self.settings.context_limit.map(|n| ("CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_owned(), n.to_string())).into_iter().chain(self.settings.env.iter().cloned()).chain(self.folder_env_vars()).chain(self.opts.env.iter().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))).collect()
    }

    pub(super) fn start_env_edit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let text = format_env_vars(&self.folder_env_vars());
        self.env_composer.update(cx, |c, cx| c.set_text(&text, cx));
        self.env_editing = Some(self.cwd.clone());
        self.env_error = None;
        w.focus(&self.env_composer.focus_handle(cx));
        cx.notify();
    }

    pub(super) fn cancel_env_edit(&mut self, cx: &mut Context<Self>) {
        self.env_editing = None;
        self.env_error = None;
        cx.notify();
    }

    /// Saves into the folder the editor was opened for, even if the view has moved to another folder since.
    pub(super) fn finish_env_edit(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(folder) = self.env_editing.clone() else { return };
        match parse_env_vars(&text) {
            Ok(vars) => {
                let env = ccx_history::Environment::from_path(&folder);
                let changed = vars != self.state.env_vars(&env);
                self.state.set_env_vars(&env, vars);
                self.save_state();
                *self.cli_defaults.borrow_mut() = None; // `ANTHROPIC_MODEL` etc. may have changed
                self.env_editing = None;
                self.env_error = None;
                if changed && folder == self.cwd && self.session.as_ref().is_some_and(|s| s.is_alive()) {
                    // The running (or pre-warmed) process was spawned with the old variables: restart it so the next
                    // message starts with the new ones (deferred while work is running, with a notice).
                    self.restart_for_settings(cx);
                    self.toast(Notice::Info("Folder variables saved. This session restarts to use them.".into()));
                }
            }
            Err(e) => self.env_error = Some(e),
        }
        cx.notify();
    }

    /// "Variables" row of the panel's Environment card: names only (values may be secrets), or the editor.
    pub(super) fn env_vars_row(&self, cx: &mut Context<Self>) -> Div {
        let head = |right: AnyElement| div().flex().items_center().justify_between().gap_2().child(div().text_color(theme::dim()).child("Variables")).child(right);
        if self.env_editing.as_ref() == Some(&self.cwd) {
            let save = ui::button("env-save", "Save", Kind::Primary).text_xs().on_click(cx.listener(|this, _, _, cx| {
                let text = this.env_composer.read(cx).text().to_owned();
                this.finish_env_edit(text, cx)
            }));
            let cancel = ui::button("env-cancel", "Cancel", Kind::Ghost).text_xs().on_click(cx.listener(|this, _, _, cx| this.cancel_env_edit(cx)));
            return div()
                .flex()
                .flex_col()
                .gap_1()
                .pt_1()
                .child(head(div().flex().gap_1().child(cancel).child(save).into_any_element()))
                .child(div().p_1p5().rounded(ui::radius(8.)).bg(theme::panel()).border_1().border_color(theme::accent()).font_family(ui::MONO).child(self.env_composer.clone()))
                .children(self.env_error.clone().map(|e| div().text_color(theme::danger()).child(e)))
                .child(div().text_color(theme::dim()).child("One KEY=value per line, # for comments. Shift+Enter adds a line, Enter saves, Esc cancels."));
        }
        let vars = self.folder_env_vars();
        let edit = ui::button("env-edit", if vars.is_empty() { "Add" } else { "Edit" }, Kind::Ghost)
            .text_xs()
            .tooltip(ui::tip("Environment variables for every session started in this folder"))
            .on_click(cx.listener(|this, _, w, cx| this.start_env_edit(w, cx)));
        let summary = if vars.is_empty() { "None".to_owned() } else { vars.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(", ") };
        div().flex().flex_col().gap_1().pt_1().child(head(edit.into_any_element())).child(div().w_full().min_w_0().child(summary))
    }
}

#[cfg(test)]
mod tests {
    use super::{format_env_vars, parse_env_vars};

    #[test]
    fn parses_lines_comments_and_duplicates() {
        let v = parse_env_vars("# note\n\nFOO=bar\n BAZ = a=b \nEMPTY=\nfoo=last\n").unwrap();
        assert_eq!(v, vec![("BAZ".into(), "a=b".into()), ("EMPTY".into(), "".into()), ("foo".into(), "last".into())]);
        assert_eq!(parse_env_vars(&format_env_vars(&v)).unwrap(), v);
    }

    #[test]
    fn rejects_bad_lines() {
        assert!(parse_env_vars("JUSTKEY").unwrap_err().starts_with("Line 1"));
        assert!(parse_env_vars("OK=1\n=value").unwrap_err().starts_with("Line 2"));
        assert!(parse_env_vars("MY KEY=1").is_err());
    }
}
