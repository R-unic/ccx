//! X7: the Branches card in the context panel. Shows where this conversation split (rewinds inside the file and forks
//! into other sessions), highlights the current path, and continues from any earlier turn in a forked session.
//!
//! The tree is read from Claude's history files (never written) or Codex's `thread/read`, plus ccx's own fork records in `State::forks`, on a
//! background thread, and rebuilt after each turn. Opening a branch changes the conversation only: files on disk are
//! never touched here (the Edited-files card and rewind handle files, with their own confirmations).

use super::chatgpt_history::{thread_lines, thread_path, OpenAt};
use super::*;
use ccx_checkpoint::{Checkpoints, FileState};
use ccx_history::{Divergence, Row as BranchRow, Tree};
use ccx_session::codex_history::{self, Codex};
use std::sync::Mutex;

/// Rows shown before a long single-child run is collapsed.
const KEEP_RUN: usize = 4;

#[derive(Default)]
pub(super) struct BranchesState {
    tree: Option<Tree>,
    /// What `tree` was built for: (session id, turns).
    key: Option<(String, u64)>,
    loading: Option<(String, u64)>,
    inbox: Arc<Mutex<Option<((String, u64), Tree)>>>,
    /// The node (index into `tree`) the user clicked: asks before opening.
    pending: Option<usize>,
    /// The full-size Branches page is showing.
    pub(super) open: bool,
    /// Page: the branch the user picked, and the second one while comparing.
    selected: Option<usize>,
    compare_with: Option<usize>,
    /// Waiting for the user to click the second branch.
    picking: bool,
    cmp: Option<Compare>,
    /// What the selected branch's session recorded for files, and whether a restore awaits confirmation.
    files: Option<FilesInfo>,
    restore_ask: bool,
    msg: Option<Result<String, String>>,
    name_input: Option<Entity<Composer>>,
    renaming: bool,
    /// Results of background reads, picked up each frame.
    inbox2: Arc<Mutex<Vec<Loaded>>>,
}

/// What the selected branch's session recorded about files, against the disk now.
#[derive(Clone)]
struct FilesInfo {
    node: usize,
    session: String,
    /// Files the session changed (as of its last turn).
    total: usize,
    /// Files that differ from that state now, and whether each was changed by something other than this session.
    differ: Vec<(PathBuf, bool)>,
    /// No snapshots for this session (it ran outside ccx, or before checkpoints existed).
    none: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FileCmp {
    Differ,
    OnlyA,
    OnlyB,
}

/// Two branches side by side: where they split, each end's last answer, and the files that ended up different.
#[derive(Clone)]
struct Compare {
    a: usize,
    b: usize,
    d: Divergence,
    a_text: Option<String>,
    b_text: Option<String>,
    /// `None` when the two share one session (one file history) or a side has no snapshots; the reason is in `files_note`.
    files: Option<Vec<(PathBuf, FileCmp)>>,
    files_note: String,
    loaded: bool,
}

enum Loaded {
    Files(FilesInfo),
    Compare(Compare),
    Restored(Result<String, String>),
}

/// Where the turns of saved conversations are read: Claude's history folder, or Codex.
#[derive(Clone)]
enum Source {
    Claude(PathBuf),
    Codex(Codex),
}

impl Source {
    fn lines(&self, session: &str) -> Option<Vec<ccx_history::Line>> {
        match self {
            Source::Claude(root) => ccx_history::session_path(root, session).map(|p| ccx_history::read_lines(&p)),
            Source::Codex(c) => codex_history::read_turns(c, session).inspect_err(|e| ccx_log::warn!("branches: {e}")).ok().map(|t| thread_lines(&t)),
        }
    }

    /// The text of the answer `reply` names (a message of Claude's, a turn of Codex's).
    fn answer(&self, session: &str, reply: &str) -> Option<String> {
        match self {
            Source::Claude(root) => ccx_history::assistant_text(&ccx_history::session_path(root, session)?, reply),
            Source::Codex(c) => codex_history::read_turns(c, session).ok()?.iter().find(|t| t.id == reply)?.answer().map(str::to_owned),
        }
    }
}

fn checkpoint_dir(session: &str) -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").map(PathBuf::from)?;
    let d = base.join("ccx").join("checkpoints").join(session);
    d.join("index.json").is_file().then_some(d)
}

/// Read a session's snapshot store without creating one.
fn open_store(session: &str) -> Option<Checkpoints> {
    Checkpoints::open(checkpoint_dir(session)?).ok()
}

