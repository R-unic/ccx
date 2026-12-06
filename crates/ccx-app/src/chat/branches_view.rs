//! X7: the Branches card in the context panel. Shows where this conversation split (rewinds inside the file and forks
//! into other sessions), highlights the current path, and continues from any earlier turn in a forked session.
//!
//! The tree is read from the CLI's history files (never written) plus ccx's own fork records in `State::forks`, on a
//! background thread, and rebuilt after each turn. Opening a branch changes the conversation only: files on disk are
//! never touched here (the Edited-files card and rewind handle files, with their own confirmations).

use super::*;
use ccx_history::{Row as BranchRow, Tree};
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
        if !open || busy {
            return;
        }
        let Some(id) = id else { return };
        let key = (id.clone(), turns);
        if b.key.as_ref() == Some(&key) || b.loading.as_ref() == Some(&key) {
            return;
        }
        let Some(root) = ccx_history::LocalBackend::default_dir().filter(|_| !cfg!(test)) else { return };
        b.loading = Some(key.clone());
        let (forks, inbox, w) = (self.state.forks.clone(), b.inbox.clone(), self.waker.clone());
        std::thread::Builder::new()
            .name("ccx-branches".into())
            .spawn(move || {
                let ids = related(&id, &forks);
                let sessions: Vec<(String, Vec<ccx_history::Line>)> = ids.iter().filter_map(|s| ccx_history::session_path(&root, s).map(|p| (s.clone(), ccx_history::read_lines(&p)))).collect();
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
        let (Some(reply), Some(root)) = (node.reply.clone(), ccx_history::LocalBackend::default_dir()) else { return };
        let Some(path) = ccx_history::session_path(&root, &node.session) else { return };
        self.open_branch_at(&node.session, &reply, &node.label, &path, cx);
    }

    /// Show `path`'s saved text and arrange for the next spawn to resume `session` forked at the assistant message `reply`.
    pub(super) fn open_branch_at(&mut self, session: &str, reply: &str, label: &str, path: &std::path::Path, cx: &mut Context<Self>) {
        let keep = self.saved.clone();
        let cwd = self.cwd.clone();
        self.new_session(cwd, cx);
        self.saved = keep;
        load_history_into(&mut self.transcript, path);
        self.live_from = self.transcript.items.len();
        self.history_seen.insert(session.to_owned(), std::fs::metadata(path).map(|m| m.len()).unwrap_or(0));
        self.resume = Some(session.to_owned());
        self.resume_at = Some(reply.to_owned());
        self.pending_fork = Some((session.to_owned(), reply.to_owned()));
        self.outbox = Default::default();
        self.transcript.push_notice(Notice::Info(format!(
            "Your next message continues from “{label}” in a new forked session. Messages above that came after it belong to other branches. Files on disk are unchanged."
        )));
        self.branches.pending = None;
        cx.notify();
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
                            .rounded_md()
                            .text_color(if node.current { theme::text() } else { theme::dim() })
                            .when(can_open, |d| d.cursor_pointer().hover(|s| s.bg(theme::accent_bg())))
                            .tooltip(ui::tip_owned(tip))
                            .child(div().w(px(12.)).flex_none().text_color(if node.current { theme::accent() } else { theme::dim() }).child(mark))
                            .child(div().flex_1().min_w_0().truncate().child(node.label.clone()))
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
                    .rounded_lg()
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
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("mock-claude.exe");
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
