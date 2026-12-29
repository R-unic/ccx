//! Transcript rows: one virtualized list row per Markdown block or tool call, tool runs, and the empty state.

use super::*;

/// `ListState::splice` moves the view to the start of the replaced range when the top row is inside it. The rows spliced
/// here are only re-measured, so the view stays where it was.
pub(super) fn splice_keeping_top(list: &ListState, old: std::ops::Range<usize>, count: usize) {
    let top = list.logical_scroll_top();
    let end = old.start + count;
    let inside = old.contains(&top.item_ix);
    list.splice(old, count);
    if inside && top.item_ix < end {
        list.scroll_to(top);
    }
}

#[cfg(test)]
mod splice_tests {
    use super::*;

    // `super::*` brings in `gpui::test`, which recurses on a plain `#[test]`.
    #[::core::prelude::v1::test]
    fn re_measuring_keeps_the_scroll_position() {
        let list = ListState::new(10, ListAlignment::Top, px(0.));
        list.scroll_to(ListOffset { item_ix: 6, offset_in_item: px(12.) });
        splice_keeping_top(&list, 2..10, 9);
        let top = list.logical_scroll_top();
        assert_eq!((top.item_ix, top.offset_in_item), (6, px(12.)));
        // The top row is gone: fall back to where the replaced range starts.
        splice_keeping_top(&list, 2..11, 1);
        assert_eq!(list.logical_scroll_top().item_ix, 2);
    }
}

/// The file a finished Edit/MultiEdit call changed, and whether a subagent made it. Calls that failed, still run or
/// save a memory return None: they keep their own row. So does Write, which replaces the file.
fn edit_target(item: &Item) -> Option<(&str, bool)> {
    let Item::Tool(t) = item else { return None };
    if !matches!(t.name.as_str(), "Edit" | "MultiEdit") || t.status != ToolStatus::Done || ccx_session::memory_op(&t.name, t.input.as_ref()).is_some() {
        return None;
    }
    Some((t.input.as_ref()?.get("file_path")?.as_str()?, t.nested))
}

/// True when item `ix` is drawn as part of the card of an earlier edit: the call right before it changed the same file.
fn folded_edit(items: &[Item], ix: usize) -> bool {
    let target = items.get(ix).and_then(edit_target);
    target.is_some() && ix > 0 && edit_target(&items[ix - 1]) == target
}

/// How many back-to-back edits of one file the card at item `ix` stands for (1 for any other item).
fn edit_count(items: &[Item], ix: usize) -> usize {
    1 + (ix + 1..items.len()).take_while(|&i| folded_edit(items, i)).count()
}

impl ChatView {
    /// Tells `file_links` which folder and files the paths on screen belong to. Called on every frame.
    pub(super) fn link_files(&mut self) {
        let key = (self.uid, self.transcript.items.len());
        if self.linked_files.0 != key {
            let named = self.transcript.items.iter().filter_map(|i| if let Item::Tool(t) = i { t.input.as_ref() } else { None });
            let files = named.filter_map(|v| v.get("file_path").or_else(|| v.get("notebook_path"))?.as_str()).map(PathBuf::from).collect();
            self.linked_files = (key, Rc::new(files));
        }
        crate::file_links::set_context(&self.cwd, &self.linked_files.1);
    }

    /// The diff of the `count` edits starting at item `ix` as one file's hunks, cached until another edit joins them.
    fn merged_preview(&mut self, ix: usize, count: usize) -> Option<Rc<EditPreview>> {
        let Item::Tool(head) = &self.transcript.items[ix] else { return None };
        let key = format!("{}+{count}", head.id);
        if let Some(p) = self.previews.get(&key) {
            return p.clone();
        }
        let mut all: Option<EditPreview> = None;
        for item in &self.transcript.items[ix..ix + count] {
            let Item::Tool(t) = item else { continue };
            let Some(p) = t.input.as_ref().and_then(|i| preview_for_tool(&t.name, i)) else { continue };
            match &mut all {
                None => all = Some(p),
                Some(a) => {
                    a.diff.added += p.diff.added;
                    a.diff.removed += p.diff.removed;
                    a.diff.too_large |= p.diff.too_large;
                    a.diff.hunks.extend(p.diff.hunks);
                }
            }
        }
        let all = all.map(Rc::new);
        self.previews.insert(key, all.clone());
        all
    }

    /// Diff for an Edit/Write/MultiEdit input, cached per tool call.
    pub(super) fn preview(&mut self, id: &str, name: &str, input: &Value) -> Option<Rc<EditPreview>> {
        self.previews.entry(id.to_owned()).or_insert_with(|| preview_for_tool(name, input).map(Rc::new)).clone()
    }