fn files_info(node: usize, session: &str) -> FilesInfo {
    let Some(cp) = open_store(session) else { return FilesInfo { node, session: session.to_owned(), total: 0, differ: vec![], none: true } };
    let plan = cp.plan_final();
    let differ = plan.actions.iter().filter(|a| !a.noop && a.status != ccx_checkpoint::Status::CannotRestore).map(|a| (a.path.clone(), a.status == ccx_checkpoint::Status::ModifiedSince)).collect();
    FilesInfo { node, session: session.to_owned(), total: plan.actions.len(), differ, none: plan.actions.is_empty() && cp.checkpoints().is_empty() }
}

/// Which files ended in a different state in two sessions' snapshot stores.
fn compare_files(sa: &str, sb: &str) -> (Option<Vec<(PathBuf, FileCmp)>>, String) {
    if sa == sb {
        return (None, "These branches are in one session, which keeps one file history, so there is no per-branch file difference to show.".into());
    }
    let (Some(ca), Some(cb)) = (open_store(sa), open_store(sb)) else { return (None, "One of the branches has no file snapshots (it ran outside ccx).".into()) };
    let (fa, fb) = (ca.final_states(), cb.final_states());
    let mut out: Vec<(PathBuf, FileCmp)> = Vec::new();
    for (p, st) in &fa {
        match fb.iter().find(|(q, _)| q == p) {
            Some((_, o)) if o == st => {}
            // Same bytes under different hashes cannot happen (content addressed); "untracked" states are not comparable.
            Some((_, o)) if *o == FileState::Untracked || *st == FileState::Untracked => {}
            Some(_) => out.push((p.clone(), FileCmp::Differ)),
            None => out.push((p.clone(), FileCmp::OnlyA)),
        }
    }
    for (p, _) in &fb {
        if !fa.iter().any(|(q, _)| q == p) {
            out.push((p.clone(), FileCmp::OnlyB));
        }
    }
    (Some(out), String::new())
}

/// Sessions connected to `start` through recorded forks (both directions), `start` first.
pub(super) fn related(start: &str, forks: &std::collections::BTreeMap<String, ccx_history::Fork>) -> Vec<String> {
    let mut out = vec![start.to_owned()];
    let mut i = 0;
    while i < out.len() {
        let cur = out[i].clone();
        for (child, f) in forks {
            let hit = if *child == cur { Some(f.parent.clone()) } else if f.parent == cur { Some(child.clone()) } else { None };
            if let Some(h) = hit.filter(|h| !out.contains(h)) {
                out.push(h);
            }
        }
        i += 1;
    }
    out
}

impl ChatView {
    /// Never in tests, which must not read the real history.
    fn branch_source(&self) -> Option<Source> {
        if cfg!(test) {
            return None;
        }
        match self.agent {
            ccx_session::Agent::Claude => ccx_history::LocalBackend::default_dir().map(Source::Claude),
            ccx_session::Agent::Codex => self.codex_for(self.codex_login).map(Source::Codex),
        }
    }

    /// Per frame: start a background rebuild when the session or its turn count changed, and take a finished one.
    pub(in crate::chat) fn pump_branches(&mut self) {
        let (open, busy, id, turns) = (self.settings.context_open, self.busy(), self.current_session_id(), self.turns);
        let b = &mut self.branches;
        if let Some((key, tree)) = b.inbox.lock().ok().and_then(|mut g| g.take()) {
            if b.loading.as_ref() == Some(&key) {
                b.loading = None;
            }
            b.tree = Some(tree);
            b.key = Some(key);
            b.pending = None;
        }
        let loaded: Vec<Loaded> = b.inbox2.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default();
        for l in loaded {
            match l {
                Loaded::Files(f) if b.selected == Some(f.node) => b.files = Some(f),
                Loaded::Compare(c) if b.selected == Some(c.a) && b.compare_with == Some(c.b) => b.cmp = Some(c),
                Loaded::Restored(r) => {
                    b.msg = Some(r);
                    b.restore_ask = false;
                    b.files = None;
                }
                _ => {}
            }
        }
        if !(open || b.open) || busy {
            return;
        }
        let Some(id) = id else { return };
        let key = (id.clone(), turns);
        if b.key.as_ref() == Some(&key) || b.loading.as_ref() == Some(&key) {
            return;
        }
        let Some(source) = self.branch_source() else { return };
        let b = &mut self.branches;
        // A Codex thread never splits inside itself: without a copy there is no branch, and nothing to ask for.
        if matches!(source, Source::Codex(_)) && !b.open && related(&id, &self.state.forks).len() == 1 {
            b.tree = None;
            b.key = Some(key);
            return;
        }
        b.loading = Some(key.clone());
        let (forks, inbox, w) = (self.state.forks.clone(), b.inbox.clone(), self.waker.clone());
        std::thread::Builder::new()
            .name("ccx-branches".into())
            .spawn(move || {
                let ids = related(&id, &forks);
                let sessions: Vec<(String, Vec<ccx_history::Line>)> = ids.iter().filter_map(|s| Some((s.clone(), source.lines(s)?))).collect();
                let tree = Tree::build(&sessions, &forks, Some(&id));
                if let Ok(mut g) = inbox.lock() {
                    *g = Some((key, tree));
                }
                w.wake();
            })
            .ok();
    }

