//! Settings > Extensions (X6a inventory and X6b editing): CLAUDE.md editing, skill templates, hooks (add, remove, dry
//! run) and MCP servers through `claude mcp`. Everything that makes Claude run a command (a hook, an MCP server) is shown
//! in full and needs a second click; changes take effect after "Apply and restart session".

use super::*;
use ccx_config::hooks;
use ccx_config::inventory::{self, Hook};
use ccx_config::manage;

pub(in crate::chat) struct ExtUi {
    /// One-line input: `Event | Matcher | command`, `name | description`, `name | command or URL`, or a server name.
    input: Entity<Composer>,
    msg: Option<(bool, String)>,
    /// The action waiting for its confirming second click.
    armed: Option<String>,
    /// Output of the last hook dry run: (command, text).
    hook_out: Option<(String, String)>,
    /// Name and status from the last `claude mcp list`.
    mcp_list: Option<Vec<(String, String)>>,
    /// A change was made that a running session has not loaded.
    dirty: bool,
    busy: bool,
    /// CLAUDE.md being edited, and its editor.
    md_edit: Option<PathBuf>,
    md_input: Entity<Composer>,
}

impl ExtUi {
    pub(super) fn new(cx: &mut Context<ChatView>) -> ExtUi {
        let input = cx.new(|cx| Composer::new(cx, "Event | Matcher | command    or    name | description"));
        let md_input = cx.new(|cx| Composer::new(cx, "Instructions in Markdown"));
        cx.subscribe(&md_input, |this: &mut ChatView, _, ev: &ComposerEvent, cx| {
            if let ComposerEvent::Submit(text) = ev {
                this.save_md(text.clone(), cx)
            }
        })
        .detach();
        ExtUi { input, msg: None, armed: None, hook_out: None, mcp_list: None, dirty: false, busy: false, md_edit: None, md_input }
    }
}

fn pipe_parts(s: &str, n: usize) -> Vec<String> {
    s.splitn(n, '|').map(|p| p.trim().to_owned()).collect()
}

/// Run `claude` with `args` in `cwd`; stdout on success, a short message on failure.
fn run_claude(claude: &std::path::Path, args: &[String], cwd: &std::path::Path) -> Result<String, String> {
    let mut c = std::process::Command::new(claude);
    c.args(args).current_dir(cwd).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    let out = c.output().map_err(|e| format!("could not run {}: {e}", claude.display()))?;
    let (so, se) = (String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned());
    if out.status.success() {
        Ok(so)
    } else {
        let msg = if se.trim().is_empty() { so } else { se };
        Err(msg.trim().chars().take(300).collect())
    }
}

impl ChatView {
    fn ext_say(&mut self, ok: bool, text: impl Into<String>, cx: &mut Context<Self>) {
        self.cfg.ext.msg = Some((ok, text.into()));
        self.cfg.ext.armed = None;
        self.cfg.inv.invalidate();
        cx.notify();
    }

    /// Two-click guard: the first call arms `key` and says what will happen, the second (same key) returns true.
    fn ext_confirm(&mut self, key: String, what: String, cx: &mut Context<Self>) -> bool {
        if self.cfg.ext.armed.as_deref() == Some(&key) {
            self.cfg.ext.armed = None;
            return true;
        }
        self.cfg.ext.armed = Some(key);
        self.cfg.ext.msg = Some((true, format!("{what} Click the same button again to confirm.")));
        cx.notify();
        false
    }

    fn ext_text(&self, cx: &App) -> String {
        self.cfg.ext.input.read(cx).text().trim().to_owned()
    }

    fn scope_file(&self, scope: Scope) -> PathBuf {
        scope.settings_path(&self.cfg_home(), &self.cwd)
    }

