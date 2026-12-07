//! Usage tips shown in the context panel, and the session handoff they offer.

use super::*;

/// What a tip's action button does.
#[derive(Clone, Copy)]
enum TipAct {
    Send(&'static str),
    Prefill(&'static str),
    Extensions,
}

impl ChatView {
    /// Recompute the disk-based tips when the session, turn count or folder changed, or every 30 s.
    pub(super) fn refresh_tips(&mut self) {
        // Disk reads (instruction file sizes) run on a worker thread; a frame only starts them.
        let key = (self.cwd.clone(), self.turns);
        let cwd = self.cwd.clone();
        let w = self.waker.clone();
        self.tips_disk.get(&key, Duration::from_secs(30), move || w.wake(), move || {
            let mem: Vec<(PathBuf, u64)> = crate::tips::memory_files(&cwd).into_iter().filter_map(|p| Some((p.clone(), std::fs::metadata(&p).ok()?.len()))).collect();
            crate::tips::bulky_memory(&mem).into_iter().collect()
        });
        let n = self.transcript.items.len();
        let fresh = self.tips_key.as_ref().is_some_and(|(u, t, c, len, _)| *u == self.uid && *t == self.turns && *c == self.cwd && *len == n);
        if fresh {
            return;
        }
        let mut out = Vec::new();
        // Usage guidance from this session's tool calls (recomputed when the transcript grows, not every frame).
        let tools: Vec<crate::tips::ToolUse> = self
            .transcript
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Tool(t) => Some(crate::tips::ToolUse {
                    id: &t.id,
                    name: &t.name,
                    input: t.input.as_ref(),
                    result_len: t.result.as_ref().map_or(0, |r| r.len()),
                    failed: t.status == ToolStatus::Error,
                }),
                _ => None,
            })
            .collect();
        out.extend(crate::tips::failed_run(&tools));
        if let Some(init) = self.transcript.init.as_ref() {
            let servers: Vec<(&str, &str)> = self.transcript.mcp_servers().iter().map(|m| (m.name.as_str(), m.status.as_str())).collect();
            let used: Vec<&str> = tools.iter().map(|t| t.name).collect();
            out.extend(crate::tips::unused_mcp(&servers, &init.tools, &used, self.turns));
        }
        self.tips_static = out;
        self.tips_key = Some((self.uid, self.turns, self.cwd.clone(), n, Instant::now()));
    }

    /// Time since this session's last turn ended; `None` while a turn runs or before the first one.
    pub(super) fn idle_for(&self) -> Option<Duration> {
        if self.busy() { None } else { self.transcript.last_result_at.map(|t| t.elapsed()) }
    }

    /// Every current tip: the message being typed, context fill, then the cached disk-based ones.
    pub(super) fn current_tips(&self, cx: &App) -> Vec<crate::tips::Tip> {
        let mut v: Vec<crate::tips::Tip> = Vec::new();
        v.extend(crate::tips::long_message(self.composer.read(cx).text()));
        v.extend(crate::tips::context(self.context_fraction()));
        v.extend(crate::tips::thanks_only(self.composer.read(cx).text(), self.transcript.context_tokens, self.turns));
        v.extend(crate::tips::cache_cold(self.idle_for(), self.transcript.context_tokens, self.turns));
        v.extend(self.tips_disk.peek().unwrap_or_default());
        v.extend(self.tips_static.iter().cloned());
        v.retain(|t| !self.tips_dismissed.contains(&t.key));
        v
    }

    pub(super) fn dismiss_tip(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.tips_dismissed.contains(&key) {
            self.tips_dismissed.push(key);
        }
        if !cfg!(test) {
            if let Some(p) = crate::tips::dismissed_path() {
                if let Err(e) = crate::tips::save_dismissed(&p, &self.tips_dismissed) {
                    ccx_log::warn!("could not save dismissed tips: {e}");
                }
            }
        }
        cx.notify();
    }