    /// Continue from the end of an earlier turn in a new forked session. The saved text of that session is shown; only
    /// the next message (the fork) matters. Files stay as they are.
    fn open_branch(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(node) = self.branches.tree.as_ref().and_then(|t| t.nodes.get(ix)).cloned() else { return };
        let Some(reply) = node.reply.clone() else { return };
        if self.agent == ccx_session::Agent::Codex {
            self.branches.pending = None;
            let info = ccx_history::SessionInfo { path: thread_path(&node.session), env: ccx_history::Environment::from_path(&self.cwd), title: node.label.clone(), renamed: false, last_prompt: None, modified: SystemTime::now(), bytes: 0, id: node.session };
            return self.open_codex_thread(info, OpenAt { turn: Some((reply, node.label)), find: None }, cx);
        }
        let Some(root) = ccx_history::LocalBackend::default_dir() else { return };
        let Some(path) = ccx_history::session_path(&root, &node.session) else { return };
        self.open_branch_at(&node.session, &reply, &node.label, &path, cx);
    }

    /// Show `path`'s saved text and arrange for the next spawn to resume `session` forked at the assistant message `reply`.
    pub(super) fn open_branch_at(&mut self, session: &str, reply: &str, label: &str, path: &std::path::Path, cx: &mut Context<Self>) {
        let cwd = self.cwd.clone();
        self.new_session(cwd, cx);
        load_history_into(&mut self.transcript, &mut self.user_images, path);
        self.live_from = self.transcript.items.len();
        self.history_seen.insert(session.to_owned(), std::fs::metadata(path).map(|m| m.len()).unwrap_or(0));
        self.resume = Some(session.to_owned());
        self.worktree = false;
        self.turn_end.insert(0, reply.to_owned());
        self.resume_at = Some(reply.to_owned());
        self.pending_fork = Some((session.to_owned(), reply.to_owned()));
        self.outbox = Default::default();
        self.transcript.push_notice(Notice::Info(format!(
            "Your next message continues from “{label}” in a new forked session. Messages above that came after it belong to other branches. Files on disk are unchanged."
        )));
        self.branches.pending = None;
        cx.notify();
    }

    pub(super) fn toggle_branches_page(&mut self, cx: &mut Context<Self>) {
        self.branches.open = !self.branches.open;
        self.branches.msg = None;
        if !self.branches.open {
            self.branches.selected = None;
            self.branches.compare_with = None;
            self.branches.picking = false;
            self.branches.cmp = None;
            self.branches.files = None;
            self.branches.restore_ask = false;
            self.branches.renaming = false;
        } else {
            self.only_dialog(pages::Dialog::Branches, cx);
            // Rebuild now rather than on the next turn.
            self.branches.key = None;
        }
        cx.notify();
    }

    /// A click on a row of the page: pick it, or complete a comparison.
    fn branch_pick(&mut self, ix: usize, cx: &mut Context<Self>) {
        let b = &mut self.branches;
        b.msg = None;
        b.restore_ask = false;
        b.renaming = false;
        if b.picking && b.selected.is_some_and(|a| a != ix) {
            b.picking = false;
            b.compare_with = Some(ix);
            return self.branch_compare(cx);
        }
        b.picking = false;
        b.selected = Some(ix);
        b.compare_with = None;
        b.cmp = None;
        b.files = None;
        let Some(session) = b.tree.as_ref().and_then(|t| t.nodes.get(ix)).map(|n| n.session.clone()) else { return cx.notify() };
        let (inbox, w) = (b.inbox2.clone(), self.waker.clone());
        std::thread::Builder::new()
            .name("ccx-branch-files".into())
            .spawn(move || {
                let f = files_info(ix, &session);
                if let Ok(mut g) = inbox.lock() {
                    g.push(Loaded::Files(f));
                }
                w.wake();
            })
            .ok();
        cx.notify();
    }