    fn add_hook(&mut self, cx: &mut Context<Self>) {
        let text = self.ext_text(cx);
        let p = pipe_parts(&text, 3);
        if p.len() != 3 {
            return self.ext_say(false, "Write the hook as `Event | Matcher | command` (matcher empty for events without one).", cx);
        }
        if let Err(e) = hooks::validate(&p[0], &p[1], &p[2]) {
            return self.ext_say(false, e, cx);
        }
        let scope = self.cfg.scope;
        let what = format!("This hook will run `{}` on every {} event{} ({} settings).", p[2], p[0], if p[1].is_empty() { String::new() } else { format!(" for {}", p[1]) }, scope.name());
        if !self.ext_confirm(format!("hook:{scope:?}:{text}"), what, cx) {
            return;
        }
        match hooks::add(&self.scope_file(scope), backups().as_deref(), &p[0], &p[1], &p[2]) {
            Ok(changed) => {
                self.cfg.ext.dirty |= changed;
                self.cfg.ext.input.update(cx, |c, cx| c.clear(cx));
                self.ext_say(true, if changed { "Hook added. It loads when the session restarts." } else { "That hook is already there." }, cx)
            }
            Err(e) => self.ext_say(false, e.to_string(), cx),
        }
    }

    fn delete_hook(&mut self, h: &Hook, cx: &mut Context<Self>) {
        match hooks::remove(&self.scope_file(h.scope), backups().as_deref(), &h.event, &h.matcher, &h.command) {
            Ok(_) => {
                self.cfg.ext.dirty = true;
                self.ext_say(true, "Hook removed. A running session keeps it until it restarts.", cx)
            }
            Err(e) => self.ext_say(false, e.to_string(), cx),
        }
    }