    pub(super) fn render_row(&mut self, ix: usize, _w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let item_ix = self.starts.partition_point(|&s| s <= ix) - 1;
        let block_ix = ix - self.starts[item_ix];
        // Cached per tool call; the cache hit path allocates nothing (no input JSON clone, no id String).
        let edits = edit_count(&self.transcript.items, item_ix);
        let preview = match &self.transcript.items[item_ix] {
            Item::Tool(t) if t.expanded && edits > 1 => self.merged_preview(item_ix, edits),
            Item::Tool(t) if t.expanded => match (self.previews.get(t.id.as_str()), &t.input) {
                (Some(p), _) => p.clone(),
                (None, Some(input)) => {
                    let p = preview_for_tool(&t.name, input).map(Rc::new);
                    self.previews.insert(t.id.clone(), p.clone());
                    p
                }
                (None, None) => None,
            },
            _ => None,
        };
        // A finished task list card shows even when the call that started it is folded into a collapsed run.
        let hidden = self.tool_hidden(item_ix) || folded_edit(&self.transcript.items, item_ix);
        let tasks = self.task_card(item_ix, cx);
        if hidden && tasks.is_none() {
            return div().into_any_element();
        }
        let inner: AnyElement = match &self.transcript.items[item_ix] {
            Item::Tool(_) | Item::Thinking { .. } if hidden => div().into_any_element(),
            Item::User { text } => {
                let anchor = self.user_anchors.get(&item_ix).cloned();
                let g = format!("user-{item_ix}");
                let copied = self.copied.is_some_and(|(i, t)| i == item_ix && t.elapsed() < Duration::from_millis(1500));
                let action = |id: (&'static str, usize), label: &'static str, color: Hsla| {
                    div()
                        .id(id)
                        .flex_none()
                        .px_2()
                        .py(px(2.))
                        .rounded(ui::radius(6.))
                        .text_xs()
                        .text_color(theme::dim())
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::hover_bg()).text_color(theme::text()))
                        .active(|s| s.opacity(0.7))
                        .child(ui::spaced_glyph(label, 12., color))
                };
                let thumbs = self.user_images.get(&item_ix).cloned().map(|set| {
                    let mut strip = div().flex().flex_wrap().justify_start().gap_2().max_w(relative(0.85));
                    for (n, s) in set.iter().enumerate() {
                        strip = strip.child(self.thumbnail(format!("user-thumb-{item_ix}-{n}"), s, super::images::user_thumb_size(s.w, s.h), cx));
                    }
                    strip
                });
                let t_copy = text.clone();
                let mut actions = div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .invisible()
                    .group_hover(g.clone(), |s| s.visible())
                    .when(copied, |d| d.visible())
                    .children(self.transcript.tokens.get(&item_ix).map(|n| token_tip(*n)))
                    .child(action(("copy-msg", item_ix), if copied { "✓ Copied" } else { "⧉ Copy" }, if copied { theme::ok() } else { theme::dim() }).when(copied, |d| d.text_color(theme::ok())).on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(t_copy.clone()));
                        this.copied = Some((item_ix, Instant::now()));
                        cx.notify();
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(Duration::from_millis(1600)).await;
                            let _ = this.update(cx, |_, cx| cx.notify());
                        })
                        .detach();
                    })));
                // Edit and rewind continue from an earlier message in a fork: only agents with `resume_at` can.
                if let Some(a) = anchor.filter(|_| self.agent.capabilities().resume_at) {
                    let (a1, t) = (a.clone(), text.clone());
                    actions = actions
                        .child(action(("edit", item_ix), "✎ Edit", theme::dim()).on_click(cx.listener(move |this, _, w, cx| this.open_edit(&a1, &t, w, cx))))
                        .child(action(("rewind", item_ix), "↺ Rewind", theme::dim()).on_click(cx.listener(move |this, _, _, cx| this.open_rewind(&a, cx))));
                }
                let when = self.transcript.times.get(item_ix).map(|t| ccx_log::local_past(*t, std::time::SystemTime::now()));
                div()
                    .group(g)
                    .w_full()
                    .pt_3()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_1()
                    .child(speaker("You", "", when, true))
                    .children(thumbs)
                    .when(!text.trim().is_empty(), |d| {
                        // A flat, washed-out accent card whose outline follows its rounded corners, left-aligned like the
                        // reply it starts.
                        d.child(
                            div()
                                .max_w(relative(0.94))
                                .px_4()
                                .py_2p5()
                                .rounded(ui::radius(14.))
                                .border_1()
                                .border_color(theme::accent().opacity(0.28))
                                .bg(theme::user_bg())
                                .text_color(theme::user_text())
                                .child(self.user_text_el(ix, item_ix, text)),
                        )
                    })
                    .child(actions)
                    .into_any_element()
            }
            Item::Peer { name, text } => self.peer_row(ix, item_ix, name, text, cx),
            Item::Text { md, nested, streaming } => {
                let nested = *nested;
                let c = md.committed().len();
                let block = if block_ix < c { Some(&*md.committed()[block_ix]) } else { md.tail().get(block_ix - c) };
                let last = block_ix + 1 == c + md.tail().len();
                let tokens = self.transcript.tokens.get(&item_ix).copied().filter(|_| last && !nested && !*streaming);
                match block {
                    Some(b) => {
                        let row = div()
                            .w_full()
                            .px_1()
                            .text_color(theme::chat_text())
                            .when(nested, |d| d.text_color(theme::dim()))
                            .child(render_one(b, ix));
                        match tokens {
                            Some(n) => row
                                .id(("reply", ix))
                                .relative()
                                .on_mouse_move(cx.listener(move |this, _, _, cx| this.hover_reply(ix, true, cx)))
                                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                                    if !*over {
                                        this.hover_reply(ix, false, cx)
                                    }
                                }))
                                .children(self.token_note(ix, n))
                                .into_any_element(),
                            None => row.into_any_element(),
                        }
                    }
                    None => div().into_any_element(),
                }
            }
            Item::Thinking { text } => {
                let live = self.busy() && item_ix + 1 == self.transcript.items.len();
                let open = self.thinking_open.contains(&item_ix);
                // Summaries arrive as light markdown ("**Heading**" then prose); show them as plain prose.
                let shown = SharedString::from(text.replace("**", "").trim().to_owned());
                let words = shown.split_whitespace().count();
                // The API can omit thinking text (only a signature arrives): then there is nothing to open.
                let empty = words == 0;
                let open = open && !empty;
                let tail: String = shown.chars().rev().take(120).collect::<Vec<_>>().into_iter().rev().collect();
                let t = shown.clone();
                // How long it took, when the stream was watched (not for rows loaded from history).
                let took = self.transcript.think_secs.get(&item_ix).map(|s| if *s < 1.0 { format!("{s:.1}s") } else { super::cards::format_elapsed(Duration::from_secs_f32(*s)) });
                let label: AnyElement = if live {
                    ui::breathing(div().flex_none().child("Thinking…"), ("think-live", item_ix)).into_any_element()
                } else if empty {
                    div().flex_none().child(took.map_or("Thought".to_owned(), |t| format!("Thought  ·  {t}"))).into_any_element()
                } else {
                    let words = format!("{words} word{}", if words == 1 { "" } else { "s" });
                    div().flex_none().child(took.map_or(format!("Thought  ·  {words}"), |t| format!("Thought  ·  {words}  ·  {t}"))).into_any_element()
                };
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_xs()
                    .text_color(theme::thinking_text())
                    .child(
                        div()
                            .id(("think", item_ix))
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded(ui::radius(8.))
                            .when(!empty, |d| d.cursor_pointer().hover(|s| s.bg(theme::hover_bg()).text_color(theme::text())))
                            .child(label)
                            .children((live && !open).then(|| div().flex_1().min_w_0().truncate().italic().child(ui::ellipsis(tail.replace('\n', " ")))))
                            .children((!empty).then(|| div().flex_none().w(px(10.)).child(ui::glyph(if open { "▾" } else { "▸" }, 10., theme::dim()))))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if empty {
                                    return;
                                }
                                if !this.thinking_open.remove(&item_ix) {
                                    this.thinking_open.insert(item_ix);
                                }
                                // Re-measure this row.
                                let r = this.starts[item_ix];
                                splice_keeping_top(&this.list, r..r + 1, 1);
                                cx.notify();
                            })),
                    )
                    .children(open.then(|| {
                        // The bar is exactly as tall as the text: no vertical padding, a line height that fits text_xs.
                        let paths = crate::file_links::find(&t).to_vec();
                        let styled = StyledText::new(t.clone()).with_highlights(crate::file_links::colored(&paths));
                        div().ml_3().pl_3().border_l_2().border_color(theme::border()).italic().line_height(rems(1.15)).child(select::text((ix, 0), styled, t).links(paths))
                    }))
                    .into_any_element()
            }
            Item::Tool(t) => {
                let row = self.tool_row(item_ix, t, preview.as_deref(), cx);
                match self.run_header(item_ix, cx) {
                    Some(h) => {
                        let collapsed = !self.runs_open.contains(&item_ix);
                        let shown = !collapsed || super::agent_row::stays_visible(t);
                        // A collapsed run still shows what its tools looked at, like the official app.
                        let strip = collapsed.then(|| {
                            let (a, b) = self.run_bounds(item_ix);
                            let tools = self.transcript.items[a..=b].iter().filter_map(|i| if let Item::Tool(t) = i { Some(t) } else { None });
                            self.image_strip(item_ix, tools, 24., cx)
                        }).flatten();
                        div().w_full().flex().flex_col().gap_1().child(h).children(shown.then_some(row)).children(strip).into_any_element()
                    }
                    None => row,
                }
            }
            Item::Edited { anchor } => {
                let a = anchor.clone();
                self.edited_card(item_ix, &a, cx)
            }
            Item::Notice(Notice::Error(_)) if self.limit_row() == Some(item_ix) => self.limit_card(cx),
            Item::Notice(n) => {
                let (t, c, glyph) = match n {
                    Notice::Info(t) => (t.clone(), theme::dim(), "ℹ"),
                    Notice::Warn(t) => (t.clone(), theme::warn(), "◔"),
                    Notice::Error(t) => (t.clone(), theme::danger(), "⚠"),
                };
                // Left-aligned with the reply text and tool cards, with a slim accent bar instead of a centered pill.
                div()
                    .w_full()
                    .flex()
                    .py_0p5()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py(px(3.))
                            .rounded(ui::radius(6.))
                            .bg(c.opacity(0.06))
                            .border_l_2()
                            .border_color(c.opacity(0.6))
                            .text_xs()
                            .text_color(c)
                            .child(div().flex_none().child(ui::glyph(glyph, 13., c)))
                            .child(div().flex_1().min_w_0().child(t)),
                    )
                    .into_any_element()
            }
        };
        let inner = match tasks {
            Some(card) => div().w_full().flex().flex_col().gap_1().when(!hidden, |d| d.child(inner)).child(card).into_any_element(),
            None => inner,
        };
        let item = &self.transcript.items[item_ix];
        let nested = match item {
            Item::Text { nested, .. } => *nested,
            Item::Tool(t) => t.nested,
            _ => false,
        };
        // The first row of each reply gets a small byline naming the session's agent.
        let byline = block_ix == 0
            && !nested
            && item_ix > 0
            && matches!(self.transcript.items[item_ix - 1], Item::User { .. } | Item::Peer { .. })
            && matches!(item, Item::Text { .. } | Item::Thinking { .. } | Item::Tool(_));
        // User rows and the first row of a reply carry their time in a header; other rows keep it in the gutter.
        let headed = byline || matches!(item, Item::User { .. });
        let at = self.transcript.times.get(item_ix).copied();
        // The gutter has room for the time only; a header also has it for the date.
        let when = at.map(|t| if headed { ccx_log::local_past(t, std::time::SystemTime::now()) } else { ccx_log::local_hm(t) });
        let stamp = (block_ix == 0 && !nested && !headed && !matches!(item, Item::Tool(_) | Item::Edited { .. }))
            .then_some(when.clone())
            .flatten();
        let row = div()
            .w_full()
            .max_w(px(self.settings.width.px()))
            // What a spawned agent does is set in from the conversation, with an accent rail.
            .when(nested, |d| d.pl_6().border_l_2().border_color(theme::accent().opacity(0.45)))
            .when(byline, |d| d.pt_2().child(speaker(self.agent.name(), avatar_glyph(self.agent), when, false).pb_1()))
            .child(inner);
        // Times sit in a gutter at the far left of the transcript, level with the row's first line, so they never push
        // the message down. The gutter is mirrored on the right to keep the column centred.
        let outer = div()
            .relative()
            .w_full()
            .flex()
            .justify_center()
            .px(px(STAMP_GUTTER))
            .py(ui::dpx(3.))
            // Breathing room between the end of the conversation and the composer (and whatever sits above it).
            .when(ix + 1 == *self.starts.last().unwrap(), |d| d.pb(px(TAIL_PAD)))
            .children(stamp.map(|t| div().absolute().left_3().top(px(6.)).text_xs().text_color(theme::dim()).opacity(0.65).child(t)));
        if item_ix >= self.live_from && item_ix + 4 >= self.transcript.items.len() {
            outer.child(ui::enter(row, ("row-in", ix), 360, 8.)).into_any_element()
        } else {
            outer.child(row).into_any_element()
        }
    }

    /// First and last item index of the run of consecutive tool calls that item `ix` belongs to.
    pub(super) fn run_bounds(&self, ix: usize) -> (usize, usize) {
        let items = &self.transcript.items;
        // Thinking between tool calls belongs to the run; a run starts and ends on a tool.
        let is_tool = |i: usize| matches!(items.get(i), Some(Item::Tool(_)));
        let in_run = |i: usize| matches!(items.get(i), Some(Item::Tool(_) | Item::Thinking { .. }));
        let mut a = ix;
        while a > 0 && in_run(a - 1) {
            a -= 1;
        }
        while !is_tool(a) {
            a += 1;
        }
        let mut b = ix;
        while in_run(b + 1) {
            b += 1;
        }
        while !is_tool(b) {
            b -= 1;
        }
        (a, b)
    }

    /// True for a tool or thinking row inside a collapsed run (every row of the run but its header row).
    pub(super) fn tool_hidden(&self, ix: usize) -> bool {
        if !matches!(self.transcript.items.get(ix), Some(Item::Tool(_) | Item::Thinking { .. })) {
            return false;
        }
        // Spawned agents and memory saves stay visible inside a collapsed run.
        if let Some(Item::Tool(t)) = self.transcript.items.get(ix) {
            if super::agent_row::stays_visible(t) {
                return false;
            }
        }
        let items = &self.transcript.items;
        let in_run = |i: usize| matches!(items.get(i), Some(Item::Tool(_) | Item::Thinking { .. }));
        let mut s = ix;
        while s > 0 && in_run(s - 1) {
            s -= 1;
        }
        // First tool of the block; thinking before it stays visible.
        let Some(first) = (s..=ix).find(|&i| matches!(items[i], Item::Tool(_))) else { return false };
        if first >= ix || self.runs_open.contains(&first) {
            return false;
        }
        let (_, last) = self.run_bounds(first);
        ix <= last
    }

    /// Summary of a run of tool calls: "Read 4 files, ran 2 commands, 1 tool failed"; a kind with a call still
    /// running reads in the present tense ("Read 4 files, running 1 command…") and the header shows a spinner; the flags are (still running, any failed). None unless `ix` is the
    /// first tool of a run of two or more.
    pub(super) fn run_summary(&self, ix: usize) -> Option<(String, bool, bool)> {
        if !matches!(self.transcript.items.get(ix), Some(Item::Tool(_))) {
            return None;
        }
        let (a, b) = self.run_bounds(ix);
        if a != ix || b == a {
            return None;
        }
        // Per kind: (present verb, past verb, noun, plural noun, count, a call of this kind still running).
        let mut kinds = [
            ("spawning", "spawned", "agent", "agents", 0, false),
            ("reading", "read", "file", "files", 0, false),
            ("running", "ran", "search", "searches", 0, false),
            ("running", "ran", "command", "commands", 0, false),
            ("making", "made", "edit", "edits", 0, false),
            ("updating", "updated", "memory", "memories", 0, false),
            ("using", "used", "other tool", "other tools", 0, false),
            ("sending", "sent", "message", "messages", 0, false),
        ];
        let in_flight = self.tools_in_flight();
        let (mut live, mut failed) = (false, 0);
        for it in &self.transcript.items[a..=b] {
            let Item::Tool(t) = it else { continue };
            let running = t.status == ToolStatus::Running && in_flight;
            live |= running;
            failed += usize::from(t.status == ToolStatus::Error);
            let k = if ccx_session::transcript::spawn(&t.name, t.input.as_ref()).is_some() {
                0
            } else if ccx_session::memory_op(&t.name, t.input.as_ref()).is_some() {
                5
            } else if super::shell_edit::writes_files(&t.name, t.input.as_ref()) {
                4
            } else {
                match t.name.as_str() {
                    "Read" => 1,
                    "Grep" | "Glob" | "WebSearch" | "ToolSearch" => 2,
                    "Bash" | "PowerShell" => 3,
                    "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => 4,
                    "SendMessage" | "mcp__ccx-peers__send_message" => 7,
                    _ => 6,
                }
            };
            kinds[k].4 += 1;
            kinds[k].5 |= running;
        }
        let plural = |c: usize, one: &str, many: &str| format!("{c} {}", if c == 1 { one } else { many });
        // Only kinds with a call still running read in the present tense; the rest are done.
        let mut parts: Vec<String> = kinds
            .iter()
            .filter(|k| k.4 > 0)
            .map(|&(now, past, one, many, c, running)| format!("{} {}", if running { now } else { past }, plural(c, one, many)))
            .collect();
        if failed > 0 { parts.push(format!("{} failed", plural(failed, "tool", "tools"))); }
        let mut text = parts.join(", ");
        if let Some(c) = text.get(..1) { text = c.to_uppercase() + &text[1..]; }
        if live { text.push('…'); }
        Some((text, live, failed > 0))
    }

    /// The clickable header above a run of tool calls; clicking collapses or expands the run's cards.
    pub(super) fn run_header(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (text, live, failed) = self.run_summary(ix)?;
        let (_, end) = self.run_bounds(ix);
        let collapsed = !self.runs_open.contains(&ix);
        let lead: AnyElement = if live {
            ui::spinner(("run-spin", ix), theme::accent()).into_any_element()
        } else {
            let (mark, color) = if failed { ("✕", theme::danger()) } else { ("✓", theme::ok()) };
            div().flex_none().child(ui::glyph(mark, 12., color)).into_any_element()
        };
        Some(
            div()
                .id(("run-head", ix))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(ui::radius(8.))
                .text_xs()
                .text_color(theme::dim())
                .cursor_pointer()
                .hover(|s| s.bg(theme::hover_bg()).text_color(theme::text()))
                .child(lead)
                .child(div().flex_1().min_w_0().truncate().child(ui::ellipsis(text)))
                .child(div().flex_none().w(px(10.)).child(ui::glyph(if collapsed { "▸" } else { "▾" }, 10., theme::dim())))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.runs_open.remove(&ix) {
                        this.runs_open.insert(ix);
                    }
                    // Re-measure every row of the run: the cards after the header appear or vanish.
                    let (from, to) = (this.starts[ix], this.starts[(end + 1).min(this.starts.len() - 1)]);
                    splice_keeping_top(&this.list, from..to, to - from);
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// The token count of reply row `ix`, if it shows one now: in the margin right of the reply, level with its last
    /// line, so it takes no room and nothing moves when it comes or goes.
    fn token_note(&self, ix: usize, n: u64) -> Option<AnyElement> {
        let here = |&(uid, row, _): &(u64, usize, Instant)| (uid, row) == (self.uid, ix);
        let hovered = self.hovered_reply.as_ref().is_some_and(here);
        let fading = self.left_reply.as_ref().is_some_and(|l| here(l) && l.2.elapsed() < Duration::from_millis(TOKEN_FADE_MS));
        if !hovered && !fading {
            return None;
        }
        let note = div()
            .debug_selector(|| "reply-tokens".into())
            .absolute()
            .left_full()
            .bottom_0()
            .pl_1()
            .flex()
            .flex_col()
            .text_xs()
            // Tight, so the two lines are no taller than a one-line reply.
            .line_height(rems(0.75))
            .text_color(theme::dim())
            .child(n.to_string())
            .child(if n == 1 { "token" } else { "tokens" });
        Some(match hovered {
            true => ui::fade(note, ("reply-tokens-in", ix), TOKEN_DELAY_MS, TOKEN_FADE_MS, false),
            false => ui::fade(note, ("reply-tokens-out", ix), 0, TOKEN_FADE_MS, true),
        })
    }

    /// The pointer is on, or has left, reply row `ix`.
    fn hover_reply(&mut self, ix: usize, over: bool, cx: &mut Context<Self>) {
        if over != self.hovered_reply.is_some_and(|(uid, row, _)| (uid, row) == (self.uid, ix)) {
            self.leave_reply();
            if over {
                self.hovered_reply = Some((self.uid, ix, Instant::now()));
            }
            cx.notify();
        }
    }

    /// Ends the current hover. Only a count that had fully appeared fades out: one still on its way just goes, so a
    /// pointer gliding across the chat shows nothing.
    fn leave_reply(&mut self) {
        if let Some((uid, ix, since)) = self.hovered_reply.take() {
            if since.elapsed() >= Duration::from_millis(TOKEN_DELAY_MS + TOKEN_FADE_MS) {
                self.left_reply = Some((uid, ix, Instant::now()));
            }
        }
    }

    /// The chat can scroll a hovered reply away from a pointer that never moves, which `on_hover` does not hear.
    pub(super) fn drop_stale_hover(&mut self, pointer: Point<Pixels>) {
        let Some((uid, ix, _)) = self.hovered_reply else { return };
        let top = self.list.logical_scroll_top().item_ix;
        let above = ix < top && top < self.list.item_count();
        if uid != self.uid || above || self.list.bounds_for_item(ix).is_some_and(|b| !b.contains(&pointer)) {
            self.leave_reply();
        }
    }

    /// Whether the chat is scrolled to its end.
    pub(super) fn at_bottom(&self) -> bool {
        self.list.max_offset_for_scrollbar().height + self.list.scroll_px_offset_for_scrollbar().y <= px(4.)
    }

    pub(super) fn jump_pill(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.list.item_count() == 0 {
            return None;
        }
        let away = self.list.max_offset_for_scrollbar().height + self.list.scroll_px_offset_for_scrollbar().y;
        (away > px(240.)).then(|| {
            div().absolute().bottom_3().w_full().flex().justify_center().child(ui::enter(
                div()
                    .id("jump-latest")
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .px_4()
                    .py_1p5()
                    .rounded_full()
                    .cursor_pointer()
                    .text_xs()
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::border())
                    .text_color(theme::text())
                    .shadow(theme::elevation(2))
                    .hover(|s| s.border_color(theme::accent()))
                    .active(|s| s.opacity(0.8))
                    .child(ui::glyph("↓", 14., theme::text()))
                    .child("Jump to latest")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let n = this.list.item_count();
                        this.list.scroll_to_reveal_item(n.saturating_sub(1));
                        cx.notify();
                    })),
                "jump-in",
                260,
                10.,
            ))
        })
    }

    /// The chosen model runs locally through Ollama, so plan limits, cost and usage tips do not apply.
    pub(super) fn is_local_model(&self) -> bool {
        self.model.and_then(crate::local_models::local_name).is_some()
    }

    /// Context window size: what the CLI's `/context` report measures against (known before the first turn ends), else
    /// what it reported at the end of a turn (`modelUsage.contextWindow`, often 1M), else the last size any Claude
    /// session reported, else a guess from the model id. A hard-coded 200K made 293K look "over".
    pub(super) fn context_window(&self) -> u64 {
        let cap = self.settings.context_limit.map_or(u64::MAX, u64::from);
        self.model_window().min(cap)
    }

    fn model_window(&self) -> u64 {
        // ChatGPT and local models have windows of their own, which say nothing about Claude's, or the other way round.
        let claude = self.agent == ccx_session::Agent::Claude && !self.is_local_model();
        // The report first: `modelUsage` takes the largest window of all models used, sub-agents' included.
        // Only Claude answers it: one left over from before a switch says nothing about another agent.
        let report = self.transcript.context_usage.as_ref().filter(|_| claude).map(|u| u.max).filter(|m| *m > 0);
        let reported = report.unwrap_or(self.transcript.context_window);
        if reported > 0 {
            if claude {
                LAST_WINDOW.with(|w| w.set(reported));
            }
            return reported;
        }
        let known = LAST_WINDOW.with(|w| w.get());
        if claude && known > 0 {
            return known;
        }
        let m = self.transcript.init.as_ref().map_or("", |i| i.model.as_str());
        if m.contains("[1m]") || m.contains("-1m") { 1_000_000 } else { 200_000 }
    }

    /// Share of the context window the latest prompt filled, 0.0 to 1.0 (None before the first reply).
    pub(super) fn context_fraction(&self) -> Option<f32> {
        (self.transcript.context_tokens > 0).then(|| (self.transcript.context_tokens as f32 / self.context_window() as f32).min(1.0))
    }

    /// A Running tool is really in flight while the process is alive: `result` aborts leftovers, and turns the process
    /// starts itself (background-task wake-ups) never set `busy`, so `busy()` alone shows a live command as finished.
    pub(super) fn tools_in_flight(&self) -> bool {
        self.busy() || self.session.as_ref().is_some_and(|s| s.is_alive())
    }

    /// V4.2: move a long-running Bash call to the background. The CLI answers the call at once, so the turn goes on.
    pub(super) fn background_tool(&mut self, tool_use_id: &str, cx: &mut Context<Self>) {
        if !self.session.as_ref().is_some_and(|s| s.is_alive()) {
            return cx.notify();
        }
        // A build can sit in the build-lock hook behind another session's build, and the CLI cannot detach a call
        // that has not started: let the hook run it now.
        let may_wait = self.settings.build_lock && self.holds_build_lock(tool_use_id);
        if may_wait && !cfg!(test) {
            if let Some(dir) = crate::guard::Store::default_dir() {
                crate::build_lock::stop_waiting(&dir, tool_use_id);
            }
        }
        // Ask at once: most builds are not waiting and detach right away.
        if let Some(Err(e)) = self.session.as_ref().map(|s| s.background_tool(tool_use_id)) {
            self.toast(Notice::Error(format!("Could not move the command to the background: {e}")));
            return cx.notify();
        }
        self.bg_asked.insert(tool_use_id.to_owned());
        let id = tool_use_id.to_owned();
        cx.spawn(async move |this, cx| {
            // One that was waiting starts a moment later, so ask again until its result lands.
            let mut waited = 0;
            for at in if may_wait { &BG_RETRY_MS[..] } else { &[] } {
                cx.background_executor().timer(Duration::from_millis(at - waited)).await;
                waited = *at;
                let again = this.update(cx, |this, _| {
                    let running = this.transcript.items.iter().rev().any(|i| matches!(i, Item::Tool(t) if t.id == id && t.status == ToolStatus::Running));
                    running && this.session.as_ref().is_some_and(|s| s.background_tool(&id).is_ok())
                });
                if !again.unwrap_or(false) {
                    break;
                }
            }
            // Still running after this: the request was refused or lost, so offer the button again.
            cx.background_executor().timer(BG_PENDING).await;
            let _ = this.update(cx, |this, cx| {
                this.bg_asked.remove(&id);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn tool_row(&self, item_ix: usize, t: &ToolItem, preview: Option<&EditPreview>, cx: &mut Context<Self>) -> AnyElement {
        let (label, color) = match t.status {
            ToolStatus::Running => ("Running", theme::accent()),
            ToolStatus::AwaitingPermission if t.name == ask::ASK_TOOL => ("Needs your answer", theme::warn()),
            ToolStatus::AwaitingPermission if t.name == plan::PLAN_TOOL => ("Plan ready for review", theme::warn()),
            ToolStatus::AwaitingPermission => ("Needs approval", theme::warn()),
            ToolStatus::Done => ("Done", theme::ok()),
            ToolStatus::Error => ("Error", theme::danger()),
            ToolStatus::Aborted => ("Stopped", theme::dim()),
        };
        let (mut glyph, mut gcolor) = tool_glyph(&t.name);
        // Memory writes get their own accent row ("Memory saved  commit-after-tests") so they never go unnoticed.
        let memory = ccx_session::memory_op(&t.name, t.input.as_ref()).map(|(op, target)| {
            let (index, title) = ccx_session::memory_title(op, &target);
            (op.label(index), title)
        });
        if memory.is_some() {
            (glyph, gcolor) = ("✦", theme::accent());
        }
        // Plain sentence for the row ("Changed Budget.xlsx"); the raw tool name and input stay in the tooltip and body.
        let phase = match t.status {
            ToolStatus::Running | ToolStatus::AwaitingPermission => ccx_session::transcript::Phase::Running,
            _ => ccx_session::transcript::Phase::Done,
        };
        let plain = ccx_session::transcript::plain_action(&t.name, t.input.as_ref(), phase);
        let status: AnyElement = match t.status {
            ToolStatus::Running if self.tools_in_flight() => div().flex().flex_none().items_center().gap_1().text_xs().text_color(color).child(ui::spinner(("tool-spin", item_ix), color)).child(label).into_any_element(),
            ToolStatus::AwaitingPermission => div().flex_none().text_xs().text_color(color).child(label).into_any_element(),
            ToolStatus::Done => div().flex_none().child(ui::glyph("✓", 12., color)).into_any_element(),
            _ => div().flex_none().px_1p5().rounded(ui::radius(6.)).bg(color.opacity(0.12)).text_xs().text_color(color).child(label).into_any_element(),
        };
        let detail = t.result.as_deref().filter(|_| t.status == ToolStatus::Error && !t.expanded).and_then(|r| r.lines().next()).map(str::to_owned);
        // Collapsed calls are one slim line, like the "Thought" and run-summary rows; the card frame only appears when
        // the call is open or waiting for a decision. A spawned agent always gets one, tinted.
        let spawned = ccx_session::transcript::spawn(&t.name, t.input.as_ref());
        let framed = t.expanded || t.status == ToolStatus::AwaitingPermission || spawned.is_some();
        let edits = edit_count(&self.transcript.items, item_ix);
        // The file the call is about is a link on its name in the sentence: a click there opens the file and leaves the
        // card as it is.
        let file = t.input.as_ref().and_then(|v| v.get("file_path").or_else(|| v.get("notebook_path"))?.as_str());
        let sentence = memory.as_ref().map_or_else(|| plain.as_ref().map_or_else(|| t.name.clone(), |p| p.0.clone()), |m| m.0.to_owned());
        let named = file.filter(|_| memory.is_none()).and_then(|f| {
            let name = f.rsplit(['/', '\\']).next().filter(|n| !n.is_empty())?;
            Some((sentence.strip_suffix(name)?.trim_end().to_owned(), name.to_owned(), f))
        });
        let title: AnyElement = match named {
            Some((verb, name, f)) => div().flex().gap_1().child(verb).child(crate::file_links::whole_link(("tool-file", item_ix), f, name)).into_any_element(),
            None => sentence.into_any_element(),
        };
        let parts = match &spawned {
            Some(s) => self.agent_header(item_ix, t, s),
            None => vec![
                div().w(px(if framed { 22. } else { 16. })).flex_none().flex().justify_center().child(ui::glyph(glyph, 14., gcolor)).into_any_element(),
                div().flex_none().font_weight(FontWeight::SEMIBOLD).when(!framed, |d| d.text_color(if memory.is_some() { theme::accent() } else { theme::text() })).child(title).into_any_element(),
                div().flex_1().min_w_0().truncate().text_xs().text_color(theme::dim()).font_family(ui::MONO).child(ui::ellipsis(memory.as_ref().map_or_else(|| if plain.as_ref().is_some_and(|p| p.1) { String::new() } else { t.summary.clone() }, |m| m.1.clone()))).into_any_element(),
            ]
            .into_iter()
            .chain((edits > 1).then(|| div().flex_none().text_xs().text_color(theme::dim()).child(format!("{edits} edits")).into_any_element()))
            .chain(preview.map(|p| tool_card::counts(&p.diff).into_any_element()))
            .chain([status])
            .collect(),
        };
        let header = div()
            .id(("tool", item_ix))
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .tooltip(ui::tip_owned(format!("{} {}", t.name, t.summary).trim().to_owned()))
            .children(parts)
            .child(div().flex_none().w(px(10.)).child(ui::glyph(if t.expanded { "▾" } else { "▸" }, 10., theme::dim())))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.transcript.toggle_tool(item_ix);
                // Only this row changes height; the others keep their measurements.
                let r = this.starts[item_ix];
                splice_keeping_top(&this.list, r..r + 1, 1);
                cx.notify();
            }));
        let body = t.expanded.then(|| {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .pt_1()
                .pl(px(30.))
                .child(tool_card::input_body(&format!("tool-{}-{item_ix}", self.uid), &t.name, t.input.as_ref(), preview))
                // A merged card leaves out the results: each only says its edit applied. A background agent's result is
                // only the CLI's internal launch notice.
                .children(t.result.as_deref().filter(|r| edits == 1 && !(spawned.is_some() && ccx_session::transcript::background_agent_id(r).is_some())).map(|r| tool_card::result_body(&format!("tool-{}-{item_ix}", self.uid), r, t.status == ToolStatus::Error, tool_card::result_lang(&t.name, t.input.as_ref()))))
        });
        let card = div().id(("tool-card", item_ix)).w_full().flex().flex_col();
        let card = if framed {
            let (bg, edge, hover_bg, hover_edge) = if spawned.is_some() {
                (theme::accent().opacity(0.08), theme::accent().opacity(0.5), theme::accent().opacity(0.13), theme::accent())
            } else {
                (theme::panel(), theme::border(), theme::hover_bg(), theme::dim().opacity(0.35))
            };
            card.gap_1()
                .pl_1p5()
                .pr_3()
                .py(px(5.))
                .rounded(ui::radius(12.))
                .border_1()
                .text_sm()
                .bg(bg)
                .border_color(if t.status == ToolStatus::AwaitingPermission { theme::warn().opacity(0.5) } else { edge })
                .hover(move |s| s.bg(hover_bg).border_color(hover_edge))
        } else {
            card.px_2().py(px(2.)).rounded(ui::radius(8.)).text_xs().text_color(theme::dim()).hover(|s| s.bg(theme::hover_bg()))
        };
        let strip = self.image_strip(item_ix, [t], if framed { 30. } else { 24. }, cx);
        // The user's answers to an AskUserQuestion show under the row without opening it.
        let answers = (t.name == ask::ASK_TOOL && t.status == ToolStatus::Done && !t.expanded)
            .then(|| t.result.as_deref().map(ask::answers_from_result).unwrap_or_default())
            .filter(|a| !a.is_empty())
            .map(|a| {
                div().pl(px(24.)).flex().flex_col().gap_0p5().text_xs().children(a.into_iter().map(|(q, a)| {
                    div().flex().gap_1p5().child(div().flex_none().max_w(px(280.)).truncate().text_color(theme::dim()).child(ui::ellipsis(q))).child(div().flex_1().min_w_0().text_color(theme::text()).font_weight(FontWeight::SEMIBOLD).child(a))
                }))
            });
        // Only on an opened call, so a collapsed one stays a single slim line.
        let offer = t.expanded && bg_offer(&t.name, t.status, t.started.elapsed(), self.settings.bg_hint) && self.tools_in_flight();
        let bg_button = offer.then(|| {
            let id = t.id.clone();
            let asked = self.bg_asked.contains(&id);
            let button = ui::button(("tool-bg", item_ix), if asked { "Moving to background…" } else { "Run in background" }, ui::Kind::Secondary)
                .px_2()
                .py(px(1.))
                .rounded(ui::radius(6.))
                .text_xs()
                .when(asked, |b| b.cursor_default().opacity(0.6))
                .when(!asked, |b| b.on_click(cx.listener(move |this, _, _, cx| this.background_tool(&id, cx))));
            // A flex row keeps the button at its content width instead of stretching across the card.
            div().pl(px(30.)).flex().child(button)
        });
        // Auto mode's classifier refused the call: offer the narrowest allow rule right on the row, so the user decides
        // instead of Claude being told to stop and explain.
        // Hidden once an allow rule covers the call (the cached rule set is invalidated when the button writes one).
        let allowed = |input: &serde_json::Value| matches!(self.rule_set().decide(&ccx_config::rules::Call::from_input(&t.name, input), &self.rule_ctx()), ccx_config::rules::Decision::Rule { behavior: ccx_config::rules::Behavior::Allow, .. });
        let denied_input = t.input.as_ref().filter(|i| t.denied_by_classifier() && !crate::term_mcp::is_write_tool(&t.name) && !allowed(i));
        let allow_offer = denied_input.and_then(|i| ccx_config::rules::suggest(&t.name, i).map(|s| (s, ccx_config::rules::suggest_broad(&t.name, i)))).map(|(exact, broad)| {
            let rule_button = |id: &'static str, label: &'static str, s: &ccx_config::rules::Suggestion| {
                let rule = s.rule.clone();
                ui::button((id, item_ix), label, ui::Kind::Secondary)
                    .px_2()
                    .py(px(1.))
                    .rounded(ui::radius(6.))
                    .tooltip(ui::tip_owned(format!("Writes {} to .claude/settings.local.json ({})", s.rule, s.covers)))
                    .on_click(cx.listener(move |this, _, _, cx| match this.always_allow(&rule, cx) {
                        Ok(()) => this.transcript.push_notice(Notice::Info(format!("Allow rule added: {rule}. Ask {} to retry; undo it in Settings > Permissions.", this.agent.name()))),
                        Err(e) => this.toast(Notice::Error(format!("Could not save the rule: {e}"))),
                    }))
            };
            let exact_button = rule_button("tool-allow-rule", "Add allow rule", &exact);
            let broad_button = broad.as_ref().map(|b| rule_button("tool-allow-similar", "Allow similar calls", b));
            div()
                .pl(px(if framed { 30. } else { 24. }))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .text_xs()
                .child(div().text_color(theme::dim()).child("Auto mode blocked this."))
                .child(exact_button)
                .children(broad_button)
                .child(div().font_family(ui::MONO).text_color(theme::dim()).child(ui::ellipsis(broad.map_or(exact.rule.clone(), |b| format!("{}  or  {}", exact.rule, b.rule)))))
        });
        card.child(header)
            .children(allow_offer)
            .children(bg_button)
            .children(answers)
            .children(detail.map(|d| div().pl(px(if framed { 30. } else { 24. })).text_xs().text_color(theme::danger()).truncate().child(ui::ellipsis(d))))
            .children(body)
            .children(strip)
            .into_any_element()
    }

    /// Text of a sent message: `/command` and `@file` tokens are highlighted and show what they are on hover.
    fn user_text_el(&self, ix: usize, item_ix: usize, text: &str) -> AnyElement {
        let shared = SharedString::from(text.to_owned());
        let paths = crate::file_links::find(text).to_vec();
        let st = StyledText::new(shared.clone()).with_highlights(combine_highlights(mention_runs(text), crate::file_links::colored(&paths)).collect::<Vec<_>>());
        let ranges = super::mention_tip::mention_ranges(text);
        if ranges.is_empty() {
            return select::text((ix, 0), st, shared).links(paths).into_any_element();
        }
        let layout = st.layout().clone();
        let (cwd, known, body) = (self.cwd.clone(), self.transcript.commands.clone(), text.to_owned());
        let child = gpui::InteractiveText::new(ElementId::Name(format!("user-mention-{item_ix}").into()), st)
            .tooltip(move |at, w, cx| {
                let r = ranges.iter().find(|r| r.contains(&at))?;
                let tok = &body[r.clone()];
                let detail = if tok.starts_with('@') { Some(super::mention_tip::file_detail(tok, &cwd)) } else { super::mention_tip::command_detail(tok, &cwd, &known) };
                detail.map(|d| ui::tip_owned(d)(w, cx))
            })
            .into_any_element();
        select::with_child((ix, 0), layout, shared, child).links(paths).into_any_element()
    }

    /// A message from another session: on Claude's side of the column and labelled with its sender, so it can never
    /// pass for something the person typed.
    fn peer_row(&self, ix: usize, item_ix: usize, name: &str, text: &str, cx: &mut Context<Self>) -> AnyElement {
        let group = format!("peer-{item_ix}");
        let copied = self.copied.is_some_and(|(i, t)| i == item_ix && t.elapsed() < Duration::from_millis(1500));
        let body = SharedString::from(text.to_owned());
        let to_copy = body.clone();
        let copy = div()
            .id(("copy-peer", item_ix))
            .flex_none()
            .px_2()
            .rounded(ui::radius(6.))
            .text_xs()
            .text_color(if copied { theme::ok() } else { theme::dim() })
            .cursor_pointer()
            .invisible()
            .group_hover(group.clone(), |s| s.visible())
            .when(copied, |d| d.visible())
            .hover(|s| s.bg(theme::hover_bg()))
            .child(if copied { "✓ Copied" } else { "⧉ Copy" })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(to_copy.to_string()));
                this.copied = Some((item_ix, Instant::now()));
                cx.notify();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(1600)).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }));
        div()
            .group(group)
            .w_full()
            .pt_2()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .rounded(ui::radius(10.))
                    .bg(theme::panel())
                    .border_l_2()
                    .border_color(theme::accent())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .child(ui::glyph("✉", 13., theme::accent()))
                            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(ui::ellipsis(format!("From session “{name}”"))))
                            .child(copy),
                    )
                    .child(div().text_color(theme::chat_text()).child({
                        let paths = crate::file_links::find(&body).to_vec();
                        select::text((ix, 0), StyledText::new(body.clone()).with_highlights(crate::file_links::colored(&paths)), body).links(paths)
                    })),
            )
            .into_any_element()
    }
}

