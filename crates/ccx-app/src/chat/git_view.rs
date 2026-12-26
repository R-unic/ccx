//! Git awareness (X2): branch chip in the header, a Git card in the context panel with the dirty files and their diffs, a
//! commit flow with an explicit confirmation, and the worktree lifecycle (merge, remove) for sessions that run in one.
//!
//! Everything shells out to `git` through `ccx-git` on a background thread. Refresh happens when `.git/HEAD` or
//! `.git/index` change (checked by the existing 0.7 s file tick, two `stat` calls) and after every turn.

use super::*;

/// A write that waits for the user's confirmation, with the exact commands shown.
#[derive(Clone, PartialEq)]
pub(super) enum GitAction {
    Commit,
    /// Publish or update the current branch on its remote (never forced).
    Push { branch: String, has_upstream: bool },
    Merge { main: PathBuf, branch: String },
    /// Merge the branch (conflicts found first, main untouched), then remove the folder and the branch.
    MergeRemove { main: PathBuf, branch: String },
    Remove { main: PathBuf, base: String, force: bool },
}

impl GitAction {
    /// What the Confirm button says while the action runs.
    fn busy(&self) -> &'static str {
        match self {
            GitAction::Commit => "Committing…",
            GitAction::Push { .. } => "Pushing…",
            GitAction::Merge { .. } | GitAction::MergeRemove { .. } => "Merging…",
            GitAction::Remove { .. } => "Removing…",
        }
    }
}

pub(super) struct GitUi {
    pub status: Option<ccx_git::Status>,
    pub cwd: PathBuf,
    pub loading: bool,
    /// Paths (as git reports them) ticked for a commit. Empty = none.
    pub selected: HashSet<String>,
    pub pending: Option<GitAction>,
    /// The confirmed action running in each folder. Its card stays busy until git returns.
    pub running: HashMap<PathBuf, GitAction>,
    pub message: Option<Entity<Composer>>,
    /// Outcome of the last write, or its error.
    pub result: Option<Result<String, String>>,
    pub stamp: Option<(Option<SystemTime>, Option<SystemTime>)>,
    /// Main checkout and base branch when this session's folder is a linked worktree.
    pub worktree: Option<(PathBuf, String)>,
    /// Top level of the repository, found during refresh so rendering never shells out.
    pub root: Option<PathBuf>,
    /// The full Git page is showing (`pages.rs`).
    pub open: bool,
    /// A "Draft with Claude" run is in flight.
    pub drafting: bool,
    /// A refresh was requested while one was running; rerun when it finishes.
    pub stale: bool,
    /// [`crate::guard::key`] of every file any session's `Edit` (or Bash edit) recorded in the guard ledger, read during
    /// refresh. Keeps a file another session changed marked as Claude's.
    pub ledger_edits: HashSet<String>,
    /// Last known status per folder, so switching to a session shows its branch at once while the refresh runs.
    pub cache: HashMap<PathBuf, CachedGit>,
    /// Entries whose diff is open, by path as git reports it. `None` while the first read runs.
    pub diffs: HashMap<String, Option<Result<OpenDiff, String>>>,
}

