//! Git awareness (X2): branch chip in the header, a Git card in the context panel with the dirty files, a commit flow
//! with an explicit confirmation, and the worktree lifecycle (merge, remove) for sessions that run in one.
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
    Remove { main: PathBuf, base: String, force: bool },
}

pub(super) struct GitUi {
    pub status: Option<ccx_git::Status>,
    pub cwd: PathBuf,
    pub loading: bool,
    /// Paths (as git reports them) ticked for a commit. Empty = none.
    pub selected: HashSet<String>,
    pub pending: Option<GitAction>,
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
}

impl GitUi {
    pub fn new() -> Self {
        GitUi { stale: false, open: false, drafting: false, status: None, cwd: PathBuf::new(), loading: false, selected: HashSet::new(), pending: None, message: None, result: None, stamp: None, worktree: None, root: None }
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
            self.git.cwd = self.cwd.clone();
            return;
        }
        self.git.stale = false;
        self.git.loading = true;
        let cwd = self.cwd.clone();
        cx.spawn(async move |this, cx| {
            let c = cwd.clone();
            let (status, wt, root) = cx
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
                    (st, wt, root)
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
                    }
                    t.git.status = status;
                    t.git.worktree = wt;
                    t.git.root = root;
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

    /// True when `rel` (relative to the repo root) is one of the files this session edited.
    fn is_edited(&self, rel: &str, root: Option<&std::path::Path>, edited: &[PathBuf]) -> bool {
        let abs = root.map(|r| r.join(rel)).unwrap_or_else(|| self.cwd.join(rel));
        let norm = |p: &std::path::Path| p.to_string_lossy().replace('\\', "/").to_lowercase();
        let a = norm(&abs);
        edited.iter().any(|e| norm(e) == a)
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
    fn git_draft(&mut self, cx: &mut Context<Self>) {
        if self.git.drafting || self.git.selected.is_empty() {
            return;
        }
        self.git.drafting = true;
        self.git.result = None;
        let mut files: Vec<String> = self.git.selected.iter().cloned().collect();
        files.sort();
        let (cwd, claude) = (self.cwd.clone(), self.opts.claude.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async move {
                    let diff = ccx_git::diff_for_draft(&cwd, &files, 12_000);
                    ccx_git::draft::run(&claude, &std::env::temp_dir().join("ccx-draft"), "haiku", &diff, Duration::from_secs(90))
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
        let cwd = self.cwd.clone();
        let mut files: Vec<String> = self.git.selected.iter().cloned().collect();
        files.sort();
        let message = self.git.message.as_ref().map(|m| m.read(cx).text().to_owned()).unwrap_or_default();
        let worktree = self.git.worktree.clone();
        let trailer = Some(self.settings.commit_trailer.clone()).filter(|t| !t.is_empty());
        let run_action = action.clone();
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
                    }
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                match &r {
                    Ok(_) => {
                        t.git.pending = None;
                        t.git.selected.clear();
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

    /// The Git card for the context panel.
    pub(super) fn git_section(&self, head: &dyn Fn(&str) -> Div, cx: &mut Context<Self>) -> Option<Div> {
        let s = self.git.status.as_ref()?;
        let root = ccx_git::run(&self.cwd, &["rev-parse", "--show-toplevel"]).ok().map(|o| PathBuf::from(o.stdout.trim()));
        let edited: Vec<PathBuf> = self.changed_files().into_iter().map(|(p, _, _)| p).collect();
        let mut card = head("Git").child(div().flex().items_center().justify_between().child(div().font_weight(FontWeight::SEMIBOLD).child(s.label())).children(s.upstream.clone().map(|u| div().text_color(theme::dim()).child(u))));
        if s.entries.is_empty() {
            card = card.child(div().text_color(theme::dim()).child("Working tree clean."));
        } else {
            let list = s.entries.iter().take(40).enumerate().map(|(i, e)| {
                let on = self.git.selected.contains(&e.path);
                let path = e.path.clone();
                let mine = self.is_edited(&e.path, root.as_deref(), &edited);
                let code = if e.is_untracked() { "?".to_owned() } else { format!("{}{}", e.staged.letter(), e.unstaged.letter()) };
                div()
                    .id(("git-row", i))
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .on_click(cx.listener(move |t, _, _, cx| t.git_toggle(&path, cx)))
                    .child(
                        div()
                            .flex_none()
                            .size(px(14.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(3.))
                            .border_1()
                            .text_size(px(10.))
                            .when(on, |d| d.bg(theme::accent()).border_color(theme::accent()).text_color(theme::bg()).child(ui::glyph("✓", 10., theme::bg())))
                            .when(!on, |d| d.border_color(theme::dim().opacity(0.6))),
                    )
                    .child(div().flex_none().w(px(22.)).font_family(ui::MONO).text_color(theme::dim()).child(code))
                    .child(div().flex_1().min_w_0().truncate().child(e.path.clone()))
                    .children(mine.then(|| ui::glyph("●", 8., theme::accent())))
            });
            card = card
                .child(div().flex().flex_col().gap_1().children(list))
                .children((s.entries.len() > 40).then(|| div().text_color(theme::dim()).child(format!("+{} more", s.entries.len() - 40))))
                .child(
                    div()
                        .flex()
                        .gap_1p5()
                        .child(ui::button("git-sel-edited", "Select Claude's edits", ui::Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.git_select_edited(cx))))
                        .child(ui::button("git-commit", format!("Commit {}…", self.git.selected.len()), ui::Kind::Secondary).text_xs().on_click(cx.listener(|t, _, _, cx| t.git_ask_commit(cx)))),
                );
        }
        if s.branch.is_some() && !s.detached() && (s.ahead > 0 || s.upstream.is_none()) {
            let label = if s.upstream.is_none() { "Publish branch…".to_owned() } else { format!("Push {} commit{}…", s.ahead, if s.ahead == 1 { "" } else { "s" }) };
            card = card.child(div().flex().gap_1p5().child(ui::button("git-push", label, ui::Kind::Secondary).text_xs().on_click(cx.listener(|t, _, _, cx| t.git_ask_push(cx)))));
        }
        if let Some((main, base)) = &self.git.worktree {
            let branch = s.branch.clone().unwrap_or_default();
            card = card.child(div().text_color(theme::dim()).child(format!("This is a worktree of {}.", main.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())));
            let (m2, b2, br) = (main.clone(), base.clone(), branch.clone());
            card = card.child(
                div()
                    .flex()
                    .gap_1p5()
                    .child(ui::button("git-merge", format!("Merge into {base}…"), ui::Kind::Secondary).text_xs().on_click(cx.listener(move |t, _, _, cx| {
                        t.git.pending = Some(GitAction::Merge { main: m2.clone(), branch: br.clone() });
                        t.git.result = None;
                        cx.notify();
                    })))
                    .child(ui::button("git-remove", "Remove worktree…", ui::Kind::Ghost).text_xs().on_click(cx.listener(move |t, _, _, cx| {
                        t.git.pending = Some(GitAction::Remove { main: main_of(t), base: b2.clone(), force: false });
                        t.git.result = None;
                        cx.notify();
                    }))),
            );
        }
        if let Some(a) = &self.git.pending {
            let (title, cmd) = match a {
                GitAction::Commit => {
                    let mut f: Vec<String> = self.git.selected.iter().cloned().collect();
                    f.sort();
                    let m = self.git.message.as_ref().map(|m| m.read(cx).text().to_owned()).unwrap_or_default();
                    let mut c = ccx_git::commit_command(&f, &m);
                    if !self.settings.commit_trailer.is_empty() {
                        c.push_str(&format!("
(adds the trailer: {})", self.settings.commit_trailer));
                    }
                    ("Commit", c)
                }
                GitAction::Push { branch, has_upstream } => ("Push", format!("git -C \"{}\" {}", self.cwd.display(), &ccx_git::push_command(branch, *has_upstream)["git ".len()..])),
                GitAction::Merge { main, branch } => ("Merge", format!("git -C \"{}\" merge --no-edit {branch}", main.display())),
                GitAction::Remove { main, force, .. } => ("Remove worktree", format!("git -C \"{}\" worktree remove{} \"{}\"", main.display(), if *force { " --force" } else { "" }, self.cwd.display())),
            };
            let force_remove = matches!(a, GitAction::Remove { .. });
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .p_2()
                    .rounded(ui::radius(8.))
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::border())
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("Confirm: {title}")))
                    .children((*a == GitAction::Commit).then(|| self.git.message.clone().map(|m| div().w_full().px_2().py_1().rounded(ui::radius(6.)).bg(theme::panel()).border_1().border_color(theme::border()).child(m))).flatten())
                    .child(div().font_family(ui::MONO).text_color(theme::dim()).child(cmd))
                    .child(
                        div()
                            .flex()
                            .gap_1p5()
                            .child(ui::button("git-confirm", "Confirm", ui::Kind::Primary).text_xs().on_click(cx.listener(|t, _, _, cx| t.git_confirm(cx))))
                            .child(ui::button("git-cancel", "Cancel", ui::Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.git_cancel(cx))))
                            .children((*a == GitAction::Commit).then(|| {
                                let label = if self.git.drafting { "Drafting…" } else { "Draft with Claude" };
                                ui::button("git-draft", label, ui::Kind::Ghost).text_xs().tooltip(ui::tip("One small-model run over the selected files' diff (a few thousand tokens at most). Shows the result here for you to edit; nothing is committed.")).on_click(cx.listener(|t, _, _, cx| t.git_draft(cx)))
                            }))
                            .children((force_remove && matches!(&self.git.result, Some(Err(_)))).then(|| {
                                ui::button("git-force", "Remove anyway", ui::Kind::Danger).text_xs().on_click(cx.listener(|t, _, _, cx| {
                                    if let Some(GitAction::Remove { main, base, .. }) = t.git.pending.clone() {
                                        t.git.pending = Some(GitAction::Remove { main, base, force: true });
                                        t.git_confirm(cx);
                                    }
                                }))
                            })),
                    ),
            );
        }
        match &self.git.result {
            Some(Ok(m)) => card = card.child(div().text_color(theme::ok()).child(m.clone())),
            Some(Err(e)) => card = card.child(div().text_color(theme::danger()).child(e.clone())),
            None => {}
        }
        Some(card)
    }
}

fn main_of(t: &ChatView) -> PathBuf {
    t.git.worktree.as_ref().map(|(m, _)| m.clone()).unwrap_or_default()
}