/// How long the pointer rests on a reply before its token count starts to appear.
const TOKEN_DELAY_MS: u64 = 150;
/// How long the count takes to fade in, and out.
const TOKEN_FADE_MS: u64 = 150;

/// The small "~N tokens" figure among a sent message's actions: its share of the prompt, measured from how much the prompt
/// grew (or estimated from its length until then).
fn token_tip(n: u64) -> Div {
    div().flex_none().px_1().text_xs().text_color(theme::dim()).child(format!("~{} token{}", n, if n == 1 { "" } else { "s" }))
}

/// The glyph inside an agent's reply avatar: generic shapes, no vendor logos.
fn avatar_glyph(a: ccx_session::Agent) -> &'static str {
    match a {
        ccx_session::Agent::Claude => "\u{2726}",
        ccx_session::Agent::Codex => "\u{25B2}",
    }
}

/// The small header over a message: an avatar (a gradient disc with the agent's glyph, an accent-ringed initial for
/// the user), the speaker's name and the time.
fn speaker(name: &'static str, glyph: &'static str, when: Option<String>, user: bool) -> Div {
    let avatar = if user {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(18.))
            .pl(px(1.))
            .rounded_full()
            .bg(theme::accent_bg())
            .border_1()
            .border_color(theme::accent().opacity(0.45))
            .text_size(px(10.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::accent())
            .child("Y")
    } else {
        // A gradient disc with a sparkle: a generic assistant avatar, not any company's logo.
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(18.))
            .pl(px(1.))
            .rounded_full()
            .bg(theme::gradient(135.))
            .child(ui::glyph(glyph, 10., theme::on_accent()))
    };
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(avatar)
        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(theme::heading()).child(name))
        .children(when.map(|t| div().text_xs().text_color(theme::dim()).opacity(0.7).child(t)))
}