    fn branch_compare(&mut self, cx: &mut Context<Self>) {
        let b = &mut self.branches;
        let (Some(t), Some(a), Some(c)) = (b.tree.as_ref(), b.selected, b.compare_with) else { return };
        let d = t.diverge(a, c);
        let tips = (t.tip(a), t.tip(c));
        let info = |ix: usize| t.nodes.get(ix).map(|n| (n.session.clone(), n.reply.clone()));
        let (Some((sa, ra)), Some((sb, rb))) = (info(tips.0), info(tips.1)) else { return };
        b.cmp = Some(Compare { a, b: c, d: d.clone(), a_text: None, b_text: None, files: None, files_note: String::new(), loaded: false });
        let (inbox, w) = (b.inbox2.clone(), self.waker.clone());
        let source = self.branch_source();
        std::thread::Builder::new()
            .name("ccx-branch-compare".into())
            .spawn(move || {
                let text = |s: &str, r: &Option<String>| -> Option<String> {
                    source.as_ref()?.answer(s, r.as_ref()?)
                };
                let (files, files_note) = compare_files(&sa, &sb);
                let cmp = Compare { a, b: c, d, a_text: text(&sa, &ra), b_text: text(&sb, &rb), files, files_note, loaded: true };
                if let Ok(mut g) = inbox.lock() {
                    g.push(Loaded::Compare(cmp));
                }
                w.wake();
            })
            .ok();
        cx.notify();
    }

    /// Put the files back the way the selected branch's session left them. Conflicts (changed by something else since)
    /// are skipped and named; nothing runs without the confirmation shown first.
    fn branch_restore(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.branches.files.clone() else { return };
        let (inbox, w) = (self.branches.inbox2.clone(), self.waker.clone());
        std::thread::Builder::new()
            .name("ccx-branch-restore".into())
            .spawn(move || {
                let r = match open_store(&f.session) {
                    None => Err("That branch's file snapshots are gone.".to_owned()),
                    Some(cp) => {
                        let out = cp.apply(&cp.plan_final(), &Default::default());
                        let mut m = format!("Restored {} file{}.", out.restored.len(), if out.restored.len() == 1 { "" } else { "s" });
                        if !out.skipped_conflict.is_empty() {
                            m.push_str(&format!(" Skipped {} changed since by something else: {}.", out.skipped_conflict.len(), out.skipped_conflict.iter().take(3).map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect::<Vec<_>>().join(", ")));
                        }
                        if out.failed.is_empty() { Ok(m) } else { Err(format!("{m} Failed: {}", out.failed.iter().take(2).map(|(p, e)| format!("{} ({e})", p.display())).collect::<Vec<_>>().join("; "))) }
                    }
                };
                if let Ok(mut g) = inbox.lock() {
                    g.push(Loaded::Restored(r));
                }
                w.wake();
            })
            .ok();
        cx.notify();
    }

    fn branch_start_rename(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.branches.selected.and_then(|i| self.branches.tree.as_ref()?.nodes.get(i)).map(|n| n.session.clone()) else { return };
        if self.branches.name_input.is_none() {
            let input = cx.new(|cx| Composer::new(cx, "Branch name"));
            cx.subscribe(&input, |this, _, ev: &ComposerEvent, cx| {
                if let ComposerEvent::Submit(text) = ev {
                    this.branch_finish_rename(text.clone(), cx)
                }
            })
            .detach();
            self.branches.name_input = Some(input);
        }
        let current = self.state.names.get(&session).cloned().unwrap_or_default();
        if let Some(i) = self.branches.name_input.clone() {
            i.update(cx, |c, cx| c.set_text(&current, cx));
            w.focus(&i.focus_handle(cx));
        }
        self.branches.renaming = true;
        cx.notify();
    }

    /// Names are per session (our `State.names`); every prompt of a forked session is the same branch, so this names the whole session.
    fn branch_finish_rename(&mut self, text: String, cx: &mut Context<Self>) {
        if let Some(session) = self.branches.selected.and_then(|i| self.branches.tree.as_ref()?.nodes.get(i)).map(|n| n.session.clone()) {
            self.state.rename(&session, &text);
            self.save_state();
            self.saved_stale = true;
        }
        self.branches.renaming = false;
        cx.notify();
    }