    /// Where a failed run should be rewound to: the user message that started the turn holding its first failed call,
    /// with that message's text plus a note on what failed (editable before it is sent). None when that message is not
    /// part of this session's checkpoints (resumed history), which is when Rewind itself is unavailable.
    pub(super) fn failed_run_rewind(&self, first_id: &str) -> Option<(String, String)> {
        let at = self.transcript.items.iter().position(|i| matches!(i, Item::Tool(t) if t.id == first_id))?;
        let (ix, anchor) = self.user_anchors.iter().filter(|(ix, _)| **ix < at).max_by_key(|(ix, _)| **ix)?;
        let Item::User { text } = self.transcript.items.get(*ix)? else { return None };
        let inputs: Vec<String> = self.transcript.items[at..].iter().filter_map(|i| match i {
            Item::Tool(t) if t.status == ToolStatus::Error => Some(t.input.as_ref().map(tool_what).unwrap_or_default()),
            _ => None,
        }).collect();
        let failed: Vec<(&str, &str, &str)> = self.transcript.items[at..]
            .iter()
            .filter_map(|i| match i {
                Item::Tool(t) if t.status == ToolStatus::Error => Some((t.name.as_str(), t.result.as_deref().unwrap_or(""))),
                _ => None,
            })
            .zip(&inputs)
            .map(|((n, r), w)| (n, w.as_str(), r))
            .collect();
        let note = crate::tips::failure_note(&failed);
        Some((anchor.clone(), if note.is_empty() { text.clone() } else { format!("{}

{note}", text.trim_end()) }))
    }

    /// The one-click action for a tip, by its key: (button label, tooltip, what it does). None for tips that only inform
    /// (a failed run has its own Rewind button).
    fn tip_action(&self, key: &str) -> Option<(&'static str, &'static str, TipAct)> {
        let starts = |p: &str| key.starts_with(p);
        Some(if starts("context:") || starts("cache-cold:") {
            if self.busy() {
                return None;
            }
            ("Compact now", "Sends /compact to shrink the context", TipAct::Send("/compact"))
        } else if starts("mcp-unused:") {
            ("Open Extensions", "Opens Settings > Extensions to disable unused servers", TipAct::Extensions)
        } else if starts("bulky:") {
            ("Ask to trim", "Puts a request in the message box (not sent yet)", TipAct::Prefill("Trim my CLAUDE.md / AGENTS.md: keep what every session needs and move rarely needed parts into separate docs."))
        } else {
            return None;
        })
    }

    fn run_tip_action(&mut self, act: TipAct, w: &mut Window, cx: &mut Context<Self>) {
        match act {
            TipAct::Send(text) => self.send_typed(text.to_owned(), cx),
            TipAct::Prefill(text) => {
                self.composer.update(cx, |c, cx| c.set_text(text, cx));
                w.focus(&self.composer.focus_handle(cx));
            }
            TipAct::Extensions => {
                self.settings_page = SettingsPage::Extensions;
                if !self.settings_open {
                    self.toggle_settings(cx);
                }
            }
        }
        cx.notify();
    }

    /// Open the context panel at its usage tips (the badge on the composer's context chip).
    pub(super) fn show_tips(&mut self, cx: &mut Context<Self>) {
        self.collapsed_cards.remove("Usage tips");
        self.scrolls.context.set_offset(Point::default());
        if !self.settings.context_open {
            self.toggle_context(cx);
        }
        cx.notify();
    }

    /// The context panel's tip list: every tip in full, each with its actions and Dismiss.
    pub(super) fn tip_rows(&self, tips: &[crate::tips::Tip], cx: &mut Context<Self>) -> Vec<Div> {
        let rows = tips.iter().enumerate().map(|(i, t)| {
            let key = t.key.clone();
            let rewind = t.key.strip_prefix(crate::tips::FAILED_RUN_KEY).and_then(|id| self.failed_run_rewind(id)).filter(|_| !self.busy());
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(ui::radius(8.))
                .bg(theme::surface())
                .border_1()
                .border_color(theme::border())
                .child(div().flex().gap_1p5().child(div().flex_none().child(ui::glyph(if t.warn { "⚠" } else { "💡" }, 14., if t.warn { theme::warn() } else { theme::dim() }))).child(div().flex_1().min_w_0().child(t.text.clone())))
                .child(
                    div().flex().flex_wrap().justify_end().gap_1().children((!self.busy() && (t.key.starts_with("context:") || t.key.starts_with("cache-cold:"))).then(|| {
                        ui::button(("tip-handoff", i), "Hand off (experimental)", Kind::Ghost)
                            .text_xs()
                            .tooltip(ui::tip("Starts a new session with a summary built from this one's records (task, files, todos, last failure) in the message box to edit. This session stays as it is in the sidebar."))
                            .on_click(cx.listener(move |this, _, w, cx| this.handoff(w, cx)))
                    })).children(self.tip_action(&t.key).map(|(label, tip, act)| {
                        ui::button(("tip-act", i), label, Kind::Primary).text_xs().tooltip(ui::tip(tip)).on_click(cx.listener(move |this, _, w, cx| this.run_tip_action(act, w, cx)))
                    })).children(rewind.map(|(anchor, text)| {
                        ui::button(("tip-rewind", i), "Rewind and add note", Kind::Primary)
                            .text_xs()
                            .tooltip(ui::tip("Opens the message that started this turn with a note on what failed. Edit it, then Save and resend: the failed calls leave the context."))
                            .on_click(cx.listener(move |this, _, w, cx| this.open_edit(&anchor, &text, w, cx)))
                    })).child(
                        ui::button(("tip-dismiss", i), "Dismiss", Kind::Ghost)
                            .text_xs()
                            .tooltip(ui::tip("Hide this tip; it comes back only for something new"))
                            .on_click(cx.listener(move |this, _, _, cx| this.dismiss_tip(key.clone(), cx))),
                    ),
                )
        });
        rows.collect()
    }
}

/// What a tool call was asked, in a few words: the command, path or pattern.
pub(super) fn tool_what(input: &Value) -> String {
    ["command", "file_path", "pattern", "path", "url", "query"].iter().find_map(|k| input.get(*k).and_then(Value::as_str)).unwrap_or("").to_owned()
}