/// Highlight runs for `/command` and `@file` tokens in a user message (a token starts the text or follows whitespace).
fn mention_runs(text: &str) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let style = || HighlightStyle { color: Some(theme::accent()), background_color: Some(theme::accent_bg()), ..Default::default() };
    let mut runs = Vec::new();
    let mut start = None;
    let push = |s: usize, e: usize, runs: &mut Vec<_>| {
        let tok = &text[s..e];
        let mut it = tok.chars();
        let (lead, next) = (it.next(), it.next());
        let ok = match lead {
            Some('/') => next.is_some_and(|c| c.is_alphabetic()),
            Some('@') => next.is_some(),
            _ => false,
        };
        if ok {
            runs.push((s..e, style()));
        }
    };
    for (i, ch) in text.char_indices() {
        match (ch.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                push(s, i, &mut runs);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        push(s, text.len(), &mut runs);
    }
    runs
}

/// V4.2: a Bash or PowerShell call that has been running this long gets a "Run in background" button when expanded.
const BG_OFFER_AFTER: std::time::Duration = std::time::Duration::from_secs(20);
/// Times after the click at which a build is asked to detach again (the build-lock hook polls every 500 ms).
const BG_RETRY_MS: [u64; 4] = [300, 800, 1500, 3000];
/// How long the button stays pending before it is offered again.
const BG_PENDING: std::time::Duration = std::time::Duration::from_secs(5);