    /// The full-size Branches page: the whole tree, the picked branch's actions, comparison and file state.
    pub(super) fn branches_page(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.branches.open {
            return None;
        }
        let b = &self.branches;
        let body = match b.tree.as_ref().filter(|t| !t.nodes.is_empty()) {
            None if b.loading.is_some() => {
                let rows = [(0, 0.7), (0, 0.55), (1, 0.6), (1, 0.45), (2, 0.5), (0, 0.65)].into_iter().enumerate().map(|(i, (depth, w))| {
                    div().flex().items_center().gap_2().pl(px(depth as f32 * 14.)).child(ui::skeleton(i).size(px(8.)).rounded_full()).child(ui::skeleton(i).h(px(12.)).w(relative(w)))
                });
                div().flex().flex_col().gap_3().child(ui::loading("Reading this conversation's history")).children(rows)
            }
            None => div().text_color(theme::dim()).child("Nothing to show yet: send a message first."),
            Some(t) => {
                let current = self.current_session_id();
                let mut col = div().flex().flex_col().gap_3();
                if t.branch_points() == 0 {
                    col = col.child(div().text_color(theme::dim()).child("This conversation has not split yet. A split appears when you rewind and answer differently, or continue from an earlier turn."));
                }
                let mut list = div().flex().flex_col().gap_0p5();
                for (n, r) in t.rows(12).iter().enumerate() {
                    match r {
                        BranchRow::Skipped { n: k, depth } => {
                            list = list.child(div().pl(px(8. + *depth as f32 * 14.)).text_color(theme::dim()).child(format!("⋮ {k} more turn{}", if *k == 1 { "" } else { "s" })));
                        }
                        BranchRow::Node { ix, depth, branch_point, leaf } => {
                            let (ix, node) = (*ix, &t.nodes[*ix]);
                            let on = b.selected == Some(ix);
                            let other = b.compare_with == Some(ix);
                            let mark = if node.current { "●" } else if *leaf { "○" } else { "·" };
                            let name = self.state.names.get(&node.session).cloned();
                            let foreign = current.as_deref() != Some(node.session.as_str());
                            list = list.child(
                                div()
                                    .id(("bp-row", n))
                                    .flex()
                                    .items_baseline()
                                    .gap_1p5()
                                    .pl(px(*depth as f32 * 14.))
                                    .px_1()
                                    .py(px(2.))
                                    .rounded(ui::radius(6.))
                                    .cursor_pointer()
                                    .when(on, |d| d.bg(theme::accent_bg()))
                                    .when(other, |d| d.bg(theme::surface()).border_1().border_color(theme::accent()))
                                    .hover(|s| s.bg(theme::hover_bg()))
                                    .on_click(cx.listener(move |t, _, _, cx| t.branch_pick(ix, cx)))
                                    .child(div().w(px(12.)).flex_none().child(ui::glyph(mark, 8., if node.current { theme::accent() } else { theme::dim() })))
                                    .child(div().flex_1().min_w_0().truncate().text_color(if node.current { theme::text() } else { theme::dim() }).child(ui::ellipsis(node.label.clone())))
                                    .children((foreign || name.is_some()).then(|| div().flex_none().text_xs().text_color(theme::dim()).child(name.unwrap_or_else(|| node.session.chars().take(6).collect::<String>()))))
                                    .children(branch_point.then(|| div().flex_none().text_color(theme::warn()).child("⑂"))),
                            );
                        }
                    }
                }
                col = col.child(list);
                if let Some(node) = b.selected.and_then(|i| t.nodes.get(i)) {
                    col = col.child(self.branch_detail(t, b.selected.unwrap_or(0), node, cx));
                }
                if let Some(c) = &b.cmp {
                    col = col.child(self.branch_compare_view(t, c));
                }
                col
            }
        };
        Some(super::pages::page_frame(cx, "branches-page", "Branches", String::new(), body, |t, cx| t.toggle_branches_page(cx)))
    }

