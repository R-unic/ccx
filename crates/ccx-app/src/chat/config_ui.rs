//! Settings > Permissions (X5) and Settings > Extensions (X6a): the rule editor and the read-only inventory, both on
//! `ccx-config`. Rules are written to Claude's own settings files through its safe writer (backup, atomic, refuses a
//! file that does not parse); writes default to the narrowest scope, `settings.local.json`, and user-wide writes need a
//! second click.

use super::*;
use ccx_config::inventory::Inventory;
use ccx_config::rules::{self, Behavior, Call, Ctx, Decision as RuleDecision, Entry, RuleSet, ShadowKind};
use ccx_config::Scope;
use crate::lazy::{Lazy, Shared};
use std::sync::Arc;

mod ext;

/// Re-read the settings files at most this often while a page is open.
const TTL: Duration = Duration::from_secs(2);
/// A rule with no matching call in this many days is marked unused.
const UNUSED_DAYS: i64 = 30;
/// Below this much indexed history "unused" would claim more than we know, so no marker is shown.
const MIN_COVERED_DAYS: i64 = 7;
/// Re-query the index for tool calls at most this often.
const CALLS_TTL: Duration = Duration::from_secs(60);

/// When each rule last matched an indexed tool call. Matching a month of history takes seconds, so it is made on a
/// worker thread, never in a frame.
#[derive(Clone, PartialEq)]
struct Used {
    /// The rules and folder this was made for: `last` is indexed like those rules.
    key: Vec<String>,
    last: Vec<Option<i64>>,
    /// How many days back the indexed history reaches (0 = no index or no calls).
    covered_days: i64,
}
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
    /// Read from disk on worker threads (`lazy.rs`); a frame only ever takes the last result.
    rules: Lazy<PathBuf, Shared<RuleSet>>,
    inv: Lazy<PathBuf, Shared<Inventory>>,
    used: Lazy<Vec<String>, Used>,
    /// Tool calls that raised a permission card; every other tool call ran because a rule or the mode allowed it.
    prompted: std::collections::HashSet<String>,
    /// The rule being edited: saving replaces it.
    replacing: Option<Entry>,
    /// Extensions page (`config_ui/ext.rs`).
    ext: ext::ExtUi,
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
        ConfigUi { input, scope: Scope::Local, behavior: Behavior::Allow, msg: None, tested: None, confirm_user: None, rules: Default::default(), inv: Default::default(), used: Default::default(), prompted: Default::default(), replacing: None, ext: ext::ExtUi::new(cx) }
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

    fn rule_set(&self) -> Arc<RuleSet> {
        let (home, cwd, w) = (self.cfg_home(), self.cwd.clone(), self.waker.clone());
        let key = cwd.clone();
        self.cfg.rules.get(&key, TTL, move || w.wake(), move || Shared(Arc::new(RuleSet::load(&home, &cwd)))).map(|s| s.0).unwrap_or_default()
    }

    /// Per rule, when a call last matched it within [`UNUSED_DAYS`] days, and how many days of history that covers. Calls
    /// come from the index (as of its last run, matched on a worker thread) plus this session's own, which the history
    /// file may not have yet. No history is reported until the index has been matched against these rules.
    fn rule_usage(&self, set: &Arc<RuleSet>) -> (Vec<Option<i64>>, i64) {
        let now = super::usage_view::now_secs();
        let ctx = self.rule_ctx();
        let mut key: Vec<String> = set.entries.iter().map(|e| format!("{}:{}", e.behavior.key(), e.raw)).collect();
        key.push(self.cwd.to_string_lossy().into_owned());
        let (db, w) = (self.idx.db.clone(), self.waker.clone());
        let (made_for, rules, rule_ctx) = (key.clone(), set.clone(), self.rule_ctx());
        let made = self.cfg.used.get(&key, CALLS_TTL, move || w.wake(), move || {
            let (mut calls, mut covered_days) = (Vec::new(), 0);
            if db.exists() {
                if let Ok(ix) = ccx_index::Index::open(&db) {
                    calls = ix.tool_calls_since(now - UNUSED_DAYS * 86_400).unwrap_or_default();
                    covered_days = ix.oldest_call().ok().flatten().map_or(0, |t| (now - t) / 86_400);
                }
            }
            let calls: Vec<(Call, i64)> = calls.iter().map(|(t, a, ts)| (Call::new(t, a), *ts)).collect();
            Used { key: made_for, last: rules.last_matched(&calls, &rule_ctx), covered_days }
        });
        let Some(mut used) = made.filter(|u| u.key == key) else { return (vec![None; set.entries.len()], 0) };
        // Only the rules history calls unused need this session's calls.
        if used.last.contains(&None) {
            let session: Vec<Call> = self
                .transcript
                .items
                .iter()
                .filter_map(|it| match it {
                    Item::Tool(t) => t.input.as_ref().map(|i| Call::from_input(&t.name, i)),
                    _ => None,
                })
                .collect();
            for (e, last) in set.entries.iter().zip(&mut used.last).filter(|(_, l)| l.is_none()) {
                if let Ok(r) = &e.rule {
                    *last = session.iter().any(|c| rules::matches(r, c, e.behavior, &ctx)).then_some(now);
                }
            }
        }
        (used.last, used.covered_days)
    }

    fn inventory(&self) -> Arc<Inventory> {
        let (home, cwd, w) = (self.cfg_home(), self.cwd.clone(), self.waker.clone());
        let key = cwd.clone();
        self.cfg.inv.get(&key, Duration::from_secs(5), move || w.wake(), move || Shared(Arc::new(Inventory::load(&home, &cwd)))).map(|s| s.0).unwrap_or_default()
    }

    fn rule_ctx(&self) -> Ctx {
        Ctx { cwd: Some(self.cwd.to_string_lossy().into_owned()), home: Some(self.cfg_home().to_string_lossy().into_owned()) }
    }

    fn say(&mut self, ok: bool, text: impl Into<String>, cx: &mut Context<Self>) {
        self.cfg.msg = Some((ok, text.into()));
        self.cfg.rules.invalidate();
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
        let old = self.cfg.replacing.take().filter(|o| o.raw != text || o.behavior != behavior || o.scope != scope);
        match rules::add(&file, backups().as_deref(), behavior, &text) {
            Ok(true) => {
                if let Some(o) = old {
                    if let Err(e) = rules::remove(&o.file, backups().as_deref(), o.behavior, &o.raw) {
                        return self.say(false, format!("Added the new rule but could not remove the old one: {e}"), cx);
                    }
                }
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
        let key = format!("mv:{}", e.raw);
        if to == Scope::User && self.cfg.confirm_user.as_deref() != Some(&key) {
            self.cfg.confirm_user = Some(key);
            return self.say(true, "This writes to ~/.claude/settings.json and applies to every project. Click the same button again to confirm.", cx);
        }
        self.cfg.confirm_user = None;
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
        let set = RuleSet::load(&self.cfg_home(), &self.cwd);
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
        self.cfg.rules.invalidate();
        cx.notify();
        r
    }

    /// The last few tool calls that ran with no permission card, and the rule (or mode) that most likely allowed each.
    fn fired_calls(&self, set: &RuleSet) -> Vec<String> {
        let ctx = self.rule_ctx();
        let mut out: Vec<String> = self
            .transcript
            .items
            .iter()
            .rev()
            .filter_map(|it| match it {
                Item::Tool(t) if !self.cfg.prompted.contains(&t.id) => t.input.as_ref().map(|i| (t.name.clone(), i)),
                _ => None,
            })
            .take(8)
            .map(|(name, input)| {
                let call = Call::from_input(&name, input);
                let what = if call.arg.is_empty() { name.clone() } else { format!("{name} {}", call.arg.chars().take(48).collect::<String>()) };
                match set.decide(&call, &ctx) {
                    RuleDecision::Rule { behavior: Behavior::Allow, by } => format!("{what}  ←  {} ({})", set.entries[by[0]].raw, set.entries[by[0]].scope.name()),
                    RuleDecision::Rule { behavior, .. } => format!("{what}  ←  ran although a {} rule matches (mode or hook)", behavior.key()),
                    RuleDecision::Prompt => format!("{what}  ←  no rule: permission mode or built-in default"),
                }
            })
            .collect();
        if out.is_empty() {
            out.push("None in this session yet".into());
        }
        out
    }

    /// Called while a permission card is up, so its call is not counted as auto-allowed afterwards.
    pub(super) fn note_prompted(&mut self, tool_use_id: &str) {
        if !self.cfg.prompted.contains(tool_use_id) {
            self.cfg.prompted.insert(tool_use_id.to_owned());
        }
    }

    fn rule_line(&self, i: usize, e: &Entry, set: &RuleSet, unused: Option<i64>, cx: &mut Context<Self>) -> Div {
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
            .chain(unused.map(|days| (format!("Unused for {UNUSED_DAYS} days: no call matched it in the {days} days of history indexed."), theme::dim())))
            .collect();
        let (del, mv_a) = (e.clone(), e.clone());
        let others: Vec<Scope> = [Scope::Local, Scope::Project, Scope::User].into_iter().filter(|s| *s != e.scope).collect();
        let mut line = div()
            .flex()
            .items_center()
            .gap_1p5()
            .w_full()
            .child(badge(e.scope.name()))
            .child(div().flex_1().min_w_0().truncate().font_family(ui::MONO).text_xs().child(ui::ellipsis(e.raw.clone())));
        for (k, to) in others.into_iter().enumerate() {
            let ent = mv_a.clone();
            line = line.child(ui::button(("rule-mv", i * 4 + k), format!("→ {}", to.name()), Kind::Ghost).text_xs().tooltip(ui::tip("Move this rule to that scope's settings file")).on_click(cx.listener(move |t, _, _, cx| t.move_rule(&ent, to, cx))));
        }
        let edit = e.clone();
        line = line.child(ui::button(("rule-edit", i), "edit", Kind::Ghost).text_xs().tooltip(ui::tip("Load this rule into the box above; Add then replaces it")).on_click(cx.listener(move |t, _, w, cx| {
            t.cfg.input.update(cx, |c, cx| c.set_text(&edit.raw, cx));
            (t.cfg.behavior, t.cfg.scope, t.cfg.replacing) = (edit.behavior, edit.scope, Some(edit.clone()));
            w.focus(&t.cfg.input.focus_handle(cx));
            cx.notify();
        })));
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
            .child(div().w_full().px_2().py_1p5().rounded(ui::radius(8.)).bg(theme::panel()).border_1().border_color(theme::border()).font_family(ui::MONO).child(self.cfg.input.clone()))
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
            .children(self.cfg.tested.clone().map(|lines| div().p_1p5().rounded(ui::radius(8.)).bg(theme::code_bg()).text_xs().font_family(ui::MONO).children(lines.into_iter().map(|l| div().child(l))).child(div().pt_1().text_color(theme::dim()).child("Approximate: built from the documented rule forms. Claude Code decides."))));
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
        let (last, covered) = self.rule_usage(&set);
        let list = |b: Behavior, cx: &mut Context<Self>| -> AnyElement {
            let items: Vec<AnyElement> = set
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.behavior == b)
                .map(|(i, e)| self.rule_line(i, e, &set, (covered >= MIN_COVERED_DAYS && e.rule.is_ok() && last[i].is_none()).then_some(covered.min(UNUSED_DAYS)), cx).into_any_element())
                .collect();
            let empty = items.is_empty();
            div().w(px(LIST_W)).flex().flex_col().gap_1().children(items).children(empty.then(|| div().text_xs().text_color(theme::dim()).child("None")))
                .into_any_element()
        };
        let fired = self.fired_calls(&set);
        rows.push(("Recent calls that ran without asking", "Tool calls in this session that never raised a card, matched against your rules. Inferred: Claude Code does not report which rule fired.", Self::info(fired)));
        rows.push(("Deny", "Always refused. Deny beats ask beats allow, from any scope.", list(Behavior::Deny, cx)));
        rows.push(("Ask", "Always asks first, even if an allow rule would match.", list(Behavior::Ask, cx)));
        rows.push(("Allow", "Runs without asking. Wide rules are flagged; a rule that can never take effect says why.", list(Behavior::Allow, cx)));
        rows
    }
}