    /// Run a hook once with a sample payload (it runs the real command, so it asks first).
    fn test_hook(&mut self, h: &Hook, cx: &mut Context<Self>) {
        if self.cfg.ext.busy || !self.ext_confirm(format!("test:{}", h.command), format!("This runs `{}` once with a made-up {} payload in {}.", h.command, h.event, self.cwd.display()), cx) {
            return;
        }
        self.cfg.ext.busy = true;
        let (cmd, payload, cwd) = (h.command.clone(), hooks::sample_payload(&h.event, &h.matcher, &self.cwd.to_string_lossy()), self.cwd.clone());
        cx.spawn(async move |this, cx| {
            let c2 = cmd.clone();
            let r = cx.background_executor().spawn(async move { hooks::dry_run(&c2, &payload, &cwd, Duration::from_secs(10)) }).await;
            let text = match r {
                Ok(d) => {
                    let code = d.code.map_or("timed out after 10 s".to_owned(), |c| format!("exit {c}"));
                    format!("{code}\n{}{}", d.stdout.trim().chars().take(500).collect::<String>(), if d.stderr.trim().is_empty() { String::new() } else { format!("\nstderr: {}", d.stderr.trim().chars().take(300).collect::<String>()) })
                }
                Err(e) => format!("could not run: {e}"),
            };
            this.update(cx, |t, cx| {
                t.cfg.ext.busy = false;
                t.cfg.ext.hook_out = Some((cmd, text));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn new_skill(&mut self, cx: &mut Context<Self>) {
        let p = pipe_parts(&self.ext_text(cx), 2);
        if p.len() != 2 {
            return self.ext_say(false, "Write it as `name | one-line description`.", cx);
        }
        let dir = match self.cfg.scope {
            Scope::User => self.cfg_home().join(".claude").join("skills"),
            _ => self.cwd.join(".claude").join("skills"),
        };
        match manage::create_skill(&dir, &p[0], &p[1]) {
            Ok(f) => {
                self.cfg.ext.dirty = true;
                self.cfg.ext.input.update(cx, |c, cx| c.clear(cx));
                Self::reveal(&f);
                self.ext_say(true, format!("Created {}. Edit it, then restart the session to load it.", f.display()), cx)
            }
            Err(e) => self.ext_say(false, e.to_string(), cx),
        }
    }

    /// Run `claude` with `args` in the background and hand the result to `done`.
    fn claude_bg(&mut self, args: Vec<String>, done: impl FnOnce(&mut ChatView, Result<String, String>, &mut Context<ChatView>) + 'static, cx: &mut Context<Self>) {
        if self.cfg.ext.busy {
            return;
        }
        self.cfg.ext.busy = true;
        let (claude, cwd) = (self.opts.claude.clone(), self.cwd.clone());
        cx.spawn(async move |this, cx| {
            let r = cx.background_executor().spawn(async move { run_claude(&claude, &args, &cwd) }).await;
            this.update(cx, |t, cx| {
                t.cfg.ext.busy = false;
                done(t, r, cx)
            })
            .ok();
        })
        .detach();
    }

    fn add_mcp(&mut self, cx: &mut Context<Self>) {
        let text = self.ext_text(cx);
        let p = pipe_parts(&text, 2);
        if p.len() != 2 {
            return self.ext_say(false, "Write it as `name | command with arguments` or `name | https://url`.", cx);
        }
        let scope = self.cfg.scope;
        let args = match manage::mcp_add_args(&p[0], &p[1], scope) {
            Ok(a) => a,
            Err(e) => return self.ext_say(false, e, cx),
        };
        if !self.ext_confirm(format!("mcp:{scope:?}:{text}"), format!("This runs `claude {}`, adding a server that Claude Code starts with your account's access ({} scope).", args.join(" "), scope.name()), cx) {
            return;
        }
        self.claude_bg(
            args,
            |t, r, cx| match r {
                Ok(_) => {
                    t.cfg.ext.dirty = true;
                    t.cfg.ext.input.update(cx, |c, cx| c.clear(cx));
                    t.ext_say(true, "Server added. Restart the session to load it. Add environment variables or headers in a terminal: ccx does not take secrets.", cx)
                }
                Err(e) => t.ext_say(false, format!("claude mcp add failed: {e}"), cx),
            },
            cx,
        );
    }

    fn remove_mcp(&mut self, cx: &mut Context<Self>) {
        let name = self.ext_text(cx);
        let scope = self.cfg.scope;
        if name.is_empty() || name.contains(char::is_whitespace) {
            return self.ext_say(false, "Type the server's name in the box, then Remove (the scope button picks where).", cx);
        }
        if !self.ext_confirm(format!("mcprm:{scope:?}:{name}"), format!("This runs `claude mcp remove {name}` in {} scope.", scope.name()), cx) {
            return;
        }
        self.claude_bg(
            manage::mcp_remove_args(&name, scope),
            |t, r, cx| match r {
                Ok(_) => {
                    t.cfg.ext.dirty = true;
                    t.ext_say(true, "Server removed. A running session keeps it until it restarts.", cx)
                }
                Err(e) => t.ext_say(false, format!("claude mcp remove failed: {e}"), cx),
            },
            cx,
        );
    }

    fn list_mcp(&mut self, cx: &mut Context<Self>) {
        self.claude_bg(
            vec!["mcp".into(), "list".into()],
            |t, r, cx| {
                match r {
                    Ok(out) => t.cfg.ext.mcp_list = Some(manage::redact_mcp_list(&out)),
                    Err(e) => t.cfg.ext.msg = Some((false, format!("claude mcp list failed: {e}"))),
                }
                cx.notify();
            },
            cx,
        );
    }

    fn edit_md(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        self.cfg.ext.md_input.update(cx, |c, cx| c.set_text(&text, cx));
        self.cfg.ext.md_edit = Some(path);
        w.focus(&self.cfg.ext.md_input.focus_handle(cx));
        cx.notify();
    }

    fn save_md(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(path) = self.cfg.ext.md_edit.clone() else { return };
        match manage::save_text(&path, &text, backups().as_deref()) {
            Ok(changed) => {
                self.cfg.ext.md_edit = None;
                self.cfg.ext.dirty |= changed;
                self.ext_say(true, if changed { format!("Saved {} (backup kept). A running session reads it again after a restart.", path.display()) } else { "No change.".into() }, cx)
            }
            Err(e) => self.ext_say(false, e.to_string(), cx),
        }
    }

    /// Settings > Extensions.
    pub(in crate::chat) fn extension_settings_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let inv = self.inventory();
        let dim = |t: String| div().text_xs().text_color(theme::dim()).child(t);
        let col = || div().w(px(LIST_W)).flex().flex_col().gap_1();
        let none = || div().text_xs().text_color(theme::dim()).child("None");
        let warn = |t: String| div().pl_2().text_xs().text_color(theme::warn()).child(t);
        let ext = &self.cfg.ext;

        let scope = self.cfg.scope;
        let mut actions = div().flex().flex_wrap().items_center().gap_1();
        actions = actions
            .child(ui::button("ext-scope", format!("In: {}", scope_label(scope)), Kind::Secondary).text_xs().on_click(cx.listener(|t, _, _, cx| {
                t.cfg.scope = match t.cfg.scope {
                    Scope::Local => Scope::Project,
                    Scope::Project => Scope::User,
                    Scope::User => Scope::Local,
                };
                t.cfg.ext.armed = None;
                cx.notify();
            })))
            .child(ui::button("ext-hook", "Add hook", Kind::Primary).text_xs().on_click(cx.listener(|t, _, _, cx| t.add_hook(cx))))
            .child(ui::button("ext-skill", "New skill", Kind::Secondary).text_xs().on_click(cx.listener(|t, _, _, cx| t.new_skill(cx))))
            .child(ui::button("ext-mcp-add", "Add MCP server", Kind::Secondary).text_xs().on_click(cx.listener(|t, _, _, cx| t.add_mcp(cx))))
            .child(ui::button("ext-mcp-rm", "Remove MCP server", Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.remove_mcp(cx))));
        let add = div()
            .w(px(LIST_W))
            .flex()
            .flex_col()
            .gap_1()
            .child(div().w_full().px_2().py_1p5().rounded(ui::radius(8.)).bg(theme::panel()).border_1().border_color(theme::border()).font_family(ui::MONO).child(ext.input.clone()))
            .child(actions)
            .children(ext.msg.clone().map(|(ok, t)| div().text_xs().text_color(if ok { theme::dim() } else { theme::danger() }).child(t)))
            .children(ext.dirty.then(|| crate::tips::cache_change_cost(crate::tips::CacheChange::Restart, self.transcript.context_tokens, self.idle_for())).flatten().map(|c| div().text_xs().text_color(theme::warn()).child(c)))
            .children(ext.dirty.then(|| ui::button("ext-restart", "Apply and restart session (resume)", Kind::Primary).text_xs().on_click(cx.listener(|t, _, _, cx| {
                t.cfg.ext.dirty = false;
                t.restart_for_settings(cx);
            }))));

        let md = col()
            .children(inv.claude_md.iter().enumerate().map(|(i, m)| {
                let path = m.path.clone();
                let mut c = div().flex().flex_col().child(
                    div()
                        .flex()
                        .gap_1p5()
                        .items_center()
                        .child(badge(m.scope.name()))
                        .child(div().flex_1().min_w_0().text_xs().font_family(ui::MONO).child(m.path.display().to_string()))
                        .child(div().flex_none().text_xs().text_color(theme::dim()).child(format!("{} · ~{} tokens", settings_pages::fmt_bytes(m.bytes), m.tokens)))
                        .child(ui::button(("md-edit", i), "edit", Kind::Ghost).text_xs().on_click(cx.listener(move |t, _, w, cx| t.edit_md(path.clone(), w, cx)))),
                );
                if m.bytes > inventory::LARGE_BYTES {
                    c = c.child(warn("Large: it is sent with every request.".into()));
                }
                for b in &m.broken_imports {
                    c = c.child(warn(format!("Broken import: @{b}")));
                }
                c
            }))
            .children(inv.claude_md.is_empty().then(none))
            .children(ext.md_edit.as_ref().map(|p| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(dim(format!("Editing {}", p.display())))
                    .child(div().w_full().max_h(px(240.)).overflow_hidden().p_1p5().rounded(ui::radius(8.)).bg(theme::panel()).border_1().border_color(theme::accent()).font_family(ui::MONO).text_xs().child(ext.md_input.clone()))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(ui::button("md-save", "Save", Kind::Primary).text_xs().on_click(cx.listener(|t, _, _, cx| {
                                let text = t.cfg.ext.md_input.read(cx).text().to_owned();
                                t.save_md(text, cx)
                            })))
                            .child(ui::button("md-cancel", "Cancel", Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| {
                                t.cfg.ext.md_edit = None;
                                cx.notify();
                            })))
                            .child(dim("Enter saves, Shift+Enter adds a line. The old file goes to the backups folder.".into())),
                    )
            }));
        let dups = inventory::duplicate_instructions(&inv.claude_md);
        let mut dup_note = dups.iter().take(3).map(|(l, f)| format!("In {} files: {l}", f.len())).collect::<Vec<_>>();
        if dups.len() > 3 {
            dup_note.push(format!("+{} more", dups.len() - 3));
        }

        let skills = col().children(inv.skills.iter().enumerate().map(|(i, s)| {
            let dir = s.dir.clone();
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .gap_1p5()
                        .items_center()
                        .child(badge(s.scope.name()))
                        .child(div().flex_1().min_w_0().truncate().text_xs().child(ui::ellipsis(format!("{} · {}", s.name, s.description))))
                        .child(div().flex_none().text_xs().text_color(theme::dim()).child(format!("~{} tokens", s.tokens)))
                        .child(ui::button(("skill-open", i), "open", Kind::Ghost).text_xs().on_click(cx.listener(move |_, _, _, _| Self::reveal(&dir)))),
                )
                .children(s.problems.iter().map(|p| warn(p.clone())))
        }))
        .children(inv.skills.is_empty().then(none));