    fn branch_detail(&self, t: &Tree, ix: usize, node: &ccx_history::Node, cx: &mut Context<Self>) -> Div {
        let b = &self.branches;
        let can_open = node.reply.is_some();
        let mut d = div().flex().flex_col().gap_2().p_3().rounded(ui::radius(8.)).bg(theme::panel()).border_1().border_color(theme::border());
        d = d.child(div().font_weight(FontWeight::SEMIBOLD).child(ccx_log::clip(&node.label, 600)));
        d = d.child(div().text_xs().text_color(theme::dim()).child(format!("{} turn{} down this branch  ·  session {}", t.path_to(t.tip(ix)).len().saturating_sub(t.path_to(ix).len()) + 1, if t.path_to(t.tip(ix)).len() == t.path_to(ix).len() { "" } else { "s" }, node.session.chars().take(8).collect::<String>())));
        let mut row = div().flex().flex_wrap().gap_1p5();
        row = row.child(ui::button("bp-continue", "Continue from here", Kind::Secondary).text_xs().when(!can_open, |x| x.opacity(0.5)).on_click(cx.listener(move |t, _, _, cx| {
            if t.branches.tree.as_ref().and_then(|tr| tr.nodes.get(ix)).is_some_and(|n| n.reply.is_some()) {
                t.branches.pending = Some(ix);
                cx.notify();
            }
        })));
        row = row.child(ui::button("bp-rename", "Rename branch", Kind::Ghost).text_xs().on_click(cx.listener(|t, _, w, cx| t.branch_start_rename(w, cx))));
        row = row.child(ui::button("bp-compare", if b.picking { "Click another branch" } else { "Compare" }, Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| {
            t.branches.picking = !t.branches.picking;
            cx.notify();
        })));
        d = d.child(row);
        if b.renaming {
            if let Some(i) = b.name_input.clone() {
                d = d.child(div().w_full().px_2().py_1().rounded(ui::radius(6.)).bg(theme::bg()).border_1().border_color(theme::border()).child(i)).child(div().text_xs().text_color(theme::dim()).child("Enter saves. Names the whole session this branch lives in; an empty name removes it."));
            }
        }
        if b.pending == Some(ix) {
            d = d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(div().child("Continue from this turn in a new forked session? This changes the conversation only; your files stay as they are."))
                    .child(div().flex().gap_2().child(ui::button("bp-go", "Continue from here", Kind::Primary).text_xs().on_click(cx.listener(move |t, _, _, cx| {
                        t.branches.open = false;
                        t.open_branch(ix, cx);
                    }))).child(ui::button("bp-nogo", "Cancel", Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| {
                        t.branches.pending = None;
                        cx.notify();
                    })))),
            );
        }
        // File state: only what this branch's session recorded. Never rewritten without the confirmation below.
        match &b.files {
            Some(f) if f.node == ix && f.none => d = d.child(div().text_xs().text_color(theme::dim()).child("No file snapshots for this branch (its session ran outside ccx).")),
            Some(f) if f.node == ix && f.differ.is_empty() => d = d.child(div().text_xs().text_color(theme::dim()).child(format!("Files match this branch's last state ({} recorded).", f.total))),
            Some(f) if f.node == ix => {
                let changed_by_other = f.differ.iter().filter(|(_, c)| *c).count();
                d = d.child(div().text_xs().text_color(theme::warn()).child(format!("{} of {} files differ from this branch's last state.{}", f.differ.len(), f.total, if changed_by_other > 0 { format!(" {changed_by_other} were changed by something else since and will be skipped.") } else { String::new() })));
                if b.restore_ask {
                    d = d.child(div().flex().flex_col().text_xs().font_family(ui::MONO).text_color(theme::dim()).children(f.differ.iter().take(12).map(|(p, c)| div().truncate().child(ui::ellipsis(format!("{} {}", if *c { "skip " } else { "write" }, p.display()))))).children((f.differ.len() > 12).then(|| div().child(format!("+{} more", f.differ.len() - 12)))));
                    d = d.child(div().flex().gap_2().child(ui::button("bp-restore-go", "Restore these files", Kind::Danger).text_xs().on_click(cx.listener(|t, _, _, cx| t.branch_restore(cx)))).child(ui::button("bp-restore-no", "Cancel", Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| {
                        t.branches.restore_ask = false;
                        cx.notify();
                    }))));
                } else {
                    d = d.child(div().flex().child(ui::button("bp-restore", "Restore files", Kind::Secondary).text_xs().on_click(cx.listener(|t, _, _, cx| {
                        t.branches.restore_ask = true;
                        cx.notify();
                    }))));
                }
            }
            _ => d = d.child(ui::loading("Reading file state").text_xs()),
        }
        match &b.msg {
            Some(Ok(m)) => d = d.child(div().text_color(theme::ok()).child(m.clone())),
            Some(Err(e)) => d = d.child(div().text_color(theme::danger()).child(e.clone())),
            None => {}
        }
        d
    }

    fn branch_compare_view(&self, t: &Tree, c: &Compare) -> Div {
        let side = |title: &str, only: &[usize], text: &Option<String>| {
            let mut col = div().flex_1().min_w_0().flex().flex_col().gap_1().p_2().rounded(ui::radius(8.)).bg(theme::panel()).border_1().border_color(theme::border());
            col = col.child(div().font_weight(FontWeight::SEMIBOLD).child(title.to_owned()));
            if only.is_empty() {
                col = col.child(div().text_xs().text_color(theme::dim()).child("Nothing of its own: it ends where they split."));
            }
            for &i in only.iter().take(10) {
                col = col.child(div().text_xs().truncate().child(ui::ellipsis(format!("› {}", t.nodes[i].label))));
            }
            if only.len() > 10 {
                col = col.child(div().text_xs().text_color(theme::dim()).child(format!("+{} more", only.len() - 10)));
            }
            col.child(div().pt_1().text_xs().text_color(theme::dim()).child("Last answer")).child(div().id(SharedString::from(format!("answer-{title}"))).text_xs().max_h(px(140.)).overflow_y_scroll().child(match (text, c.loaded) {
                (Some(x), _) => div().child(ccx_log::clip(x, 6000)),
                (None, true) => div().child("(no text saved)"),
                (None, false) => ui::skeleton_lines(&[0.95, 0.85, 0.6]).pt_1(),
            }))
        };
        let common = c.d.common.last().and_then(|&i| t.nodes.get(i)).map(|n| format!("Split after: {} ({} shared turn{})", ccx_log::clip(&n.label, 60), c.d.common.len(), if c.d.common.len() == 1 { "" } else { "s" })).unwrap_or_else(|| "These branches share nothing: they start apart.".to_owned());
        let mut out = div().flex().flex_col().gap_2().child(div().font_weight(FontWeight::SEMIBOLD).child("Compare")).child(div().text_xs().text_color(theme::dim()).child(common));
        out = out.child(div().flex().gap_2().child(side("Branch A", &c.d.a_only, &c.a_text)).child(side("Branch B", &c.d.b_only, &c.b_text)));
        if c.loaded {
            match &c.files {
                Some(f) if f.is_empty() => out = out.child(div().text_xs().text_color(theme::dim()).child("The two branches ended with the same files.")),
                Some(f) => {
                    out = out.child(div().text_xs().text_color(theme::dim()).child(format!("{} file{} ended up different:", f.len(), if f.len() == 1 { "" } else { "s" })));
                    out = out.child(div().flex().flex_col().text_xs().font_family(ui::MONO).children(f.iter().take(15).map(|(p, k)| {
                        let tag = match k {
                            FileCmp::Differ => "differs ",
                            FileCmp::OnlyA => "only A  ",
                            FileCmp::OnlyB => "only B  ",
                        };
                        div().truncate().child(ui::ellipsis(format!("{tag}{}", p.display())))
                    })).children((f.len() > 15).then(|| div().text_color(theme::dim()).child(format!("+{} more", f.len() - 15)))));
                }
                None => out = out.child(div().text_xs().text_color(theme::dim()).child(c.files_note.clone())),
            }
        }
        out
    }

    /// The Branches section; only shown once there is something to branch (a split or a fork).
    pub(in crate::chat) fn branches_section(&self, card: &dyn Fn(&str) -> Div, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let t = self.branches.tree.as_ref()?;
        let current = self.current_session_id();
        if t.branch_points() == 0 {
            return None;
        }
        let rows = t.rows(KEEP_RUN);
        let mut out = card(&format!("Branches · {}", t.branch_points() + 1));
        out = out.child(div().flex().child(ui::button("branch-expand", "Open full view", Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.toggle_branches_page(cx)))));
        for (n, r) in rows.iter().enumerate() {
            match r {
                BranchRow::Skipped { n: k, depth } => {
                    out = out.child(div().pl(px(8. + *depth as f32 * 12.)).text_color(theme::dim()).child(format!("⋮ {k} more turn{}", if *k == 1 { "" } else { "s" })));
                }
                BranchRow::Node { ix, depth, branch_point, leaf } => {
                    let node = &t.nodes[*ix];
                    let ix = *ix;
                    let mark = if node.current { "●" } else if *leaf { "○" } else { "·" };
                    let here = node.current && *leaf;
                    let can_open = node.reply.is_some() && !here;
                    let other = current.as_deref() != Some(node.session.as_str());
                    let name = self.state.names.get(&node.session).cloned();
                    let tip = format!(
                        "{}{}{}",
                        if *branch_point { "Branch point. " } else { "" },
                        if other { format!("In session {}. ", name.unwrap_or_else(|| node.session.chars().take(8).collect())) } else { String::new() },
                        if can_open { "Click to continue from this turn" } else if here { "You are here" } else { "No answer saved after this prompt" }
                    );
                    out = out.child(
                        div()
                            .id(("branch", n))
                            .flex()
                            .items_baseline()
                            .gap_1p5()
                            .pl(px(*depth as f32 * 12.))
                            .py(px(1.))
                            .rounded(ui::radius(6.))
                            .text_color(if node.current { theme::text() } else { theme::dim() })
                            .when(can_open, |d| d.cursor_pointer().hover(|s| s.bg(theme::accent_bg())))
                            .tooltip(ui::tip_owned(tip))
                            .child(div().w(px(12.)).flex_none().child(ui::glyph(mark, 8., if node.current { theme::accent() } else { theme::dim() })))
                            .child(div().flex_1().min_w_0().truncate().child(ui::ellipsis(node.label.clone())))
                            .children(branch_point.then(|| div().flex_none().text_color(theme::warn()).child("⑂")))
                            .when(can_open, |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| {
                                    this.branches.pending = Some(ix);
                                    cx.notify();
                                }))
                            }),
                    );
                }
            }
        }
        if let Some(node) = self.branches.pending.and_then(|i| t.nodes.get(i)) {
            let ix = self.branches.pending.unwrap_or(0);
            out = out.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_2()
                    .rounded(ui::radius(8.))
                    .bg(theme::panel())
                    .border_1()
                    .border_color(theme::warn().opacity(0.6))
                    .child(div().child(format!("Continue from “{}” in a new forked session? This changes the conversation only; your files stay as they are (use Rewind to restore them).", ccx_log::clip(&node.label, 60))))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(ui::button("branch-open", "Continue from here", Kind::Primary).on_click(cx.listener(move |this, _, _, cx| this.open_branch(ix, cx))))
                            .child(ui::button("branch-cancel", "Cancel", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                                this.branches.pending = None;
                                cx.notify();
                            }))),
                    ),
            );
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccx_history::Fork;
    use core::prelude::v1::test; // `gpui::*` also exports a `test` macro
    use std::collections::BTreeMap;

    #[gpui::test]
    fn continuing_from_a_branch_resumes_at_that_message_and_records_the_fork(cx: &mut gpui::TestAppContext) {
        let exe = crate::test_mock::exe("mock-claude");
        cx.executor().allow_parking();
        let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sess-1.jsonl");
        std::fs::write(&file, "{\"parentUuid\":null,\"type\":\"user\",\"uuid\":\"p1\",\"message\":{\"content\":\"hi\"}}
").unwrap();
        view.update(cx, |v, cx| {
            v.open_branch_at("sess-1", "a1", "hi", &file, cx);
            // The next spawn gets exactly this resume point (ccx-session turns it into --resume-session-at + --fork-session).
            assert_eq!((v.resume.as_deref(), v.resume_at.as_deref()), (Some("sess-1"), Some("a1")));
            assert_eq!(v.pending_fork.as_ref().map(|p| p.1.as_str()), Some("a1"));
            assert!(v.transcript.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(s)) if s.contains("Files on disk are unchanged"))));
            assert!(v.checkpoints.is_none(), "opening a branch never touches files or checkpoints");
        });
    }

    #[test]
    fn related_follows_forks_both_ways_and_stops_on_cycles() {
        let f = |p: &str| Fork { parent: p.into(), at: "u".into(), ts: 1 };
        let forks = BTreeMap::from([("B".to_owned(), f("A")), ("C".to_owned(), f("B")), ("X".to_owned(), f("Y")), ("A".to_owned(), f("C"))]);
        let mut r = related("B", &forks);
        assert_eq!(r[0], "B");
        r.sort();
        assert_eq!(r, ["A", "B", "C"], "ancestors and descendants, but not the unrelated pair");
        assert_eq!(related("lonely", &forks), ["lonely"]);
    }
}
