//! Checkpoints, the Edited-files card with Undo, conversation rewind, and editing a sent message.

use super::*;

/// Most git-changed files looked at per turn for shell edits.
const MAX_SHELL_FILES: usize = 200;

impl ChatView {
    /// The session's checkpoint store, opened on first use under `%APPDATA%\ccx\checkpoints\<session id>`.
    /// `None` until the CLI has reported a session id (or when the store cannot be opened).
    pub(super) fn checkpoints_mut(&mut self) -> Option<&mut Checkpoints> {
        if self.checkpoints.is_none() {
            let id = self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty())?;
            // Tests must never write to the real %APPDATA%.
            let base = std::env::var_os("APPDATA").filter(|_| !cfg!(test)).map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            match Checkpoints::open(base.join("ccx").join("checkpoints").join(id)) {
                Ok(c) => self.checkpoints = Some(c),
                Err(e) => {
                    ccx_log::warn!("checkpoints unavailable: {e}");
                    return None;
                }
            }
        }
        self.checkpoints.as_mut()
    }

    /// Snapshot the files an edit tool call is about to change (once per tool call).
    pub(super) fn track_edit(&mut self, tool_id: &str, name: &str, input: &Value) {
        let paths = edit_paths(name, input, &self.cwd);
        if paths.is_empty() || !self.tracked.insert(tool_id.to_owned()) {
            return;
        }
        if let Some(cp) = self.checkpoints_mut() {
            for p in &paths {
                if let Err(e) = cp.track(p) {
                    ccx_log::warn!("could not snapshot {}: {e}", p.display());
                }
            }
            self.open_edits.push((tool_id.to_owned(), paths));
        }
    }

    /// Per frame: snapshot edit tools whose input just completed (covers modes that never ask), and record the
    /// resulting file state once a tool has a result.
    pub(super) fn sync_checkpoints(&mut self) {
        let mut scan_end = self.scan_from;
        let mut stalled = false;
        for ix in self.scan_from..self.transcript.items.len() {
            if let Item::Tool(t) = &self.transcript.items[ix] {
                match &t.input {
                    // Already-tracked calls (everything after a stalled one is revisited each frame) cost a lookup only.
                    Some(inp) if matches!(t.name.as_str(), "Edit" | "MultiEdit" | "Write" | "NotebookEdit") && !self.tracked.contains(t.id.as_str()) => {
                        let (id, name, inp) = (t.id.clone(), t.name.clone(), inp.clone());
                        self.track_edit(&id, &name, &inp);
                    }
                    Some(_) => {}
                    None => stalled = true, // input still streaming: look again next frame
                }
            }
            if !stalled {
                scan_end = ix + 1;
            }
        }
        self.scan_from = scan_end;
        let done: Vec<usize> = self
            .open_edits
            .iter()
            .enumerate()
            .filter(|(_, (id, _))| self.transcript.items.iter().rev().take(64).any(|it| matches!(it, Item::Tool(t) if &t.id == id && !matches!(t.status, ToolStatus::Running | ToolStatus::AwaitingPermission))))
            .map(|(i, _)| i)
            .collect();
        for i in done.into_iter().rev() {
            let (_, paths) = self.open_edits.remove(i);
            if let Some(cp) = self.checkpoints.as_mut() {
                for p in paths {
                    let _ = cp.finish(&p);
                }
            }
        }
    }

    /// A turn starts: snapshot every file git already shows as changed, so a shell command that rewrites one of them
    /// (Python, sed, a redirection) still has a "before" to diff and undo against. Capped; no git, nothing to do.
    pub(super) fn snapshot_dirty(&mut self) {
        // Tests run in this very checkout: its changed files are not theirs to look at.
        if cfg!(test) {
            return;
        }
        let Ok(Some(st)) = ccx_git::status_all(&self.cwd) else { return };
        let root = ccx_git::root_of(&self.cwd);
        if let Some(cp) = self.checkpoints_mut() {
            for e in st.entries.iter().take(MAX_SHELL_FILES) {
                let _ = cp.track(&root.join(&e.path));
            }
        }
    }

    /// The turn ended: files git shows as changed that no edit tool touched, modified during this turn, were written
    /// by a shell command (or another session in the same checkout). Their "before" is what HEAD holds (none for a
    /// new file); a file that was already changed when the turn began was snapshotted by [`Self::snapshot_dirty`].
    fn record_shell_edits(&mut self) {
        if cfg!(test) {
            return;
        }
        let Some(started) = self.turn_started else { return };
        let Ok(Some(st)) = ccx_git::status_all(&self.cwd) else { return };
        let root = ccx_git::root_of(&self.cwd);
        let since = std::time::SystemTime::now().checked_sub(started.elapsed() + std::time::Duration::from_secs(2));
        let foreign = self.foreign_edits();
        let Some(cp) = self.checkpoints.as_mut() else { return };
        for e in st.entries.iter().take(MAX_SHELL_FILES) {
            let path = root.join(&e.path);
            if foreign.contains(&crate::guard::key(&path.to_string_lossy())) {
                continue;
            }
            if !std::fs::metadata(&path).ok().and_then(|m| m.modified().ok()).zip(since).is_some_and(|(m, s)| m >= s) {
                continue;
            }
            let before = if e.is_untracked() {
                None
            } else {
                match ccx_git::run(&root, &["show", &format!("HEAD:{}", e.path)]) {
                    Ok(o) if o.ok && !o.stdout.contains('\u{FFFD}') => Some(o.stdout),
                    Ok(o) if o.ok => continue, // binary: cannot be shown as text or restored from here
                    _ => None,
                }
            };
            let _ = cp.record_external(&path, before.as_deref().map(str::as_bytes));
        }
    }

    /// Guard-ledger keys of files another session edited since this turn began and this session did not: in a shared
    /// checkout git shows them changed too, but they are not this turn's work.
    fn foreign_edits(&self) -> HashSet<String> {
        let (Some(me), Some(started), Some(dir)) = (self.current_session_id(), self.turn_started, crate::guard::Store::default_dir()) else {
            return HashSet::new();
        };
        let since = crate::guard::now().saturating_sub(started.elapsed().as_secs() + 2);
        let recs = crate::guard::Store::new(dir).records();
        let mine: HashSet<String> = recs.iter().filter(|r| r.kind == crate::guard::Kind::Edit && r.sid == me).map(|r| crate::guard::key(&r.path)).collect();
        recs.iter()
            .filter(|r| r.kind == crate::guard::Kind::Edit && r.sid != me && r.ts >= since)
            .map(|r| crate::guard::key(&r.path))
            .filter(|k| !mine.contains(k))
            .collect()
    }

    /// What this turn's tool calls could have written: whether a shell command ran, and the files edit tools targeted.
    fn turn_tool_footprint(&self) -> (bool, HashSet<PathBuf>) {
        let mut ran_shell = false;
        let mut files = HashSet::new();
        for it in self.transcript.items.iter().rev() {
            match it {
                Item::User { .. } | Item::Peer { .. } => break,
                Item::Tool(t) if matches!(t.name.as_str(), "Bash" | "PowerShell") => ran_shell = true,
                Item::Tool(t) => {
                    if let Some(inp) = &t.input {
                        files.extend(edit_paths(&t.name, inp, &self.cwd));
                    }
                }
                _ => {}
            }
        }
        (ran_shell, files)
    }

    /// The turn ended: record final file states and, if any file really changed, add the Edited-files card.
    pub(super) fn finalize_turn(&mut self) {
        self.turn_active = false;
        self.saved_stale = true;
        let anchor = format!("u{}", self.turns);
        for (_, paths) in std::mem::take(&mut self.open_edits) {
            if let Some(cp) = self.checkpoints.as_mut() {
                for p in paths {
                    let _ = cp.finish(&p);
                }
            }
        }
        // Files snapshotted at the turn's start (or by an edit tool) now get their final state, then shell edits join.
        if let Some(cp) = self.checkpoints.as_mut() {
            let paths: Vec<PathBuf> = cp.files_of(&anchor).into_iter().map(|f| f.path.clone()).collect();
            for p in paths {
                let _ = cp.finish(&p);
            }
        }
        // Without a shell command in this turn, only files an edit tool touched can be this session's work: any other
        // change in a shared checkout came from somewhere else and must not show up as an edit here.
        let (ran_shell, edit_files) = self.turn_tool_footprint();
        if ran_shell {
            self.record_shell_edits();
        }
        let foreign = self.foreign_edits();
        let Some(cp) = self.checkpoints.as_ref() else { return };
        let (files, diffs): (Vec<(PathBuf, usize, usize)>, Vec<ccx_diff::EditPreview>) = cp
            .files_of(&anchor)
            .into_iter()
            .filter(|f| edit_files.contains(&f.path) || (ran_shell && !foreign.contains(&crate::guard::key(&f.path.to_string_lossy()))))
            .filter(|f| f.after.as_ref().is_some_and(|a| *a != f.before))
            .map(|f| {
                let old = cp.read_text(&f.before).unwrap_or_default();
                let new = f.after.as_ref().and_then(|a| cp.read_text(a)).unwrap_or_default();
                let d = diff_text(&old, &new, 3);
                ((f.path.clone(), d.added, d.removed), ccx_diff::EditPreview { path: f.path.display().to_string(), diff: d, is_write: false })
            })
            .unzip();
        if !files.is_empty() {
            self.edited.insert(anchor.clone(), EditedCard { files, diffs, open: Default::default(), expanded: false, state: CardState::Ready });
            self.transcript.push_edited(&anchor);
        }
    }

    /// Undo click on a card. First click restores clean files and, if some changed since, asks before overwriting.
    pub(super) fn undo_edits(&mut self, anchor: &str, item_ix: usize, force: bool, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Some(cp) = self.checkpoints.as_ref() else { return };
        let plan = cp.plan_undo(anchor, None);
        let conflicts: Vec<PathBuf> = plan.conflicts().iter().map(|a| a.path.clone()).collect();
        let state = if !conflicts.is_empty() && !force {
            CardState::Conflict(conflicts)
        } else {
            let overwrite: HashSet<PathBuf> = if force { conflicts.into_iter().collect() } else { HashSet::new() };
            let out = cp.apply(&plan, &overwrite);
            if let Some((p, e)) = out.failed.first() {
                CardState::Failed(format!("Could not restore {}: {e}", p.display()))
            } else {
                CardState::Undone { restored: out.restored.len(), kept: out.skipped_conflict.len() }
            }
        };
        if let Some(c) = self.edited.get_mut(anchor) {
            c.state = state;
        }
        self.transcript.touch_item(item_ix);
        cx.notify();
    }

    /// Show or hide one file's diff in the Edited-files card.
    pub(super) fn toggle_edit_diff(&mut self, anchor: &str, file_ix: usize, item_ix: usize, cx: &mut Context<Self>) {
        if let Some(c) = self.edited.get_mut(anchor) {
            if !c.open.remove(&file_ix) {
                c.open.insert(file_ix);
            }
        }
        self.transcript.touch_item(item_ix);
        cx.notify();
    }

    /// Collapse or expand the whole Edited-files card.
    pub(super) fn toggle_edit_card(&mut self, anchor: &str, item_ix: usize, cx: &mut Context<Self>) {
        if let Some(c) = self.edited.get_mut(anchor) {
            c.expanded = !c.expanded;
        }
        self.transcript.touch_item(item_ix);
        cx.notify();
    }

    pub(super) fn edited_card(&self, item_ix: usize, anchor: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some(card) = self.edited.get(anchor) else { return div().into_any_element() };
        let n = card.files.len();
        let (add, rem) = card.files.iter().fold((0, 0), |a, f| (a.0 + f.1, a.1 + f.2));
        let name = |p: &PathBuf| p.strip_prefix(&self.cwd).unwrap_or(p).display().to_string();
        let a1 = anchor.to_owned();
        let a2 = anchor.to_owned();
        let undo = |label: &str, force: bool, a: String, cx: &mut Context<Self>| {
            ui::button(("undo", item_ix), label.to_owned(), Kind::Secondary).text_xs().py(px(2.)).on_click(cx.listener(move |this, _, _, cx| this.undo_edits(&a, item_ix, force, cx)))
        };
        let (note, action): (Option<(String, Hsla)>, Option<Stateful<Div>>) = match &card.state {
            CardState::Rewound => (Some(("Rewound: files restored to an earlier message".to_owned(), theme::dim())), None),
            CardState::Ready => (None, Some(undo("↶ Undo", false, a1, cx))),
            CardState::Conflict(ps) => (
                Some((format!("Changed since {} wrote {}: {}", self.agent.name(), if ps.len() == 1 { "it" } else { "them" }, ps.iter().map(&name).collect::<Vec<_>>().join(", ")), theme::warn())),
                Some(undo("Overwrite anyway", true, a2, cx)),
            ),
            CardState::Undone { restored, kept } => (
                Some((format!("✓ Restored {restored} file{}{}", if *restored == 1 { "" } else { "s" }, if *kept > 0 { format!(", kept {kept} you changed") } else { String::new() }), theme::ok())),
                None,
            ),
            CardState::Failed(m) => (Some((m.clone(), theme::danger())), Some(undo("Retry", false, a1, cx))),
        };
        let split = |a: usize, r: usize, w: f32| {
            let f = if a + r == 0 { 0.5 } else { a as f32 / (a + r) as f32 };
            div().flex_none().w(px(w)).h(px(4.)).flex().rounded_full().overflow_hidden().bg(theme::danger().opacity(0.8)).child(div().h_full().w(relative(f)).bg(theme::ok()))
        };
        let expanded = card.expanded;
        let a3 = anchor.to_owned();
        div()
            .w_full()
            .mt_4()
            .flex()
            .flex_col()
            .gap_1p5()
            .px_3()
            .py_2p5()
            .rounded(ui::radius(12.))
            .bg(theme::panel())
            .border_1()
            .border_color(theme::border())
            .text_sm()
            .child(
                div()
                    .id(("edit-card", item_ix))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .tooltip(ui::tip(if expanded { "Collapse" } else { "Show edited files" }))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_edit_card(&a3, item_ix, cx)))
                    .child(div().w(px(22.)).flex_none().flex().justify_center().child(ui::glyph(if expanded { "▾" } else { "▸" }, 12., theme::dim())))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(format!("Edited {n} file{}", if n == 1 { "" } else { "s" })))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .px_2()
                            .py(px(1.))
                            .rounded_full()
                            .bg(theme::code_bg())
                            .text_xs()
                            .font_family(ui::MONO)
                            .child(div().text_color(theme::ok()).child(format!("+{add}")))
                            .child(div().text_color(theme::danger()).child(format!("−{rem}")))
                            .child(split(add, rem, 36.)),
                    )
                    .children(action),
            )
            .children(card.files.iter().enumerate().filter(|_| expanded).map(|(i, (p, a, r))| {
                let open = card.open.contains(&i);
                let anchor = anchor.to_owned();
                let anchor_key = anchor.clone();
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .id(("edit-file", item_ix * 1000 + i))
                            .flex()
                            .items_center()
                            .gap_2()
                            .pl(px(30.))
                            .text_xs()
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.8))
                            .tooltip(ui::tip(if open { "Hide changes" } else { "Show changes" }))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_edit_diff(&anchor, i, item_ix, cx)))
                            .child(div().w(px(10.)).flex_none().child(ui::glyph(if open { "▾" } else { "▸" }, 10., theme::dim())))
                            .child(div().flex_1().min_w_0().truncate().font_family(ui::MONO).text_color(if open { theme::text() } else { theme::dim() }).child(ui::ellipsis(name(p))))
                            .child(div().w(px(34.)).text_right().font_family(ui::MONO).text_color(theme::ok()).child(format!("+{a}")))
                            .child(div().w(px(34.)).text_right().font_family(ui::MONO).text_color(theme::danger()).child(format!("−{r}"))),
                    )
                    .children(open.then(|| div().w_full().pl(px(30.)).child(crate::tool_card::diff_view(&format!("edit-{anchor_key}"), &card.diffs[i]))))
            }))
            .children(note.map(|(t, c)| div().pl(px(30.)).text_xs().text_color(c).child(ui::spaced_glyph(&t, 12., c))))
            .into_any_element()
    }

    pub(super) fn open_rewind(&mut self, anchor: &str, cx: &mut Context<Self>) {
        if self.busy() || !self.agent.capabilities().resume_at {
            return;
        }
        let messages = self.anchor_item(anchor).map_or(0, |ix| self.transcript.items[ix..].iter().filter(|i| matches!(i, Item::User { .. } | Item::Text { nested: false, .. })).count());
        let (changing, conflicts, cannot) = match self.checkpoints.as_ref() {
            Some(cp) => {
                let plan = cp.plan_rewind(anchor);
                (plan.changing(), plan.conflicts().iter().map(|a| a.path.clone()).collect(), plan.actions.iter().filter(|a| a.status == Status::CannotRestore).count())
            }
            None => (0, Vec::new(), 0),
        };
        self.rewind = Some(RewindMenu { anchor: anchor.to_owned(), changing, conflicts, cannot, messages, confirm: None, done: None });
        cx.notify();
    }

    /// Restore files to just before the rewind message. `overwrite` also replaces files changed since the agent wrote them.
    pub(super) fn apply_rewind(&mut self, overwrite: bool, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let (Some(menu), Some(cp)) = (self.rewind.as_mut(), self.checkpoints.as_ref()) else { return };
        let plan = cp.plan_rewind(&menu.anchor);
        let ow: HashSet<PathBuf> = if overwrite { menu.conflicts.iter().cloned().collect() } else { HashSet::new() };
        let out = cp.apply(&plan, &ow);
        let mut msg = format!("Restored {} file{}", out.restored.len(), if out.restored.len() == 1 { "" } else { "s" });
        if !out.skipped_conflict.is_empty() {
            msg.push_str(&format!(", kept {} you changed", out.skipped_conflict.len()));
        }
        if let Some((p, e)) = out.failed.first() {
            msg.push_str(&format!("; could not restore {}: {e}", p.display()));
        }
        let from: u64 = menu.anchor.trim_start_matches('u').parse().unwrap_or(u64::MAX);
        menu.done = Some(msg);
        // Cards for this turn and later ones no longer describe the disk.
        let stale: Vec<(usize, String)> = self
            .transcript
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| match it {
                Item::Edited { anchor } if anchor.trim_start_matches('u').parse::<u64>().is_ok_and(|n| n >= from) => Some((i, anchor.clone())),
                _ => None,
            })
            .collect();
        for (i, a) in stale {
            if let Some(c) = self.edited.get_mut(&a) {
                c.state = CardState::Rewound;
            }
            self.transcript.touch_item(i);
        }
        cx.notify();
    }

    pub(super) fn anchor_item(&self, anchor: &str) -> Option<usize> {
        self.user_anchors.iter().find_map(|(ix, a)| (a == anchor).then_some(*ix))
    }

    pub(super) fn confirm_rewind(&mut self, files: bool, cx: &mut Context<Self>) {
        if let Some(m) = self.rewind.as_mut() {
            m.confirm = Some(files);
        }
        cx.notify();
    }

    pub(super) fn run_conversation_rewind(&mut self, files: bool, cx: &mut Context<Self>) {
        let Some(anchor) = self.rewind.as_ref().map(|m| m.anchor.clone()) else { return };
        match self.rewind_conversation(&anchor, files) {
            Ok(note) => {
                self.rewind = None;
                self.transcript.push_notice(Notice::Info(note));
            }
            Err(e) => {
                if let Some(m) = self.rewind.as_mut() {
                    m.confirm = None;
                    m.done = Some(e);
                }
            }
        }
        cx.notify();
    }

    /// Drop the conversation from message `anchor` on: restore files (optional, never over your own changes), cut the
    /// rows, forget the later checkpoints, and arrange for the next spawn to fork the session just before that message.
    pub(super) fn rewind_conversation(&mut self, anchor: &str, files: bool) -> Result<String, String> {
        if self.busy() {
            return Err("Wait for the turn to finish first.".into());
        }
        let n: u64 = anchor.trim_start_matches('u').parse().map_err(|_| "Unknown message.".to_owned())?;
        let ix = self.anchor_item(anchor).ok_or("This message is not part of this session's checkpoints.")?;
        // Where the CLI continues from: the end of the latest earlier turn that had an answer. 0 is what the session held
        // when it was opened.
        let at = (0..n).rev().find_map(|k| self.turn_end.get(&k).cloned());
        let sid = self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty());
        if at.is_some() && sid.is_none() {
            return Err("No session id yet, so the conversation cannot be forked.".into());
        }
        let mut note = format!("Conversation rewound to before message {n}");
        if files {
            if let Some(cp) = self.checkpoints.as_ref() {
                let out = cp.apply(&cp.plan_rewind(anchor), &HashSet::new());
                note.push_str(&format!("; restored {} file{}", out.restored.len(), if out.restored.len() == 1 { "" } else { "s" }));
                if !out.skipped_conflict.is_empty() {
                    note.push_str(&format!(", kept {} you changed", out.skipped_conflict.len()));
                }
            }
        }
        if let Some(cp) = self.checkpoints.as_mut() {
            let _ = cp.truncate_from(anchor);
            let _ = cp.gc();
        }
        // Stop the old process and ignore anything it still has queued.
        self.stop_session();
        self.transcript.truncate_items(ix);
        self.user_anchors.retain(|k, _| *k < ix);
        self.user_images.retain(|k, _| *k < ix);
        self.edited.retain(|a, _| a.trim_start_matches('u').parse::<u64>().is_ok_and(|k| k < n));
        self.turn_end.retain(|k, _| *k < n);
        self.open_edits.clear();
        self.scan_from = self.scan_from.min(ix);
        self.turns = n - 1;
        self.turn_active = false;
        self.deny_open = false;
        match at {
            Some(u) => {
                // X7: the new session's id is not known yet; once it is, the fork is recorded for the Branches card.
                self.pending_fork = sid.clone().map(|s| (s, u.clone()));
                self.resume = sid;
                self.resume_at = Some(u);
            }
            None => {
                // Rewinding to before the first message: a brand-new session.
                self.resume = None;
                self.resume_at = None;
                self.pending_fork = None;
                self.transcript.init = None;
            }
        }
        Ok(note)
    }

    pub(super) fn open_edit(&mut self, anchor: &str, text: &str, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || !self.agent.capabilities().resume_at {
            return;
        }
        self.rewind = None;
        self.editing = Some(EditState { anchor: anchor.to_owned(), restore_files: true });
        self.edit_composer.update(cx, |c, cx| c.set_text(text, cx));
        w.focus(&self.edit_composer.focus_handle(cx));
        cx.notify();
    }

    /// Save and resend: the conversation continues from just before the edited message, with the new text.
    pub(super) fn save_edit(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(e) = self.editing.as_ref() else { return };
        if text.is_empty() || self.busy() {
            return;
        }
        let (anchor, files) = (e.anchor.clone(), e.restore_files);
        match self.rewind_conversation(&anchor, files) {
            Ok(note) => {
                self.editing = None;
                self.edit_composer.update(cx, |c, cx| c.clear(cx));
                self.transcript.push_notice(Notice::Info(note));
                self.send_typed(text, cx);
            }
            Err(msg) => self.transcript.push_notice(Notice::Error(msg)),
        }
        cx.notify();
    }

    pub(super) fn edit_bar(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let e = self.editing.as_ref()?;
        let on = e.restore_files;
        let toggle = div()
            .id("edit-files")
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py(px(3.))
            .rounded(ui::radius(8.))
            .text_xs()
            .cursor_pointer()
            .text_color(if on { theme::text() } else { theme::dim() })
            .hover(|s| s.bg(theme::hover_bg()))
            .child(ui::switch(on))
            .child(format!("Restore files {} changed", self.agent.name()))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(e) = this.editing.as_mut() {
                    e.restore_files = !e.restore_files;
                }
                cx.notify();
            }));
        Some(bottom_card(
            self.settings.width.px(),
            "edit-in",
            theme::accent(),
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Edit message"))
                .child(div().text_xs().text_color(theme::dim()).child("Everything after this message is dropped and the conversation continues from before it, in a forked session. Files you changed yourself are never overwritten."))
                .child(div().w_full().px_3().py_2().rounded(ui::radius(8.)).bg(theme::code_bg()).border_1().border_color(theme::border()).child(self.edit_composer.clone()))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(ui::button("edit-save", "Save and resend", Kind::Primary).on_click(cx.listener(|this, _, _, cx| {
                            let t = this.edit_composer.read(cx).text().trim().to_owned();
                            this.save_edit(t, cx)
                        })))
                        .child(ui::button("edit-cancel", "Cancel", Kind::Secondary).on_click(cx.listener(|this, _, w, cx| {
                            this.editing = None;
                            w.focus(&this.composer.focus_handle(cx));
                            cx.notify();
                        })))
                        .child(div().flex_1())
                        .child(toggle),
                ),
        ))
    }

    pub(super) fn rewind_bar(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let m = self.rewind.as_ref()?;
        let n = m.conflicts.len();
        let name = |p: &PathBuf| p.strip_prefix(&self.cwd).unwrap_or(p).display().to_string();
        let summary = match (&m.done, m.changing) {
            (Some(d), _) => d.clone(),
            (None, 0) => "No file changes to restore after this message.".to_owned(),
            (None, c) => format!("{c} file{} will be restored to how {} was before this message.", if c == 1 { "" } else { "s" }, if c == 1 { "it" } else { "they" }),
        };
        let mut row = div().flex().flex_wrap().items_center().gap_2();
        if let (None, Some(files)) = (&m.done, m.confirm) {
            let ask = format!(
                "{}{} message{} will be removed from this conversation. Continue?",
                if files { format!("{} file{} will be restored, ", m.changing, if m.changing == 1 { "" } else { "s" }) } else { String::new() },
                m.messages,
                if m.messages == 1 { "" } else { "s" }
            );
            row = row
                .child(div().w_full().text_sm().text_color(theme::warn()).child(ask))
                .child(ui::button("rw-ok", "Confirm", Kind::Danger).on_click(cx.listener(move |this, _, _, cx| this.run_conversation_rewind(files, cx))))
                .child(ui::button("rw-back", "Back", Kind::Secondary).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(m) = this.rewind.as_mut() {
                        m.confirm = None;
                    }
                    cx.notify();
                })));
        } else if m.done.is_none() {
            if m.changing > 0 {
                row = row.child(ui::button("rw-files", if n > 0 { "Restore files, keep my changes" } else { "Restore files" }, Kind::Primary).on_click(cx.listener(|this, _, _, cx| this.apply_rewind(false, cx))));
                if n > 0 {
                    row = row.child(ui::button("rw-force", format!("Restore all, overwrite {n} changed"), Kind::Danger).on_click(cx.listener(|this, _, _, cx| this.apply_rewind(true, cx))));
                }
            }
            row = row
                .child(ui::button("rw-conv", "Restore conversation", Kind::Secondary).on_click(cx.listener(|this, _, _, cx| this.confirm_rewind(false, cx))))
                .child(ui::button("rw-both", "Restore both", Kind::Secondary).on_click(cx.listener(|this, _, _, cx| this.confirm_rewind(true, cx))));
        }
        if m.confirm.is_none() || m.done.is_some() {
            row = row.child(ui::button("rw-close", if m.done.is_some() { "Close" } else { "Cancel" }, Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                this.rewind = None;
                cx.notify();
            })));
        }
        Some(bottom_card(
            self.settings.width.px(),
            "rewind-in",
            theme::accent(),
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Rewind to this message"))
                .child(div().text_sm().child(summary))
                .children((n > 0 && m.done.is_none()).then(|| div().text_xs().text_color(theme::warn()).child(format!("Changed since {} wrote them: {}", self.agent.name(), m.conflicts.iter().map(&name).collect::<Vec<_>>().join(", ")))))
                .children((m.cannot > 0).then(|| div().text_xs().text_color(theme::warn()).child(format!("{} file{} too large to snapshot and cannot be restored.", m.cannot, if m.cannot == 1 { " is" } else { "s are" }))))
                .children(m.done.is_none().then(|| div().text_xs().text_color(theme::dim()).child("Restoring the conversation continues in a new forked session; the original stays in your history. Edits made by shell commands are tracked only in a git folder.")))
                .child(row),
        ))
    }
}
