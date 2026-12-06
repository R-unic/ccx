//! Todos and tips shown above the composer.

use super::*;

/// What a tip's action button does.
#[derive(Clone, Copy)]
enum TipAct {
    Send(&'static str),
    Prefill(&'static str),
    Model,
    Effort,
    Extensions,
    FastOff,
    UltracodeOff,
}

impl ChatView {
    /// The task checklist: (status, text shown). In-progress items show their `activeForm`. Built from `TodoWrite`
    /// (each call replaces the list) and from the newer `TaskCreate` / `TaskUpdate` tools (applied in order).
    pub(super) fn todos(&self) -> Vec<(String, String)> {
        // (id, status, subject, activeForm)
        let mut list: Vec<(String, String, String, Option<String>)> = Vec::new();
        let mut next = 1u32;
        for t in self.transcript.items.iter().filter_map(|i| match i {
            Item::Tool(t) => Some(t),
            _ => None,
        }) {
            let Some(inp) = t.input.as_ref() else { continue };
            let s = |k: &str| inp.get(k).and_then(Value::as_str).map(str::to_owned);
            match t.name.as_str() {
                "TodoWrite" => {
                    if let Some(a) = inp.get("todos").and_then(Value::as_array) {
                        list = a
                            .iter()
                            .filter_map(|t| Some((String::new(), t.get("status")?.as_str()?.to_owned(), t.get("content")?.as_str()?.to_owned(), t.get("activeForm").and_then(Value::as_str).map(str::to_owned))))
                            .collect();
                    }
                }
                "TaskCreate" => {
                    let Some(subject) = s("subject") else { continue };
                    // The result reads "Task #3 created successfully: ..."; fall back to counting.
                    let id = t.result.as_deref().and_then(|r| r.split('#').nth(1)).map(|r| r.chars().take_while(char::is_ascii_digit).collect::<String>()).filter(|d| !d.is_empty()).unwrap_or_else(|| next.to_string());
                    next = id.parse::<u32>().map_or(next, |n| n + 1);
                    list.push((id, "pending".into(), subject, s("activeForm")));
                }
                "TaskUpdate" => {
                    let Some(id) = s("taskId") else { continue };
                    if s("status").as_deref() == Some("deleted") {
                        list.retain(|e| e.0 != id);
                    } else if let Some(e) = list.iter_mut().find(|e| e.0 == id) {
                        if let Some(st) = s("status") {
                            e.1 = st;
                        }
                        if let Some(sub) = s("subject") {
                            e.2 = sub;
                        }
                        if let Some(af) = s("activeForm") {
                            e.3 = Some(af);
                        }
                    }
                }
                _ => {}
            }
        }
        list.into_iter().map(|(_, st, sub, af)| if st == "in_progress" { (st, af.unwrap_or(sub)) } else { (st, sub) }).collect()
    }

    /// Recompute the disk-based tips when the session, turn count or folder changed, or every 30 s.
    pub(super) fn refresh_tips(&mut self) {
        // Disk reads (instruction file sizes, line counts of edited files) run on a worker thread; a frame only starts them.
        let mut paths: Vec<PathBuf> = self.edited.values().flat_map(|c| c.files.iter().map(|f| f.0.clone())).collect();
        paths.sort();
        paths.dedup();
        paths.truncate(40);
        let key = (self.cwd.clone(), self.turns, paths.clone());
        let cwd = self.cwd.clone();
        let w = self.waker.clone();
        self.tips_disk.get(&key, Duration::from_secs(30), move || w.wake(), move || {
            let mut out = Vec::new();
            let mem: Vec<(PathBuf, u64)> = crate::tips::memory_files(&cwd).into_iter().filter_map(|p| Some((p.clone(), std::fs::metadata(&p).ok()?.len()))).collect();
            out.extend(crate::tips::bulky_memory(&mem));
            let files: Vec<(PathBuf, usize)> = paths.into_iter().filter_map(|p| Some((p.clone(), crate::tips::line_count(&p)?))).collect();
            out.extend(crate::tips::long_files(&files));
            out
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
        out.extend(crate::tips::repeated_reads(&tools));
        out.extend(crate::tips::big_output(&tools));
        out.extend(crate::tips::subagents(&tools));
        out.extend(crate::tips::polling(&tools));
        if let Some(e) = self.effective_effort().0 {
            out.extend(crate::tips::lower_effort(&e, crate::effort_hint::suggest(&self.transcript.items, &e)));
        }
        if let Some(init) = self.transcript.init.as_ref() {
            let servers: Vec<(&str, &str)> = init.mcp_servers.iter().map(|m| (m.name.as_str(), m.status.as_str())).collect();
            let used: Vec<&str> = tools.iter().map(|t| t.name).collect();
            out.extend(crate::tips::unused_mcp(&servers, &init.tools, &used, self.turns));
        }
        self.tips_static = out;
        self.tips_key = Some((self.uid, self.turns, self.cwd.clone(), n, Instant::now()));
    }

    /// Every current tip: the message being typed, context fill, then the cached disk-based ones.
    pub(super) fn current_tips(&self, cx: &App) -> Vec<crate::tips::Tip> {
        let mut v: Vec<crate::tips::Tip> = Vec::new();
        v.extend(crate::tips::long_message(self.composer.read(cx).text()));
        v.extend(crate::tips::context(self.context_fraction()));
        v.extend(crate::tips::large_context(self.transcript.context_tokens, self.context_fraction()));
        v.extend(crate::tips::thanks_only(self.composer.read(cx).text(), self.transcript.context_tokens, self.turns));
        v.extend(crate::tips::fast_mode(self.fast_on()));
        v.extend(crate::tips::ultracode(self.ultracode));
        let idle = if self.busy() { None } else { self.transcript.last_result_at.map(|t| t.elapsed()) };
        v.extend(crate::tips::cache_cold(idle, self.transcript.context_tokens, self.turns));
        v.extend(idle.and_then(|i| crate::tips::keep_warm(self.transcript.context_tokens, i, self.turns)));
        v.extend(self.pace_tip());
        v.extend(self.tips_disk.peek().unwrap_or_default());
        v.extend(self.tips_static.iter().cloned());
        v.retain(|t| !self.tips_dismissed.contains(&t.key));
        v
    }

    /// The 5-hour pace hint: only on a heavy model or high effort, where there is something lighter to switch to.
    pub(super) fn pace_tip(&self) -> Option<crate::tips::Tip> {
        let l = self.accounts.limit(accounts::FIVE_HOUR)?;
        let now = SystemTime::now();
        if l.has_reset(now) {
            return None;
        }
        let model = self.effective_model().unwrap_or_default();
        let heavy = if model.contains("opus") || model.contains("fable") {
            Some(crate::cli_defaults::model_name(&model))
        } else {
            self.effective_effort().0.filter(|e| matches!(e.as_str(), "high" | "xhigh" | "max")).map(|e| format!("{e} effort"))
        };
        let n = accounts::epoch(now);
        crate::tips::limit_pace(Some(l.pct), l.resets_at.map(|r| r.saturating_sub(n)), l.resets_at, heavy.as_deref())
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
        if self.current_tips(cx).is_empty() {
            self.tips_open = None;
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
        Some(if starts("context:") || starts("large-context:") || starts("cache-cold:") {
            if self.busy() {
                return None;
            }
            ("Compact now", "Sends /compact to shrink the context", TipAct::Send("/compact"))
        } else if key == "fast-mode" {
            ("Turn off fast", "Applies from the next request", TipAct::FastOff)
        } else if key == "ultracode" {
            if self.busy() {
                return None;
            }
            ("Turn off Ultracode", "Applies from your next message", TipAct::UltracodeOff)
        } else if starts("effort:") {
            ("Change effort", "Opens the effort picker", TipAct::Effort)
        } else if starts("polling:") {
            ("Ask to use background", "Puts a request in the message box (not sent yet)", TipAct::Prefill("Don't poll with sleep: run long commands in the background and wait to be notified."))
        } else if starts("pace:") {
            ("Change model", "Opens the model picker", TipAct::Model)
        } else if starts("mcp-unused:") {
            ("Open Extensions", "Opens Settings > Extensions to disable unused servers", TipAct::Extensions)
        } else if starts("long-files:") {
            ("Ask to split", "Puts a request in the message box (not sent yet)", TipAct::Prefill("Split the long files you edited into smaller modules, one concern per file, without changing behavior."))
        } else if starts("bulky:") {
            ("Ask to trim", "Puts a request in the message box (not sent yet)", TipAct::Prefill("Trim my CLAUDE.md / AGENTS.md: keep what every session needs and move rarely needed parts into separate docs."))
        } else if starts("reads:") {
            ("Ask for ranged reads", "Puts a request in the message box (not sent yet)", TipAct::Prefill("Stop re-reading whole files: use Grep, or read only the line ranges you need."))
        } else if starts("output:") {
            ("Ask for short output", "Puts a request in the message box (not sent yet)", TipAct::Prefill("From now on keep tool output small: filter, limit lines, or use quiet flags."))
        } else if starts("subagents:") {
            ("Ask to work directly", "Puts a request in the message box (not sent yet)", TipAct::Prefill("Work on this directly instead of launching sub-agents."))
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
            TipAct::Model => self.pop = Some(Pop::Model),
            TipAct::Effort => self.pop = Some(Pop::Effort),
            TipAct::FastOff => {
                if self.fast_on() {
                    self.toggle_fast(cx);
                }
            }
            TipAct::UltracodeOff => {
                if self.ultracode {
                    self.toggle_ultracode(cx);
                }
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

    /// X9.4: open a new session in this folder with a seed built from this one's records, put in the message box for the
    /// user to read and edit (never sent automatically). This session is parked untouched and stays resumable.
    pub(super) fn handoff(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let users: Vec<&str> = self.transcript.items.iter().filter_map(|i| match i { Item::User { text } => Some(text.as_str()), _ => None }).collect();
        let (Some(task), Some(latest)) = (users.first().copied(), users.last().copied()) else { return };
        let mut files: Vec<String> = self.edited.values().flat_map(|c| c.files.iter().map(|f| f.0.display().to_string())).collect();
        files.sort();
        files.dedup();
        let todos = self.todos();
        let failed = self.transcript.items.iter().rev().find_map(|i| match i {
            Item::Tool(t) if t.status == ToolStatus::Error => Some((t.name.clone(), t.input.as_ref().map(tool_what).unwrap_or_default(), t.result.clone().unwrap_or_default())),
            _ => None,
        });
        let original = self.current_session_id();
        let title = self.title_for(&self.transcript, original.clone());
        let text = crate::handoff::seed(&crate::handoff::Input { task, latest, files: &files, todos: &todos, failure: failed.as_ref().map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str())), original: original.as_deref() });
        let cwd = self.cwd.clone();
        self.new_session(cwd, cx);
        self.transcript.push_notice(Notice::Info(format!("Handed off from \"{title}\". The summary below is in the message box: edit it, then send. The original session is untouched in the sidebar.")));
        self.composer.update(cx, |c, cx| c.set_text(&text, cx));
        w.focus(&self.composer.focus_handle(cx));
        cx.notify();
    }

    /// The list opened from the tips chip: every tip in full, each with Dismiss.
    pub(super) fn tips_popover(&self, pos: Point<Pixels>, tips: &[crate::tips::Tip], cx: &mut Context<Self>) -> impl IntoElement {
        let rows = tips.iter().enumerate().map(|(i, t)| {
            let key = t.key.clone();
            let rewind = t.key.strip_prefix(crate::tips::FAILED_RUN_KEY).and_then(|id| self.failed_run_rewind(id)).filter(|_| !self.busy());
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(ui::radius(8.))
                .bg(theme::panel())
                .child(div().flex().gap_1p5().child(div().flex_none().child(ui::glyph(if t.warn { "⚠" } else { "💡" }, 14., if t.warn { theme::warn() } else { theme::dim() }))).child(div().flex_1().min_w_0().child(t.text.clone())))
                .child(
                    div().flex().justify_end().gap_1().children((!self.busy() && ["context:", "large-context:", "cache-cold:"].iter().any(|p| t.key.starts_with(p))).then(|| {
                        ui::button(("tip-handoff", i), "Hand off (experimental)", Kind::Ghost)
                            .text_xs()
                            .tooltip(ui::tip("Starts a new session with a summary built from this one's records (task, files, todos, last failure) in the message box to edit. This session stays as it is in the sidebar."))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                cx.stop_propagation();
                                this.tips_open = None;
                                this.handoff(w, cx);
                            }))
                    })).children(self.tip_action(&t.key).map(|(label, tip, act)| {
                        ui::button(("tip-act", i), label, Kind::Primary).text_xs().tooltip(ui::tip(tip)).on_click(cx.listener(move |this, _, w, cx| {
                            cx.stop_propagation();
                            this.tips_open = None;
                            this.run_tip_action(act, w, cx);
                        }))
                    })).children(rewind.map(|(anchor, text)| {
                        ui::button(("tip-rewind", i), "Rewind and add note", Kind::Primary)
                            .text_xs()
                            .tooltip(ui::tip("Opens the message that started this turn with a note on what failed. Edit it, then Save and resend: the failed calls leave the context."))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                cx.stop_propagation();
                                this.tips_open = None;
                                this.open_edit(&anchor, &text, w, cx);
                            }))
                    })).child(
                        ui::button(("tip-dismiss", i), "Dismiss", Kind::Ghost)
                            .text_xs()
                            .tooltip(ui::tip("Hide this tip; it comes back only for something new"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.dismiss_tip(key.clone(), cx);
                            })),
                    ),
                )
        });
        let card = div()
            .id("tips-popover")
            .occlude()
            .w(px(380.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1p5()
            .p_2()
            .rounded(ui::radius(12.))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::border())
            .shadow(theme::elevation(2))
            .text_xs()
            .child(div().px_1().text_color(theme::dim()).child("Ways to save usage and time in this session"))
            .children(rows)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.tips_open = None;
                this.tips_closed_at = Some(Instant::now());
                cx.notify();
            }));
        deferred(anchored().position(pos).snap_to_window_with_margin(px(8.)).child(card)).with_priority(2)
    }
}

/// What a tool call was asked, in a few words: the command, path or pattern.
fn tool_what(input: &Value) -> String {
    ["command", "file_path", "pattern", "path", "url", "query"].iter().find_map(|k| input.get(*k).and_then(Value::as_str)).unwrap_or("").to_owned()
}
