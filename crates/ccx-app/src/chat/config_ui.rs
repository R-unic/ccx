//! Settings > Permissions (X5) and Settings > Extensions (X6a): the rule editor and the read-only inventory, both on
//! `ccx-config`. Rules are written to Claude's own settings files through its safe writer (backup, atomic, refuses a
//! file that does not parse); writes default to the narrowest scope, `settings.local.json`, and user-wide writes need a
//! second click.

use super::*;
use ccx_config::inventory::{self, Inventory};
use ccx_config::rules::{self, Behavior, Call, Ctx, Decision as RuleDecision, Entry, RuleSet, ShadowKind};
use ccx_config::Scope;
use std::cell::RefCell;
use std::rc::Rc;

/// Re-read the settings files at most this often while a page is open.
const TTL: Duration = Duration::from_secs(2);
const LIST_W: f32 = 440.;

pub(super) struct ConfigUi {
    /// One-line input shared by "Add a rule" and "Test a call".
    pub input: Entity<Composer>,
    scope: Scope,
    behavior: Behavior,
    /// Last result line: (ok, text).
    msg: Option<(bool, String)>,
    tested: Option<Vec<String>>,
    /// A user-wide write is waiting for its second click (the rule text).
    confirm_user: Option<String>,
    rules: RefCell<Option<(Instant, PathBuf, Rc<RuleSet>)>>,
    inv: RefCell<Option<(Instant, PathBuf, Rc<Inventory>)>>,
}

impl ConfigUi {
    pub(super) fn new(cx: &mut Context<ChatView>) -> ConfigUi {
        let input = cx.new(|cx| Composer::new(cx, "Bash(git status:*)   or   Bash git status"));
        cx.subscribe(&input, |this: &mut ChatView, _, ev: &ComposerEvent, cx| {
            if let ComposerEvent::Submit(text) = ev {
                this.add_rule(text.clone(), cx)
            }
        })
        .detach();
        ConfigUi { input, scope: Scope::Local, behavior: Behavior::Allow, msg: None, tested: None, confirm_user: None, rules: Default::default(), inv: Default::default() }
    }
}

fn backups() -> Option<PathBuf> {
    ccx_config::scope::backup_dir()
}

fn scope_label(s: Scope) -> &'static str {
    match s {
        Scope::Local => "local (this project, private)",
        Scope::Project => "project (shared, committed)",
        Scope::User => "user (all projects)",
    }
}

fn badge(text: &'static str) -> Div {
    div().flex_none().px_1p5().rounded_full().bg(theme::panel()).border_1().border_color(theme::border()).text_xs().text_color(theme::dim()).child(text)
}

impl ChatView {
    fn cfg_home(&self) -> PathBuf {
        ccx_config::scope::home_dir().unwrap_or_default()
    }

    fn rule_set(&self) -> Rc<RuleSet> {
        let mut c = self.cfg.rules.borrow_mut();
        if let Some((at, cwd, set)) = c.as_ref() {
            if at.elapsed() < TTL && *cwd == self.cwd {
                return set.clone();
            }
        }
        let set = Rc::new(RuleSet::load(&self.cfg_home(), &self.cwd));
        *c = Some((Instant::now(), self.cwd.clone(), set.clone()));
        set
    }

    fn inventory(&self) -> Rc<Inventory> {
        let mut c = self.cfg.inv.borrow_mut();
        if let Some((at, cwd, inv)) = c.as_ref() {
            if at.elapsed() < Duration::from_secs(5) && *cwd == self.cwd {
                return inv.clone();
            }
        }
        let inv = Rc::new(Inventory::load(&self.cfg_home(), &self.cwd));
        *c = Some((Instant::now(), self.cwd.clone(), inv.clone()));
        inv
    }

    fn rule_ctx(&self) -> Ctx {
        Ctx { cwd: Some(self.cwd.to_string_lossy().into_owned()), home: Some(self.cfg_home().to_string_lossy().into_owned()) }
    }

    fn say(&mut self, ok: bool, text: impl Into<String>, cx: &mut Context<Self>) {
        self.cfg.msg = Some((ok, text.into()));
        *self.cfg.rules.borrow_mut() = None;
        cx.notify();
    }