/// The diffs under one row of the changed files.
pub(super) struct OpenDiff {
    /// One file, or the files of an untracked folder; each with what to say when it has no lines to show.
    pub files: Vec<(EditPreview, &'static str)>,
    pub more: usize,
}

fn read_diff(dir: &std::path::Path, entry: &ccx_git::Entry) -> Result<OpenDiff, String> {
    let p = ccx_git::patches(dir, entry)?;
    let files = p.files.into_iter().map(|f| {
        let (diff, note) = match &f.patch {
            Some(t) => (ccx_diff::parse_unified(t), ccx_diff::empty_patch_note(t)),
            None => (ccx_diff::FileDiff::default(), "Too large to preview."),
        };
        (EditPreview { path: f.path, diff, is_write: false }, note)
    });
    Ok(OpenDiff { files: files.collect(), more: p.more })
}

/// Status, linked-worktree info and repo root last read for one folder.
pub(super) type CachedGit = (Option<ccx_git::Status>, Option<(PathBuf, String)>, Option<PathBuf>);

impl GitUi {
    pub fn new() -> Self {
        GitUi { diffs: HashMap::new(), cache: HashMap::new(), ledger_edits: HashSet::new(), stale: false, open: false, drafting: false, status: None, cwd: PathBuf::new(), loading: false, selected: HashSet::new(), pending: None, running: HashMap::new(), message: None, result: None, stamp: None, worktree: None, root: None }
    }
}

/// `.git` folder of `dir` (follows the `gitdir:` pointer of a linked worktree).
fn git_dir(dir: &std::path::Path) -> Option<PathBuf> {
    let dot = dir.ancestors().map(|d| d.join(".git")).find(|p| p.exists())?;
    if dot.is_dir() {
        return Some(dot);
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let p = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    Some(PathBuf::from(p))
}

fn mtime(p: PathBuf) -> Option<SystemTime> {
    std::fs::metadata(p).ok().and_then(|m| m.modified().ok())
}

/// Modified times of `.git/HEAD` and `.git/index` for `dir` (a few `stat` calls).
pub(super) fn git_stamp(dir: &std::path::Path) -> Option<(Option<SystemTime>, Option<SystemTime>)> {
    git_dir(dir).map(|g| (mtime(g.join("HEAD")), mtime(g.join("index"))))
}

impl ChatView {
    /// Refresh when HEAD or the index changed, or the folder changed. `stamp` comes from [`git_stamp`], read off-thread.
    pub(super) fn git_tick(&mut self, stamp: Option<(Option<SystemTime>, Option<SystemTime>)>, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        if self.git.cwd != self.cwd || stamp != self.git.stamp {
            self.git.stamp = stamp;
            self.git_refresh(cx);
        }
    }

    pub(super) fn git_refresh(&mut self, cx: &mut Context<Self>) {
        if self.git.loading {
            // A refresh is in flight and may have read the old HEAD: run once more when it lands.
            self.git.stale = true;
            return;
        }
        if !in_git_repo(&self.cwd) {
            self.git.status = None;
            self.git.diffs.clear();
            self.git.cwd = self.cwd.clone();
            return;
        }
        self.git.stale = false;
        self.git.loading = true;
        let cwd = self.cwd.clone();
        cx.spawn(async move |this, cx| {
            let c = cwd.clone();
            let (status, wt, root, ledger) = cx
                .background_executor()
                .spawn(async move {
                    let st = ccx_git::status(&c).ok().flatten();
                    // A linked worktree: the first `worktree list` entry is the main checkout.
                    let wt = ccx_git::list_worktrees(&c).ok().and_then(|l| {
                        let linked = c.join(".git").is_file() || c.ancestors().any(|d| d.join(".git").is_file());
                        let main = l.first()?.clone();
                        (linked && l.len() > 1).then(|| (main.path, main.branch.unwrap_or_else(|| "HEAD".into())))
                    });
                    let root = ccx_git::run(&c, &["rev-parse", "--show-toplevel"]).ok().map(|o| PathBuf::from(o.stdout.trim()));
                    let ledger: HashSet<String> = crate::guard::Store::default_dir()
                        .map(|d| crate::guard::Store::new(d).records().into_iter().filter(|r| r.kind == crate::guard::Kind::Edit).map(|r| crate::guard::key(&r.path)).collect())
                        .unwrap_or_default();
                    (st, wt, root, ledger)
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.git.loading = false;
                if t.cwd == cwd {
                    t.git.cwd = cwd;
                    // Drop ticks for files that are no longer dirty.
                    if let Some(s) = &status {
                        let live: HashSet<&str> = s.entries.iter().map(|e| e.path.as_str()).collect();
                        t.git.selected.retain(|p| live.contains(p.as_str()));
                        t.git.diffs.retain(|p, _| live.contains(p.as_str()));
                    }
                    t.git.cache.insert(t.cwd.clone(), (status.clone(), wt.clone(), root.clone()));
                    t.git.status = status;
                    t.git.worktree = wt;
                    t.git.root = root;
                    t.git.ledger_edits = ledger;
                    // What an open diff shows may have changed; the old rows stay up until the new ones are read.
                    for path in t.git.diffs.keys().cloned().collect::<Vec<_>>() {
                        t.git_load_diff(path, cx);
                    }
                    cx.notify();
                }
                if t.git.stale {
                    t.git_refresh(cx);
                }
            });
        })
        .detach();
    }

    fn git_toggle(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.git.selected.remove(path) {
            self.git.selected.insert(path.to_owned());
        }
        cx.notify();
    }

    /// Open or close the diff under a changed file.
    pub(super) fn git_toggle_diff(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.git.diffs.remove(path).is_none() {
            self.git.diffs.insert(path.to_owned(), None);
            self.git_load_diff(path.to_owned(), cx);
        }
        cx.notify();
    }

    fn git_load_diff(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(entry) = self.git.status.as_ref().and_then(|s| s.entries.iter().find(|e| e.path == path)).cloned() else { return };
        let cwd = self.cwd.clone();
        cx.spawn(async move |this, cx| {
            let dir = cwd.clone();
            let read = cx.background_executor().spawn(async move { read_diff(&dir, &entry) }).await;
            let _ = this.update(cx, |t, cx| {
                // Closed meanwhile, or another session's folder is on screen: drop it.
                if let Some(slot) = t.git.diffs.get_mut(&path).filter(|_| t.cwd == cwd) {
                    *slot = Some(read);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Every changed file is ticked, including any past the end of the shown list.
    fn git_all_selected(&self) -> bool {
        self.git.status.as_ref().is_some_and(|s| !s.entries.is_empty() && s.entries.iter().all(|e| self.git.selected.contains(&e.path)))
    }

    /// Tick every changed file, or clear the ticks when they are all ticked already.
    pub(super) fn git_toggle_all(&mut self, cx: &mut Context<Self>) {
        if self.git_all_selected() {
            self.git.selected.clear();
        } else if let Some(s) = &self.git.status {
            self.git.selected.extend(s.entries.iter().map(|e| e.path.clone()));
        }
        cx.notify();
    }

    fn git_select_edited(&mut self, cx: &mut Context<Self>) {
        let edited: Vec<PathBuf> = self.changed_files().into_iter().map(|(p, _, _)| p).collect();
        if let Some(s) = &self.git.status {
            let root = self.git.root.clone();
            for e in &s.entries {
                if self.is_edited(&e.path, root.as_deref(), &edited) {
                    self.git.selected.insert(e.path.clone());
                }
            }
        }
        cx.notify();
    }

    /// True when `rel` (relative to the repo root) is a file this session edited, or that any session's edit recorded in
    /// the guard ledger (so work another session did still counts as Claude's).
    fn is_edited(&self, rel: &str, root: Option<&std::path::Path>, edited: &[PathBuf]) -> bool {
        let abs = root.map(|r| r.join(rel)).unwrap_or_else(|| self.cwd.join(rel));
        let norm = |p: &std::path::Path| p.to_string_lossy().replace('\\', "/").to_lowercase();
        let a = norm(&abs);
        edited.iter().any(|e| norm(e) == a) || self.git.ledger_edits.contains(&crate::guard::key(&abs.to_string_lossy()))
    }

    pub(super) fn git_ask_commit(&mut self, cx: &mut Context<Self>) {
        if self.git.selected.is_empty() {
            self.git.result = Some(Err("Tick the files to commit first.".into()));
            return cx.notify();
        }
        let mut files: Vec<String> = self.git.selected.iter().cloned().collect();
        files.sort();
        let draft = ccx_git::summarize_files(&files);
        let msg = self.git.message.get_or_insert_with(|| cx.new(|cx| Composer::new(cx, "Commit message"))).clone();
        msg.update(cx, |c, cx| c.set_text(&draft, cx));
        self.git.pending = Some(GitAction::Commit);
        self.git.result = None;
        cx.notify();
    }

    /// Fill the commit message from a one-shot small-model run over the selected files' diff. The user still edits
    /// and confirms; a failure leaves the free local summary in place.
    /// The session's own agent, set up for one short draft: Claude on its small model, ChatGPT on the session's model at
    /// low effort, signed in as the session is.
    fn drafter(&self) -> Option<ccx_git::draft::Drafter> {
        use ccx_git::draft::Drafter;
        if self.agent != ccx_session::Agent::Codex {
            return Some(Drafter::Claude { program: self.opts.claude.clone(), model: "haiku".into() });
        }
        let codex = self.codex_for(self.codex_login)?;
        let (model, effort) = self.codex_draft_model();
        Some(Drafter::Codex { program: codex.program, home: codex.home, model, effort })
    }

    pub(super) fn git_draft(&mut self, cx: &mut Context<Self>) {
        if self.git.drafting || self.git.selected.is_empty() {
            return;
        }
        let Some(mut by) = self.drafter() else {
            self.git.result = Some(Err("Codex is not installed, so ChatGPT cannot draft this message.".into()));
            return cx.notify();
        };
        self.git.drafting = true;
        self.git.result = None;
        let mut files: Vec<String> = self.git.selected.iter().cloned().collect();
        files.sort();
        let cwd = self.cwd.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async move {
                    let diff = ccx_git::diff_for_draft(&cwd, &files, 12_000);
                    // No session has said which models this login has: ask, since the config's own may not be one of them.
                    if let ccx_git::draft::Drafter::Codex { program, home, model: model @ None, .. } = &mut by {
                        let codex = ccx_session::codex_history::Codex { program: program.clone(), home: home.clone() };
                        *model = ccx_session::codex_history::list_models(&codex).ok().and_then(|l| l.into_iter().find(|m| m.is_default)).map(|m| m.id);
                    }
                    ccx_git::draft::run(&by, &std::env::temp_dir().join("ccx-draft"), &diff, Duration::from_secs(90))
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.git.drafting = false;
                match r {
                    Ok(m) => {
                        if let (Some(c), Some(GitAction::Commit)) = (t.git.message.clone(), t.git.pending.clone()) {
                            c.update(cx, |c, cx| c.set_text(&m, cx));
                        }
                    }
                    Err(e) => t.git.result = Some(Err(e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn git_ask_push(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &self.git.status else { return };
        let Some(branch) = s.branch.clone().filter(|_| !s.detached()) else {
            self.git.result = Some(Err("Detached HEAD: check out a branch before pushing.".into()));
            return cx.notify();
        };
        self.git.pending = Some(GitAction::Push { branch, has_upstream: s.upstream.is_some() });
        self.git.result = None;
        cx.notify();
    }

    fn git_cancel(&mut self, cx: &mut Context<Self>) {
        self.git.pending = None;
        cx.notify();
    }

    /// Run the confirmed action on a background thread, then refresh.
    pub(super) fn git_confirm(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.git.pending.clone() else { return };
        if self.git.running.contains_key(&self.cwd) {
            return;
        }
        if matches!(action, GitAction::MergeRemove { .. }) {
            return self.git_merge_remove(cx);
        }
        let cwd = self.cwd.clone();
        let mut files: Vec<String> = self.git.selected.iter().cloned().collect();
        files.sort();
        let message = self.git.message.as_ref().map(|m| m.read(cx).text().to_owned()).unwrap_or_default();
        let worktree = self.git.worktree.clone();
        let trailer = Some(self.settings.commit_trailer.clone()).filter(|t| !t.is_empty());
        let run_action = action.clone();
        let is_commit = matches!(action, GitAction::Commit);
        // Said on the card at once: a push can take seconds.
        let folder = self.cwd.clone();
        self.git.running.insert(folder.clone(), action);
        self.git.result = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r: Result<String, String> = cx
                .background_executor()
                .spawn(async move {
                    match run_action {
                        GitAction::Commit => ccx_git::commit(&cwd, &files, &message, trailer.as_deref()),
                        GitAction::Push { branch, has_upstream } => ccx_git::push(&cwd, &branch, has_upstream),
                        GitAction::Merge { main, branch } => {
                            let o = ccx_git::run(&main, &["merge", "--no-edit", &branch])?;
                            if o.ok { Ok(o.stdout.lines().last().unwrap_or("merged").to_owned()) } else { Err(o.stderr.lines().chain(o.stdout.lines()).find(|l| !l.trim().is_empty()).unwrap_or("merge failed").to_owned()) }
                        }
                        GitAction::Remove { main, base, force } => ccx_git::remove_worktree(&main, &cwd, &base, force, force).map(|()| "Worktree removed.".to_owned()),
                        GitAction::MergeRemove { .. } => unreachable!("handled by git_merge_remove"),
                    }
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.git.running.remove(&folder);
                match &r {
                    Ok(_) => {
                        t.git.pending = None;
                        t.git.selected.clear();
                        if is_commit {
                            let cwd = t.cwd.clone();
                            t.workflows.check_commit(&cwd);
                            t.retry_waiting_merges(cx);
                        }
                    }
                    // A refused removal offers the explicit override instead of closing.
                    Err(_) => {
                        if let (Some(GitAction::Remove { main, base, .. }), Some(_)) = (t.git.pending.clone(), worktree) {
                            t.git.pending = Some(GitAction::Remove { main, base, force: false });
                        }
                    }
                }
                t.git.result = Some(r);
                t.git.stamp = None;
                t.git_refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// "Merge and remove": the checks run first and the session's process, which holds the folder, is only stopped when
    /// they pass, so a conflict or unfinished work costs nothing. It starts again on the next message.
    fn git_merge_remove(&mut self, cx: &mut Context<Self>) {
        if self.turn_active {
            self.git.result = Some(Err("A turn is running here. Merge and remove once it has finished.".into()));
            cx.notify();
            return;
        }
        let dir = self.cwd.clone();
        // Where the conversation goes on once its folder is gone.
        let home = match &self.git.pending {
            Some(GitAction::MergeRemove { main, .. }) => main.clone(),
            _ => ccx_history::project_of(&dir),
        };
        if let Some(action) = self.git.pending.clone() {
            self.git.running.insert(dir.clone(), action);
        }
        self.git.result = None;
        cx.notify();
        let folder = dir.clone();
        cx.spawn(async move |this, cx| {
            let d = dir.clone();
            let clear = cx.background_executor().spawn(async move { matches!(ccx_git::auto_merge_preview(&d), ccx_git::AutoMerge::Merged { .. } | ccx_git::AutoMerge::Nothing) }).await;
            if clear {
                let _ = this.update(cx, |t, _| {
                    t.stop_session();
                });
            }
            let r = cx
                .background_executor()
                .spawn(async move {
                    // The process tree needs a moment to release the folder; repeating is safe, the merge is done once.
                    let until = Instant::now() + Duration::from_secs(5);
                    loop {
                        let r = ccx_git::merge_and_remove(&dir);
                        if clear && Instant::now() < until && r.as_ref().is_err_and(|e| e.contains("the worktree stays")) {
                            std::thread::sleep(Duration::from_millis(250));
                            continue;
                        }
                        return r;
                    }
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.git.running.remove(&folder);
                if let Ok(said) = &r {
                    t.git.pending = None;
                    t.git.selected.clear();
                    // The CLI finds the conversation from the main checkout and drops its worktree binding (checked with
                    // the folder removed, docs/findings/cli-protocol.md), so the next message resumes it there.
                    t.cwd = home;
                    t.transcript.push_notice(Notice::Info(format!("{said} The conversation goes on in {} with your next message.", t.cwd.display())));
                }
                t.git.result = Some(r);
                t.git.stamp = None;
                t.git_refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Header chip: branch, ahead/behind and a dirty dot. Click opens the context panel (where the files are).
    pub(super) fn branch_chip(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let s = self.git.status.as_ref()?;
        let dirty = s.entries.len();
        Some(
            div()
                .id("hdr-branch")
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .py(px(2.))
                .rounded_full()
                .bg(theme::panel())
                .border_1()
                .border_color(theme::border())
                .text_xs()
                .text_color(theme::dim())
                .cursor_pointer()
                .tooltip(ui::tip(if dirty == 0 { "Clean working tree  ·  open Git" } else { "Changed files  ·  open Git" }))
                .on_click(cx.listener(|t, _, _, cx| t.toggle_git_page(cx)))
                .child(ui::glyph("⎇", 14., theme::dim()))
                .child(s.label())
                .children((dirty > 0).then(|| div().size(px(6.)).rounded_full().bg(theme::warn()))),
        )
    }

    /// Body of the Git page: the branch, a pending confirmation, then the changed files.
    pub(super) fn git_section(&self, cx: &mut Context<Self>) -> Option<Div> {
        let s = self.git.status.as_ref()?;
        let mut page = div().flex().flex_col().gap_3().child(self.git_branch_card(s, cx));
        match &self.git.result {
            Some(Ok(m)) => page = page.child(pages::banner("✓", theme::ok(), m.clone())),
            Some(Err(e)) => page = page.child(pages::banner("⚠", theme::danger(), e.clone())),
            None => {}
        }
        // Above the file list, so the question is in view however long the list is.
        page = page.children(self.git.running.get(&self.cwd).or(self.git.pending.as_ref()).map(|a| self.git_confirm_card(a, cx)));
        Some(page.child(if s.entries.is_empty() { pages::card().child(pages::empty("✓", theme::ok(), "Working tree clean", "Nothing to commit.")) } else { self.git_changes_card(s, cx) }))
    }

    /// Branch, upstream, ahead/behind and push; the worktree actions when this is a linked worktree.
    fn git_branch_card(&self, s: &ccx_git::Status, cx: &mut Context<Self>) -> Div {
        let name = match (&s.branch, &s.oid) {
            (Some(b), _) => b.clone(),
            (None, Some(o)) => format!("detached {o}"),
            (None, None) => "no commits".into(),
        };
        let tracking = match &s.upstream {
            Some(u) if s.ahead == 0 && s.behind == 0 => format!("Up to date with {u}"),
            Some(u) => format!("Tracking {u}"),
            None => "Not published to a remote".into(),
        };
        let push = (s.branch.is_some() && !s.detached() && (s.ahead > 0 || s.upstream.is_none())).then(|| {
            let label = if s.upstream.is_none() { "Publish branch".to_owned() } else { format!("Push {} commit{}", s.ahead, if s.ahead == 1 { "" } else { "s" }) };
            ui::button("git-push", label, ui::Kind::Secondary).on_click(cx.listener(|t, _, _, cx| t.git_ask_push(cx)))
        });
        let mut card = pages::card().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(ui::glyph_tile("⎇", theme::accent(), 36.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().min_w_0().truncate().text_base().font_weight(FontWeight::SEMIBOLD).child(ui::ellipsis(name)))
                                .children((s.ahead > 0).then(|| pages::chip(format!("↑ {}", s.ahead), theme::accent())))
                                .children((s.behind > 0).then(|| pages::chip(format!("↓ {}", s.behind), theme::warn()))),
                        )
                        .child(div().truncate().text_xs().text_color(theme::dim()).child(ui::ellipsis(tracking))),
                )
                .children(push),
        );
        if let Some((main, base)) = &self.git.worktree {
            let of = main.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let (m2, b2, br) = (main.clone(), base.clone(), s.branch.clone().unwrap_or_default());
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pt_3()
                    .border_t_1()
                    .border_color(theme::border())
                    .child(div().flex_1().min_w_0().text_xs().text_color(theme::dim()).child(format!("Worktree of {of}")))
                    .child(ui::button("git-merge", format!("Merge into {base}"), ui::Kind::Secondary).text_xs().on_click(cx.listener(move |t, _, _, cx| {
                        t.git.pending = Some(GitAction::Merge { main: m2.clone(), branch: br.clone() });
                        t.git.result = None;
                        cx.notify();
                    })))
                    .child(ui::button("git-merge-remove", "Merge and remove", ui::Kind::Primary).text_xs().tooltip(ui::tip("Merge the branch into the main checkout, then remove this folder and the branch. A conflict, unfinished work or a commit that did not merge stops it before anything is removed.")).on_click(cx.listener({
                        let (m, br) = (main.clone(), s.branch.clone().unwrap_or_default());
                        move |t, _, _, cx| {
                            t.git.pending = Some(GitAction::MergeRemove { main: m.clone(), branch: br.clone() });
                            t.git.result = None;
                            cx.notify();
                        }
                    })))
                    .child(ui::button("git-remove", "Remove worktree", ui::Kind::Ghost).text_xs().on_click(cx.listener(move |t, _, _, cx| {
                        t.git.pending = Some(GitAction::Remove { main: main_of(t), base: b2.clone(), force: false });
                        t.git.result = None;
                        cx.notify();
                    }))),
            );
        }
        card
    }

    /// The changed files with their ticks, and the buttons that act on the ticked ones.
    fn git_changes_card(&self, s: &ccx_git::Status, cx: &mut Context<Self>) -> Div {
        const SHOWN: usize = 200;
        let edited: Vec<PathBuf> = self.changed_files().into_iter().map(|(p, _, _)| p).collect();
        let picked = self.git.selected.len();
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Changes"))
            .child(pages::chip(s.entries.len().to_string(), theme::dim()))
            .child(div().flex_1())
            .child(ui::button("git-sel-all", if self.git_all_selected() { "Deselect all" } else { "Select all" }, ui::Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.git_toggle_all(cx))))
            .child(ui::button("git-sel-edited", format!("Select {}'s edits", self.agent.name()), ui::Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.git_select_edited(cx))))
            .child(ui::button("git-commit", match picked {
                0 => "Commit".to_owned(),
                1 => "Commit 1 file".to_owned(),
                n => format!("Commit {n} files"),
            }, if picked > 0 { ui::Kind::Primary } else { ui::Kind::Secondary }).text_xs().on_click(cx.listener(|t, _, _, cx| t.git_ask_commit(cx))));
        let rows = s.entries.iter().take(SHOWN).enumerate().map(|(i, e)| {
            let on = self.git.selected.contains(&e.path);
            let path = e.path.clone();
            let mine = self.is_edited(&e.path, self.git.root.as_deref(), &edited);
            let code = if e.is_untracked() { "?".to_owned() } else { format!("{}{}", e.staged.letter(), e.unstaged.letter()).trim().to_owned() };
            let tint = match () {
                _ if code.contains('D') || code.contains('U') => theme::danger(),
                _ if code.contains('A') || e.is_untracked() => theme::ok(),
                _ if code.contains('M') => theme::warn(),
                _ => theme::accent(),
            };
            // An untracked folder is reported with a trailing slash; it stays part of the name.
            let cut = e.path.trim_end_matches('/').rfind('/').map_or(0, |i| i + 1);
            let (dir, file) = e.path.split_at(cut);
            let shown = self.git.diffs.get(&e.path);
            let open = e.path.clone();
            let toggle = div()
                .id(("git-diff-toggle", i))
                .flex_none()
                .w(px(20.))
                .flex()
                .justify_center()
                .rounded(ui::radius(4.))
                .text_color(theme::dim())
                .hover(|d| d.bg(theme::panel()).text_color(theme::text()))
                .tooltip(ui::tip(if shown.is_some() { "Hide changes" } else { "View changes" }))
                .child(if shown.is_some() { "▾" } else { "▸" })
                .on_click(cx.listener(move |t, _, _, cx| {
                    // The row under it ticks the file.
                    cx.stop_propagation();
                    t.git_toggle_diff(&open, cx)
                }));
            let row = div()
                .id(("git-row", i))
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(ui::radius(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(theme::selected_bg()))
                .hover(|d| d.bg(theme::hover_bg()))
                .on_click(cx.listener(move |t, _, _, cx| t.git_toggle(&path, cx)))
                .child(toggle)
                .child(ui::check_box(on))
                .child(div().flex_none().w(px(24.)).flex().justify_center().rounded(ui::radius(4.)).bg(tint.opacity(0.14)).font_family(ui::MONO).text_xs().text_color(tint).child(code))
                .child(div().min_w_0().truncate().child(ui::ellipsis(file.to_owned())))
                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme::dim()).child(ui::ellipsis(dir.to_owned())))
                .children(mine.then(|| pages::chip(self.agent.name(), theme::accent())));
            div().w_full().min_w_0().flex().flex_col().gap_1().child(row).children(shown.map(|d| self.git_diff_panel(d.as_ref())))
        });
        pages::card()
            .child(head)
            .child(div().flex().flex_col().gap(px(2.)).children(rows))
            .children((s.entries.len() > SHOWN).then(|| div().text_xs().text_color(theme::dim()).child(format!("+{} more", s.entries.len() - SHOWN))))
    }

    /// What an open row shows: each file's line counts and rows, in the same view as the edit cards.
    fn git_diff_panel(&self, read: Option<&Result<OpenDiff, String>>) -> Div {
        let note = |text: String, tint: Hsla| div().text_xs().text_color(tint).child(text);
        let panel = div().w_full().min_w_0().flex().flex_col().gap_2().pl(px(28.)).pb_2();
        let d = match read {
            None => return panel.child(note("Reading changes…".into(), theme::dim())),
            Some(Err(e)) => return panel.child(note(e.clone(), theme::danger())),
            Some(Ok(d)) => d,
        };
        let folder = d.more > 0 || d.files.len() > 1;
        panel
            .children(d.files.iter().map(|(p, why)| {
                let lines = p.diff.too_large || !p.diff.hunks.is_empty();
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            // A folder's row does not say which files are in it.
                            .children((folder || p.path.ends_with('/')).then(|| div().min_w_0().truncate().text_xs().font_family(ui::MONO).text_color(theme::dim()).child(ui::ellipsis(p.path.clone()))))
                            .children(lines.then(|| crate::tool_card::counts(&p.diff))),
                    )
                    .child(if lines { crate::tool_card::diff_view(&format!("git\0{}", self.cwd.display()), p) } else { note((*why).to_owned(), theme::dim()).into_any_element() })
            }))
            .children((d.more > 0).then(|| note(format!("+{} more files", d.more), theme::dim())))
            .children(d.files.is_empty().then(|| note("No files to show.".into(), theme::dim())))
    }

    /// The question for a pending write, with the exact command it will run.
    fn git_confirm_card(&self, a: &GitAction, cx: &mut Context<Self>) -> Div {
        let (title, cmd) = match a {
            GitAction::Commit => {
                let mut f: Vec<String> = self.git.selected.iter().cloned().collect();
                f.sort();
                let m = self.git.message.as_ref().map(|m| m.read(cx).text().to_owned()).unwrap_or_default();
                let mut c = ccx_git::commit_command(&f, &m);
                if !self.settings.commit_trailer.is_empty() {
                    c.push_str(&format!("\n(adds the trailer: {})", self.settings.commit_trailer));
                }
                ("Commit", c)
            }
            GitAction::Push { branch, has_upstream } => ("Push", format!("git -C \"{}\" {}", self.cwd.display(), &ccx_git::push_command(branch, *has_upstream)["git ".len()..])),
            GitAction::Merge { main, branch } => ("Merge", format!("git -C \"{}\" merge --no-edit {branch}", main.display())),
            GitAction::MergeRemove { main, branch } => ("Merge and remove", format!("git -C \"{m}\" merge --no-edit {branch}\ngit -C \"{m}\" worktree remove \"{}\"\ngit -C \"{m}\" branch -d {branch}\n(conflicts are looked for first; nothing is removed unless all of it is merged)", self.cwd.display(), m = main.display())),
            GitAction::Remove { main, force, .. } => ("Remove worktree", format!("git -C \"{}\" worktree remove{} \"{}\"", main.display(), if *force { " --force" } else { "" }, self.cwd.display())),
        };
        let force_remove = matches!(a, GitAction::Remove { .. });
        let busy = self.git.running.contains_key(&self.cwd);
        // Git cannot be called back, so while it runs there is nothing to press.
        let buttons = if busy {
            vec![ui::button("git-confirm", a.busy(), ui::Kind::Primary).opacity(0.6).cursor_default()]
        } else {
            vec![
                ui::button("git-confirm", "Confirm", ui::Kind::Primary).on_click(cx.listener(|t, _, _, cx| t.git_confirm(cx))),
                ui::button("git-cancel", "Cancel", ui::Kind::Ghost).on_click(cx.listener(|t, _, _, cx| t.git_cancel(cx))),
            ]
        };
        pages::card()
            .border_color(theme::accent().opacity(0.6))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("Confirm: {title}")))
            .children((*a == GitAction::Commit).then(|| self.git.message.clone().map(|m| div().w_full().px_3().py_2().rounded(ui::radius(8.)).bg(theme::bg()).border_1().border_color(theme::border()).child(m))).flatten())
            .child(div().px_3().py_2().rounded(ui::radius(8.)).bg(theme::code_bg()).font_family(ui::MONO).text_xs().text_color(theme::dim()).child(cmd))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(buttons)
                    .child(div().flex_1())
                    .children((*a == GitAction::Commit && !busy).then(|| {
                        let label = if self.git.drafting { "Drafting…".to_owned() } else { format!("✦ Draft with {}", self.agent.name()) };
                        ui::button("git-draft", label, ui::Kind::Secondary).tooltip(ui::tip("One short run over the selected files' diff (a few thousand tokens at most). Shows the result here for you to edit; nothing is committed.")).on_click(cx.listener(|t, _, _, cx| t.git_draft(cx)))
                    }))
                    .children((force_remove && matches!(&self.git.result, Some(Err(_)))).then(|| {
                        ui::button("git-force", "Remove anyway", ui::Kind::Danger).on_click(cx.listener(|t, _, _, cx| {
                            if let Some(GitAction::Remove { main, base, .. }) = t.git.pending.clone() {
                                t.git.pending = Some(GitAction::Remove { main, base, force: true });
                                t.git_confirm(cx);
                            }
                        }))
                    })),
            )
    }
}

fn main_of(t: &ChatView) -> PathBuf {
    t.git.worktree.as_ref().map(|(m, _)| m.clone()).unwrap_or_default()
}