pub(super) fn bg_offer(name: &str, status: ToolStatus, elapsed: std::time::Duration, enabled: bool) -> bool {
    enabled && status == ToolStatus::Running && matches!(name, "Bash" | "PowerShell") && elapsed >= BG_OFFER_AFTER
}

#[cfg(test)]
mod edit_group_tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn back_to_back_edits_of_one_file_share_a_card() {
        let mut t = Transcript::new(None);
        let calls = [("Edit", "a.rs"), ("Edit", "a.rs"), ("MultiEdit", "a.rs"), ("Edit", "b.rs"), ("Read", "b.rs"), ("Edit", "b.rs"), ("Edit", "b.rs")];
        for (i, (name, path)) in calls.iter().enumerate() {
            t.apply_tool_for_test(&format!("t{i}"), name);
            let Some(Item::Tool(tool)) = t.items.last_mut() else { panic!("tool expected") };
            tool.status = ToolStatus::Done;
            tool.input = Some(serde_json::json!({ "file_path": path }));
        }
        let shape = |t: &Transcript| (0..t.items.len()).map(|i| (folded_edit(&t.items, i), edit_count(&t.items, i))).collect::<Vec<_>>();
        let counts: Vec<_> = shape(&t).into_iter().filter(|s| !s.0).map(|s| s.1).collect();
        assert_eq!(counts, [3, 1, 1, 2], "a.rs ×3, b.rs, the read, b.rs ×2");
        // A failed edit stays in view and splits the group.
        let Item::Tool(tool) = &mut t.items[1] else { panic!("tool expected") };
        tool.status = ToolStatus::Error;
        assert_eq!(shape(&t)[..3], [(false, 1), (false, 1), (false, 1)]);
    }
}

#[cfg(test)]
mod bg_offer_tests {
    use super::*;
    use core::prelude::v1::test; // `gpui::*` also exports a `test` macro; the harness attribute must be the std one
    use std::time::Duration;

    #[test]
    fn only_a_slow_running_shell_call_with_the_setting_on_is_offered() {
        let s = Duration::from_secs;
        assert!(bg_offer("Bash", ToolStatus::Running, s(20), true));
        assert!(bg_offer("PowerShell", ToolStatus::Running, s(90), true));
        assert!(!bg_offer("Bash", ToolStatus::Running, s(19), true), "too soon");
        assert!(!bg_offer("Bash", ToolStatus::Running, s(60), false), "setting off");
        assert!(!bg_offer("Read", ToolStatus::Running, s(60), true), "not a shell call");
        assert!(!bg_offer("Bash", ToolStatus::AwaitingPermission, s(60), true), "not started yet");
        assert!(!bg_offer("Bash", ToolStatus::Done, s(60), true));
    }
}