    /// Add the rule typed in the input to the chosen scope and behavior.
    pub(super) fn add_rule(&mut self, text: String, cx: &mut Context<Self>) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if let Err(e) = rules::parse(&text) {
            return self.say(false, e, cx);
        }
        let (scope, behavior) = (self.cfg.scope, self.cfg.behavior);
        if scope == Scope::User && self.cfg.confirm_user.as_deref() != Some(&text) {
            self.cfg.confirm_user = Some(text);
            return self.say(true, "This writes to ~/.claude/settings.json and applies to every project. Click Add again to confirm.", cx);
        }
        self.cfg.confirm_user = None;
        let file = scope.settings_path(&self.cfg_home(), &self.cwd);
        match rules::add(&file, backups().as_deref(), behavior, &text) {
            Ok(true) => {
                self.cfg.input.update(cx, |c, cx| c.clear(cx));
                self.say(true, format!("Added to {}: {}", file.display(), text), cx)
            }
            Ok(false) => self.say(true, "That rule is already there.", cx),
            Err(e) => self.say(false, e.to_string(), cx),
        }
    }

    fn delete_rule(&mut self, e: &Entry, cx: &mut Context<Self>) {
        let backups = backups();
        match rules::remove(&e.file, backups.as_deref(), e.behavior, &e.raw) {
            Ok(_) => self.say(true, format!("Removed {} from {}", e.raw, e.scope.name()), cx),
            Err(err) => self.say(false, err.to_string(), cx),
        }
    }

    fn move_rule(&mut self, e: &Entry, to: Scope, cx: &mut Context<Self>) {
        let dest = to.settings_path(&self.cfg_home(), &self.cwd);
        match rules::move_to(&e.file, &dest, backups().as_deref(), e.behavior, &e.raw) {
            Ok(()) => self.say(true, format!("Moved {} to {}", e.raw, to.name()), cx),
            Err(err) => self.say(false, err.to_string(), cx),
        }
    }

    /// Input "Tool argument" (for example `Bash git status`): which rules match, and what the decision would be.
    fn test_call(&mut self, cx: &mut Context<Self>) {
        let text = self.cfg.input.read(cx).text().trim().to_owned();
        let (tool, arg) = text.split_once(char::is_whitespace).map_or((text.as_str(), ""), |(t, a)| (t, a.trim()));
        if tool.is_empty() {
            return self.say(false, "Type a tool and its argument, for example `Bash git status` or `Edit src/main.rs`.", cx);
        }
        let set = self.rule_set();
        let lines = match set.decide(&Call::new(tool, arg), &self.rule_ctx()) {
            RuleDecision::Prompt => vec!["No rule matches: Claude would ask (or follow the permission mode).".to_owned()],
            RuleDecision::Rule { behavior, by } => {
                let verb = match behavior {
                    Behavior::Deny => "Denied",
                    Behavior::Ask => "Asks first",
                    Behavior::Allow => "Allowed",
                };
                std::iter::once(format!("{verb} by:")).chain(by.iter().map(|&i| format!("  {} · {}", set.entries[i].scope.name(), set.entries[i].raw))).collect()
            }
        };
        self.cfg.tested = Some(lines);
        self.cfg.msg = None;
        cx.notify();
    }

    /// "Always allow in this project": write the narrowest rule to `settings.local.json`.
    pub(super) fn always_allow(&mut self, rule: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let file = Scope::Local.settings_path(&self.cfg_home(), &self.cwd);
        let r = rules::add(&file, backups().as_deref(), Behavior::Allow, rule).map(|_| ()).map_err(|e| e.to_string());
        *self.cfg.rules.borrow_mut() = None;
        cx.notify();
        r
    }

    fn rule_line(&self, i: usize, e: &Entry, set: &RuleSet, cx: &mut Context<Self>) -> Div {
        let notes: Vec<(String, Hsla)> = set
            .warnings(i)
            .into_iter()
            .map(|w| (w, theme::warn()))
            .chain(set.shadow(i).map(|(j, k)| {
                let by = &set.entries[j];
                (
                    match k {
                        ShadowKind::Overridden => format!("Never takes effect: {} ({}) wins.", by.raw, by.behavior.key()),
                        ShadowKind::Redundant => format!("Already covered by {} ({}).", by.raw, by.scope.name()),
                    },
                    theme::dim(),
                )
            }))
            .collect();
        let (del, mv_a) = (e.clone(), e.clone());
        let others: Vec<Scope> = [Scope::Local, Scope::Project].into_iter().filter(|s| *s != e.scope).collect();
        let mut line = div()
            .flex()
            .items_center()
            .gap_1p5()
            .w_full()
            .child(badge(e.scope.name()))
            .child(div().flex_1().min_w_0().truncate().font_family(ui::MONO).text_xs().child(e.raw.clone()));
        for (k, to) in others.into_iter().enumerate() {
            let ent = mv_a.clone();
            line = line.child(ui::button(("rule-mv", i * 4 + k), format!("→ {}", to.name()), Kind::Ghost).text_xs().tooltip(ui::tip("Move this rule to that scope's settings file")).on_click(cx.listener(move |t, _, _, cx| t.move_rule(&ent, to, cx))));
        }
        line = line.child(ui::icon_button(("rule-del", i), "×", false).tooltip(ui::tip("Remove this rule from its settings file (a backup is kept)")).on_click(cx.listener(move |t, _, _, cx| t.delete_rule(&del, cx))));
        div().flex().flex_col().gap_0p5().w_full().child(line).children(notes.into_iter().map(|(n, c)| div().pl_2().text_xs().text_color(c).child(n)))
    }

    /// Settings > Permissions.
    pub(super) fn permission_settings_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let set = self.rule_set();
        let (scope, behavior) = (self.cfg.scope, self.cfg.behavior);
        let msg = self.cfg.msg.clone().map(|(ok, t)| div().text_xs().text_color(if ok { theme::dim() } else { theme::danger() }).child(t));
        let add = div()
            .w(px(LIST_W))
            .flex()
            .flex_col()
            .gap_1()
            .child(div().w_full().px_2().py_1p5().rounded_lg().bg(theme::panel()).border_1().border_color(theme::border()).font_family(ui::MONO).child(self.cfg.input.clone()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(ui::button("rule-behavior", format!("Rule: {}", behavior.key()), Kind::Secondary).text_xs().on_click(cx.listener(|t, _, _, cx| {
                        t.cfg.behavior = match t.cfg.behavior {
                            Behavior::Allow => Behavior::Ask,
                            Behavior::Ask => Behavior::Deny,
                            Behavior::Deny => Behavior::Allow,
                        };
                        cx.notify();
                    })))
                    .child(ui::button("rule-scope", format!("In: {}", scope_label(scope)), Kind::Secondary).text_xs().on_click(cx.listener(|t, _, _, cx| {
                        t.cfg.scope = match t.cfg.scope {
                            Scope::Local => Scope::Project,
                            Scope::Project => Scope::User,
                            Scope::User => Scope::Local,
                        };
                        t.cfg.confirm_user = None;
                        cx.notify();
                    })))
                    .child(ui::button("rule-add", "Add", Kind::Primary).text_xs().on_click(cx.listener(|t, _, _, cx| {
                        let text = t.cfg.input.read(cx).text().to_owned();
                        t.add_rule(text, cx)
                    })))
                    .child(ui::button("rule-test", "Test a call", Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.test_call(cx)))),
            )
            .children(msg)
            .children(self.cfg.tested.clone().map(|lines| div().p_1p5().rounded_lg().bg(theme::code_bg()).text_xs().font_family(ui::MONO).children(lines.into_iter().map(|l| div().child(l))).child(div().pt_1().text_color(theme::dim()).child("Approximate: built from the documented rule forms. Claude Code decides."))));
        let mut rows: Vec<(&'static str, &'static str, AnyElement)> = vec![(
            "Add a rule",
            "Forms: Tool, Tool(specifier), Bash(prefix:*), Edit(src/**), WebFetch(domain:example.com), mcp__server__tool. Written to Claude Code's own settings file, with a backup; local is the narrowest scope. Enter adds. \"Test a call\" takes `Tool argument`.",
            add.into_any_element(),
        )];
        if !set.unreadable.is_empty() || !set.default_modes.is_empty() {
            let mut lines: Vec<String> = set.default_modes.iter().map(|(s, m)| format!("default mode \"{m}\" ({})", s.name())).collect();
            lines.extend(set.unreadable.iter().map(|(s, e)| format!("{} settings: {e}", s.name())));
            rows.push(("Mode and problems", "Shown, never changed here. A settings file that does not parse is never rewritten.", Self::info(lines)));
        }
        let list = |b: Behavior, cx: &mut Context<Self>| -> AnyElement {
            let items: Vec<AnyElement> = set.entries.iter().enumerate().filter(|(_, e)| e.behavior == b).map(|(i, e)| self.rule_line(i, e, &set, cx).into_any_element()).collect();
            let empty = items.is_empty();
            div().w(px(LIST_W)).flex().flex_col().gap_1().children(items).children(empty.then(|| div().text_xs().text_color(theme::dim()).child("None")))
                .into_any_element()
        };
        rows.push(("Deny", "Always refused. Deny beats ask beats allow, from any scope.", list(Behavior::Deny, cx)));
        rows.push(("Ask", "Always asks first, even if an allow rule would match.", list(Behavior::Ask, cx)));
        rows.push(("Allow", "Runs without asking. Wide rules are flagged; a rule that can never take effect says why.", list(Behavior::Allow, cx)));
        rows
    }

    /// Settings > Extensions: what exists on disk. Read-only; loaded-now data is on the Plugins page.
    pub(super) fn extension_settings_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let _ = cx;
        let inv = self.inventory();
        let dim = |t: String| div().text_xs().text_color(theme::dim()).child(t);
        let col = || div().w(px(LIST_W)).flex().flex_col().gap_1();
        let none = || div().text_xs().text_color(theme::dim()).child("None");

        let md = col().children(inv.claude_md.iter().map(|m| {
            let mut c = div().flex().flex_col().child(div().flex().gap_1p5().items_center().child(badge(m.scope.name())).child(div().flex_1().min_w_0().truncate().text_xs().font_family(ui::MONO).child(m.path.display().to_string())).child(div().flex_none().text_xs().text_color(theme::dim()).child(format!("{} · ~{} tokens", settings_pages::fmt_bytes(m.bytes), m.tokens))));
            if m.bytes > inventory::LARGE_BYTES {
                c = c.child(div().pl_2().text_xs().text_color(theme::warn()).child("Large: it is sent with every request."));
            }
            for b in &m.broken_imports {
                c = c.child(div().pl_2().text_xs().text_color(theme::warn()).child(format!("Broken import: @{b}")));
            }
            c
        })).children(inv.claude_md.is_empty().then(none));
        let dups = inventory::duplicate_instructions(&inv.claude_md);
        let dup_note = dups.iter().take(3).map(|(l, f)| format!("In {} files: {}", f.len(), l.chars().take(70).collect::<String>())).collect::<Vec<_>>();

        let skills = col().children(inv.skills.iter().map(|s| {
            div()
                .flex()
                .flex_col()
                .child(div().flex().gap_1p5().items_center().child(badge(s.scope.name())).child(div().flex_1().min_w_0().truncate().text_xs().child(format!("{} · {}", s.name, s.description))).child(div().flex_none().text_xs().text_color(theme::dim()).child(format!("~{} tokens", s.tokens))))
                .children(s.problems.iter().map(|p| div().pl_2().text_xs().text_color(theme::warn()).child(p.clone())))
        })).children(inv.skills.is_empty().then(none));

        let hooks = col().children(inv.hooks.iter().map(|h| {
            div().flex().gap_1p5().items_center().child(badge(h.scope.name())).child(div().flex_none().text_xs().child(if h.matcher.is_empty() { h.event.clone() } else { format!("{} · {}", h.event, h.matcher) })).child(div().flex_1().min_w_0().truncate().text_xs().font_family(ui::MONO).text_color(theme::dim()).child(h.command.clone()))
        })).children(inv.hooks.is_empty().then(none));

        let mcp = col().children(inv.mcp.iter().map(|s| {
            let secrets = if s.secret_names.is_empty() { String::new() } else { format!(" · secrets hidden: {}", s.secret_names.join(", ")) };
            dim(format!("{} · {} · {}{}{secrets}", s.name, s.transport, s.target, if s.arg_count > 0 { format!(" (+{} args)", s.arg_count) } else { String::new() }))
        })).children(inv.mcp.is_empty().then(none));

        vec![
            ("Instructions cost", "Estimated tokens of CLAUDE.md files (with their imports) and skill listings, paid on every request.", Self::info(vec![format!("about {} tokens", inv.always_loaded_tokens())])),
            ("CLAUDE.md", "User, project and local instruction files, with imports. Edit them in your editor; a file larger than about 12 KB is flagged.", md.into_any_element()),
            ("Repeated instructions", "The same line in more than one CLAUDE.md.", Self::info(if dup_note.is_empty() { vec!["None".into()] } else { dup_note })),
            ("Skills on disk", "~/.claude/skills and the project's .claude/skills. Front matter needs `name` and `description`; plugin skills are on the Plugins page.", skills.into_any_element()),
            ("Hooks", "From the user, project and local settings files. Hooks run commands, so they are shown in full and not editable here.", hooks.into_any_element()),
            ("MCP servers (project)", "From .mcp.json. Environment and header values are never shown. User-scope servers live in a file ccx does not open: run `claude mcp list`.", mcp.into_any_element()),
        ]
    }
}