        let hooks_list = col()
            .children(inv.hooks.iter().enumerate().map(|(i, h)| {
                let (del, test) = (h.clone(), h.clone());
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .gap_1p5()
                            .items_center()
                            .child(badge(h.scope.name()))
                            .child(div().flex_1().min_w_0().text_xs().child(if h.matcher.is_empty() { h.event.clone() } else { format!("{} · {}", h.event, h.matcher) }))
                            .child(ui::button(("hook-test", i), "test", Kind::Ghost).text_xs().tooltip(ui::tip("Run this command once with a made-up payload")).on_click(cx.listener(move |t, _, _, cx| t.test_hook(&test, cx))))
                            .child(ui::icon_button(("hook-del", i), "×", false).tooltip(ui::tip("Remove this hook from its settings file (a backup is kept)")).on_click(cx.listener(move |t, _, _, cx| t.delete_hook(&del, cx)))),
                    )
                    // On its own line and wrapped: the whole command is what you check before testing or removing it.
                    .child(div().w_full().text_xs().font_family(ui::MONO).text_color(theme::dim()).child(h.command.clone()))
            }))
            .children(inv.hooks.is_empty().then(none))
            .children(ext.hook_out.clone().map(|(cmd, out)| div().p_1p5().rounded(ui::radius(8.)).bg(theme::code_bg()).text_xs().font_family(ui::MONO).child(div().text_color(theme::dim()).child(format!("$ {cmd}"))).children(out.lines().map(|l| div().child(l.to_owned())).collect::<Vec<_>>())));

        let mcp = col()
            .children(inv.mcp.iter().map(|s| {
                let secrets = if s.secret_names.is_empty() { String::new() } else { format!(" · secrets hidden: {}", s.secret_names.join(", ")) };
                dim(format!("{} · {} · {}{}{secrets}", s.name, s.transport, s.target, if s.arg_count > 0 { format!(" (+{} args)", s.arg_count) } else { String::new() }))
            }))
            .children(inv.mcp.is_empty().then(none))
            .child(ui::button("mcp-list", if ext.busy { "Asking claude…" } else { "List all servers (claude mcp list)" }, Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.list_mcp(cx))))
            .children(ext.mcp_list.clone().map(|l| div().flex().flex_col().children(l.into_iter().map(|(n, s)| dim(format!("{n}: {s}"))).collect::<Vec<_>>())));

        vec![
            ("Add or change", "Hook: `Event | Matcher | command`. Skill: `name | description`. MCP server: `name | command args` or `name | https://url`. Remove MCP: type just the name. Commands are shown in full and need a second click.", add.into_any_element()),
            ("Instructions cost", "Estimated tokens of CLAUDE.md files (with their imports) and skill listings, paid on every request.", Self::info(vec![format!("about {} tokens", inv.always_loaded_tokens())])),
            ("CLAUDE.md", "User, project and local instruction files, with imports. Edit saves with a backup; a file larger than about 12 KB is flagged.", md.into_any_element()),
            ("Repeated instructions", "The same line in more than one CLAUDE.md.", Self::info(if dup_note.is_empty() { vec!["None".into()] } else { dup_note })),
            ("Skills on disk", "~/.claude/skills and the project's .claude/skills. Front matter needs `name` and `description`; plugin skills are on the Plugins page.", skills.into_any_element()),
            ("Hooks", "From the user, project and local settings files. Test runs the real command once with a sample payload.", hooks_list.into_any_element()),
            ("MCP servers", "Project .mcp.json below, never showing environment or header values. Changes go through `claude mcp`; ccx does not open the file that holds user-scope servers.", mcp.into_any_element()),
        ]
    }
}
