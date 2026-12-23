//! X1 prompt library glue: choosing a prompt from the `/` menu (or Ctrl+Shift+P) expands it into the composer so the
//! user can edit before sending. Built-in variables are filled in; any other `{{name}}` stays in the text for the user to
//! overwrite. A prompt with `---` step separators puts its first step in the composer and queues the others, which send
//! one by one as each turn ends cleanly (the normal queue rules: an error, interrupt or limit pauses them).

use super::*;
use crate::prompts;

/// Diff text a `{{git_diff}}` may pull in.
const DIFF_MAX: usize = 12 * 1024;

impl ChatView {
    /// Ctrl+Shift+P: focus the message box and open the `/` menu (prompts are listed first).
    pub(super) fn open_prompts(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        w.focus(&self.composer.focus_handle(cx));
        if self.composer.read(cx).text().trim().is_empty() {
            self.composer.update(cx, |c, cx| c.apply_edit("/", 1, cx));
        }
    }

    /// Value of a built-in variable, or `None` when the name is not one (it then stays for the user to fill in).
    fn prompt_variable(&self, name: &str, cx: &mut Context<Self>) -> Option<String> {
        match name {
            "branch" => Some(self.git.status.as_ref().and_then(|s| s.branch.clone().or_else(|| s.oid.clone())).unwrap_or_else(|| "(no git branch)".into())),
            "env" => Some(self.cwd.file_name().map_or_else(|| self.cwd.display().to_string(), |n| n.to_string_lossy().into_owned())),
            "clipboard" => Some(cx.read_from_clipboard().and_then(|i| i.text()).unwrap_or_default()),
            "git_status" => Some(match &self.git.status {
                None => "(not a git repository)".into(),
                Some(s) if s.entries.is_empty() => "clean".into(),
                Some(s) => s.entries.iter().map(|e| if e.is_untracked() { format!("?? {}", e.path) } else { format!("M {}", e.path) }).collect::<Vec<_>>().join("\n"),
            }),
            "git_diff" => {
                let files: Vec<String> = self.git.status.as_ref().map(|s| s.entries.iter().map(|e| e.path.clone()).collect()).unwrap_or_default();
                let root = self.git.root.clone().unwrap_or_else(|| self.cwd.clone());
                Some(if files.is_empty() { "(no changes)".into() } else { ccx_git::diff_for_draft(&root, &files, DIFF_MAX) })
            }
            _ => None,
        }
    }

    /// Insert from the Prompts page: at the cursor, as if `/` had been typed there.
    pub(super) fn insert_prompt_at_cursor(&mut self, name: &str, cx: &mut Context<Self>) {
        let start = self.composer.read(cx).cursor_index();
        self.insert_prompt(name, &menu::Trigger { kind: menu::Kind::Slash, start, query: String::new() }, cx);
        self.prompts_open = false;
        cx.notify();
    }

    pub(super) fn insert_prompt(&mut self, name: &str, trigger: &menu::Trigger, cx: &mut Context<Self>) {
        let Some(p) = self.prompts.iter().find(|p| p.name == name).cloned() else { return };
        // Only read what the prompt actually uses (a diff shells out to git).
        let used = prompts::variables(&p.body);
        let mut values: HashMap<String, String> = HashMap::new();
        for v in &used {
            if let Some(val) = self.prompt_variable(v, cx) {
                values.insert(v.clone(), val);
            }
        }
        let expanded = prompts::expand(&p.body, |n| values.get(n).cloned());
        let mut steps = prompts::steps(&expanded);
        if steps.is_empty() {
            return;
        }
        self.heavy_prompt = p.heavy;
        let first = steps.remove(0);
        let (text, cursor) = self.composer.read_with(cx, |c, _| (c.text().to_owned(), c.cursor_index()));
        let (new_text, new_cursor) = menu::apply(&text, trigger, cursor, "");
        // `apply` writes "/ " for the empty choice; the prompt text replaces it.
        let head = new_text[..trigger.start].to_owned();
        let tail = new_text[new_cursor.min(new_text.len())..].to_owned();
        let out = format!("{head}{first}{tail}");
        let pos = head.len() + first.len();
        self.composer.update(cx, |c, cx| {
            c.menu_open = false;
            c.apply_edit(&out, pos, cx);
        });
        let left: Vec<String> = prompts::variables(&out);
        let mut note = String::new();
        if !steps.is_empty() {
            note = format!("{} more step{} queued; they send one by one after this message's turn.", steps.len(), if steps.len() == 1 { "" } else { "s" });
            self.outbox.items.extend(steps.into_iter().map(|text| outbox::Queued { text, attachments: vec![] }));
            self.schedule_flush(cx);
        }
        if !left.is_empty() {
            note = format!("{note} Fill in {} before sending.", left.iter().map(|v| format!("{{{{{v}}}}}")).collect::<Vec<_>>().join(", ")).trim().to_owned();
        }
        if !note.is_empty() {
            self.transcript.push_notice(Notice::Info(format!("Prompt \"{name}\": {note}")));
        }
        self.refresh_menu(cx);
        cx.notify();
    }
}

impl ChatView {
    pub(super) fn toggle_prompts_page(&mut self, cx: &mut Context<Self>) {
        self.prompts_open = !self.prompts_open;
        if self.prompts_open {
            self.only_dialog(pages::Dialog::Prompts, cx);
        }
        cx.notify();
    }

    /// The Prompts page: every library prompt with insert / export, plus saving the message box and opening the folder.
    pub(super) fn prompts_page(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.prompts_open {
            return None;
        }
        let all = prompts::dir().map(|d| prompts::load(&d)).unwrap_or_default();
        let mut body = div().flex().flex_col().gap_3().child(
            div()
                .text_xs()
                .text_color(theme::dim())
                .flex()
                .flex_col()
                .gap_0p5()
                .child("Markdown files in the prompts folder, listed first in the / menu (Ctrl+Shift+P).")
                .child("Filled in when used: {{branch}}  {{env}}  {{clipboard}}  {{git_status}}  {{git_diff}}")
                .child("A line with only --- splits steps that are queued one after another."),
        );
        body = body.child(
            div()
                .flex()
                .gap_2()
                .child(ui::button("prompts-save", "Save message box as prompt", ui::Kind::Secondary).on_click(cx.listener(|this, _, _, cx| this.save_composer_as_prompt(cx))))
                .child(ui::button("prompts-open", "Open folder", ui::Kind::Ghost).on_click(cx.listener(|_, _, _, _| {
                    if let Some(d) = prompts::dir() {
                        let _ = std::fs::create_dir_all(&d);
                        Self::reveal(&d);
                    }
                }))),
        );
        if all.is_empty() {
            body = body.child(div().text_color(theme::dim()).child("No prompts yet. Type one in the message box and save it here."));
        }
        for (i, p) in all.into_iter().enumerate() {
            let (n_use, p_export) = (p.name.clone(), p.clone());
            let meta = [p.description.clone(), p.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" ")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .p_3()
                    .rounded(ui::radius(10.))
                    .bg(theme::panel())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::SEMIBOLD).truncate().child(ui::ellipsis(p.name.clone())))
                            .children((!meta.is_empty()).then(|| div().text_xs().text_color(theme::dim()).truncate().child(ui::ellipsis(meta)))),
                    )
                    .child(ui::button(("prompts-use", i), "Insert", ui::Kind::Secondary).text_xs().on_click(cx.listener(move |this, _, _, cx| this.insert_prompt_at_cursor(&n_use, cx))))
                    .child(ui::button(("prompts-export", i), "Export as command", ui::Kind::Ghost).text_xs().on_click(cx.listener(move |this, _, _, cx| this.export_prompt(&p_export, cx)))),
            );
        }
        Some(pages::page_frame(cx, "prompts-page", "Prompts", String::new(), body, |t, cx| t.toggle_prompts_page(cx)))
    }

    /// The message box becomes a new prompt named after its first words (never replaces a different prompt).
    fn save_composer_as_prompt(&mut self, cx: &mut Context<Self>) {
        let body = self.composer.read(cx).text().trim().to_owned();
        let name = prompts::slug(&body.split_whitespace().take(4).collect::<Vec<_>>().join(" "));
        let note = match (prompts::dir(), body.is_empty() || name.is_empty()) {
            (_, true) => "Type the prompt in the message box first.".to_owned(),
            (None, _) => "No data folder to save into.".to_owned(),
            (Some(d), _) => match prompts::save(&d, &prompts::Prompt { name: name.clone(), body, ..Default::default() }) {
                Ok(p) => format!("Saved prompt \"{name}\" to {}. Edit the file to add a description or {{{{variables}}}}.", p.display()),
                Err(e) => e,
            },
        };
        self.transcript.push_notice(Notice::Info(note));
        cx.notify();
    }

    /// `.claude/commands/<name>.md` in this environment; an existing command is never overwritten.
    fn export_prompt(&mut self, p: &prompts::Prompt, cx: &mut Context<Self>) {
        let dir = self.cwd.join(".claude").join("commands");
        let path = dir.join(format!("{}.md", p.name));
        let note = if path.exists() {
            format!("{} already exists; left as it is.", path.display())
        } else {
            match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, prompts::as_claude_command(p))) {
                Ok(()) => format!("Exported to {}. It appears as /{} in new sessions.", path.display(), p.name),
                Err(e) => format!("Could not export: {e}"),
            }
        };
        self.transcript.push_notice(Notice::Info(note));
        cx.notify();
    }
}
