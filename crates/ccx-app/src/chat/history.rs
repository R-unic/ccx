//! Saved sessions and environments: titles, rename, pins, search, and opening a saved session.

use super::chatgpt_history::{carried_over, codex_saved, codex_search, is_codex_thread, merge_codex_threads, OpenAt};
use super::*;

impl ChatView {
    /// The session's name: ours, else the CLI's (rename or generated title), and only then the first prompt.
    pub(super) fn title_for(&self, t: &Transcript, id: Option<String>) -> String {
        id.and_then(|id| self.state.names.get(&id).or_else(|| self.cli_names.get(&id)).cloned())
            .or_else(|| t.ai_title.clone())
            .unwrap_or_else(|| title_from(t))
    }

    /// In SDK mode the CLI never names a session by itself, so ask it once per transcript, on the first message of a
    /// session that has no name yet (a resumed session that already has one is left alone). The CLI saves the
    /// answer to the session file, and `Transcript::ai_title` shows it right away.
    pub(super) fn request_title(&mut self, prompt: &str) {
        if self.transcript.title_requested || self.transcript.ai_title.is_some() {
            return;
        }
        let named = self.current_session_id().is_some_and(|id| self.state.names.contains_key(&id) || self.cli_names.contains_key(&id));
        if named || prompt.trim().is_empty() {
            return;
        }
        let Some(s) = &self.session else { return };
        // A resumed session is described by its own first prompt, not by the latest message.
        let first = self.transcript.items.iter().find_map(|i| if let Item::User { text } = i { Some(text.clone()) } else { None });
        let description = first.unwrap_or_else(|| prompt.to_owned());
        match s.generate_title(&description) {
            Ok(()) => self.transcript.title_requested = true,
            Err(e) => ccx_log::warn!("title request failed: {e}"),
        }
    }

    /// Re-read the CLI's name of every live session from its history file.
    pub(super) fn refresh_cli_names(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return; // tests must never read the real history
        }
        let Some(dir) = ccx_history::LocalBackend::default_dir() else { return };
        let ids: Vec<String> = self.parked.iter().filter_map(|p| p.session_id()).chain(self.current_session_id()).collect();
        if ids.is_empty() {
            return;
        }
        // Reads the tail of each history file: off the UI thread, since those files grow into the hundreds of MB.
        cx.spawn(async move |this, cx| {
            let found: Vec<(String, String)> = cx
                .background_executor()
                .spawn(async move { ids.into_iter().filter_map(|id| Some((id.clone(), ccx_history::session_name(&dir, &id)?))).collect() })
                .await;
            let _ = this.update(cx, |this, cx| {
                let mut changed = false;
                for (id, name) in found {
                    if this.cli_names.get(&id) != Some(&name) {
                        this.cli_names.insert(id, name);
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Messages are, or were, sent in this session from here. A process that only waits for the first one does not count.
    fn used_here(&self) -> bool {
        self.turns > 0 || self.session.as_ref().is_some_and(|s| !s.is_waiting_for_first_use())
    }

    /// A saved session opened here but still running (or last written) somewhere else, e.g. plain Claude Code in a
    /// terminal: when its file has new messages and nothing of ours is at work in it, show them.
    pub(super) fn refresh_open_history(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || self.used_here() || self.transcript.items.len() != self.live_from {
            return;
        }
        let Some(id) = self.resume.clone() else { return };
        let Some(path) = self.saved.iter().find(|s| s.id == id).map(|s| s.path.clone()) else { return };
        let seen = self.history_seen.get(&id).copied();
        cx.spawn(async move |this, cx| {
            let p = path.clone();
            let found = cx.background_executor().spawn(async move {
                let len = std::fs::metadata(&p).ok()?.len();
                Some((len, seen.is_some_and(|old| ccx_session::early::went_on(&p, old))))
            });
            let Some((len, more)) = found.await else { return };
            let _ = this.update(cx, |this, cx| {
                // Still the same idle session, and nothing was sent meanwhile.
                if this.resume.as_deref() != Some(id.as_str()) || this.used_here() {
                    return;
                }
                this.history_seen.insert(id, len);
                if !more {
                    return;
                }
                // One started ahead of a message began without them.
                this.stop_session();
                this.transcript = Transcript::new(Some(this.waker.highlighter(this.uid)));
                this.user_images.clear();
                this.turn_end.extend(load_history_into(&mut this.transcript, &mut this.user_images, &path).map(|u| (0, u)));
                this.live_from = this.transcript.items.len();
                this.snap.clear();
                this.starts = vec![0];
                this.list.reset(0);
                cx.notify();
            });
        })
        .detach();
    }

    /// Id of the session shown now (a resumed one, or the one the CLI reported).
    pub(super) fn current_session_id(&self) -> Option<String> {
        self.resume.clone().or_else(|| self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty()))
    }

    pub(super) fn start_rename(&mut self, id: String, current: String, w: &mut Window, cx: &mut Context<Self>) {
        self.rename_composer.update(cx, |c, cx| c.set_text(&current, cx));
        self.renaming = Some(id);
        w.focus(&self.rename_composer.focus_handle(cx));
        cx.notify();
    }

    /// Our own name for a session (an empty name goes back to the CLI's title). History files are never edited.
    pub(super) fn finish_rename(&mut self, name: String, cx: &mut Context<Self>) {
        self.rename_live = false;
        if let Some(id) = self.renaming.take() {
            self.state.rename(&id, &name);
            self.save_state();
            self.sync_peer_names();
        }
        cx.notify();
    }

    pub(super) fn save_state(&self) {
        if cfg!(test) {
            return; // tests must never touch the real %APPDATA%
        }
        if let Some(p) = ccx_history::State::default_path() {
            if let Err(e) = self.state.save(&p) {
                ccx_log::error!("could not save state: {e:?}");
            }
        }
    }

    pub(super) fn toggle_pin(&mut self, env: &PathBuf, cx: &mut Context<Self>) {
        self.state.toggle_pin(&ccx_history::Environment::from_path(env));
        self.save_state();
        let cur = std::mem::take(&mut self.envs);
        self.envs = self.ordered_envs(cur);
        cx.notify();
    }

    /// Pinned folders first (in pin order), then the rest in their given order.
    pub(super) fn ordered_envs(&self, envs: Vec<PathBuf>) -> Vec<PathBuf> {
        let pinned = |p: &PathBuf| self.state.pinned.contains(p);
        let mut out: Vec<PathBuf> = self.state.pinned.iter().filter(|p| p.exists()).cloned().collect();
        for p in envs {
            if !out.contains(&p) {
                out.push(p);
            }
        }
        // Keep unpinned entries after pinned ones without disturbing their order.
        let (a, b): (Vec<_>, Vec<_>) = out.into_iter().partition(|p| pinned(p));
        // A separate copy sits under its repo, within its own pinned or unpinned half.
        crate::no_folder::nest_copies(a).into_iter().chain(crate::no_folder::nest_copies(b)).collect()
    }

    /// Debounced, cancellable full-text search over every saved session.
    pub(super) fn on_search_changed(&mut self, cx: &mut Context<Self>) {
        let q = self.search.read(cx).text().trim().to_owned();
        self.search_cancel.store(true, Ordering::Relaxed);
        self.search_gen += 1;
        let gen = self.search_gen;
        if q.is_empty() {
            self.search_hits.clear();
            self.searching = false;
            self.all_sessions = None;
            cx.notify();
            return;
        }
        self.searching = true;
        let cancel = Arc::new(AtomicBool::new(false));
        self.search_cancel = cancel.clone();
        let cached = self.all_sessions.clone();
        let codex = self.codex_programs();
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            if this.read_with(cx, |t, _| t.search_gen != gen).unwrap_or(true) {
                return;
            }
            let (hits, all) = cx
                .background_executor()
                .spawn(async move {
                    let all = cached.unwrap_or_else(|| Arc::new(ccx_history::LocalBackend::default_dir().map(|d| ccx_history::scan_dir(&d)).unwrap_or_default()));
                    let mut hits = ccx_history::search(&all, &q, &cancel);
                    for (login, program) in codex.iter().filter(|_| !cancel.load(Ordering::Relaxed)) {
                        hits.extend(codex_search(program, *login, &q));
                    }
                    (hits, all)
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                if t.search_gen == gen {
                    t.all_sessions = Some(all);
                    t.search_hits = hits;
                    t.searching = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Re-read this environment's saved sessions on a background thread.
    pub(super) fn refresh_saved(&mut self, cx: &mut Context<Self>) {
        self.load_saved(vec![self.project_folder()], cx);
    }

    /// The folder the sidebar shows: a worktree session belongs to its main checkout's folder, not its own.
    pub(super) fn project_folder(&self) -> PathBuf {
        ccx_history::project_of(&self.cwd)
    }

    /// Show the current folder's list from memory at once; call when the folder may have changed.
    pub(super) fn swap_saved(&mut self) {
        let folder = self.project_folder();
        if self.saved_for != folder {
            let next = self.saved_cache.remove(&folder);
            self.saved_loaded = next.is_some();
            let old = std::mem::replace(&mut self.saved, next.unwrap_or_default());
            let old_for = std::mem::replace(&mut self.saved_for, folder);
            if !old_for.as_os_str().is_empty() {
                self.saved_cache.insert(old_for, old);
            }
        }
    }

    /// Read the saved sessions of `folders` off-thread into the sidebar list (current folder) or the cache (others).
    fn load_saved(&mut self, folders: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.swap_saved();
        let archived = self.state.archived.clone();
        let codex = self.codex_programs();
        let copies: std::collections::BTreeSet<PathBuf> = self.state.codex_copy_of.values().cloned().collect();
        let limit = self.codex_limit;
        cx.spawn(async move |this, cx| {
            let (found, more, failed) = cx
                .background_executor()
                .spawn(async move {
                    let envs: Vec<_> = folders.iter().map(ccx_history::Environment::from_path).collect();
                    // 30 recent and up to 30 archived, so archiving never empties the recent list.
                    let lists = ccx_history::LocalBackend::default_dir().map(|d| ccx_history::recent_sessions(&d, &envs, 30, |id| archived.contains(id))).unwrap_or_default();
                    let mut found = folders.into_iter().zip(lists).collect::<Vec<_>>();
                    let mut more = Vec::new();
                    let mut failed = Vec::new();
                    for (login, program) in &codex {
                        let mut down = false;
                        for (folder, list) in &mut found {
                            // A Codex that just failed is not waited for again, once per folder.
                            let got = if down { None } else { codex_saved(program, *login, folder, &copies, limit) };
                            let Some((rows, has_more)) = got else {
                                down = true;
                                failed.push((folder.clone(), *login));
                                continue;
                            };
                            more.push((folder.clone(), has_more));
                            merge_codex_threads(list, rows, |id| archived.contains(id));
                        }
                    }
                    (found, more, failed)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let mut changed = false;
                for s in found.iter().flat_map(|(_, l)| l).filter(|s| is_codex_thread(&s.path)) {
                    changed |= this.state.set_agent_key(&s.id, "codex");
                }
                if changed {
                    this.save_state();
                }
                // More on any login shows the link; one that could not be asked leaves it as it was.
                this.codex_more = more.iter().any(|(f, m)| *f == this.saved_for && *m) || (this.codex_more && failed.iter().any(|(f, _)| *f == this.saved_for));
                for (folder, mut list) in found {
                    let old = if folder == this.saved_for { &this.saved[..] } else { this.saved_cache.get(&folder).map_or(&[][..], Vec::as_slice) };
                    let kept = carried_over(old, |login| failed.iter().any(|(f, n)| *f == folder && *n == login));
                    merge_codex_threads(&mut list, kept, |id| this.state.archived.contains(id));
                    if folder == this.saved_for {
                        this.saved = list;
                        this.saved_loaded = true;
                        cx.notify();
                    } else {
                        this.saved_cache.insert(folder, list);
                    }
                }
            });
        })
        .detach();
    }

    /// Open a saved session: start clean in its folder, show its text history, and `--resume` it on the next message.
    pub(super) fn open_saved(&mut self, info: ccx_history::SessionInfo, cx: &mut Context<Self>) {
        if is_codex_thread(&info.path) {
            if self.current_session_id().as_deref() == Some(info.id.as_str()) && self.turns > 0 {
                return;
            }
            if let Some(uid) = self.parked.iter().find(|p| p.session_id().as_deref() == Some(info.id.as_str())).map(|p| p.uid) {
                return self.switch_to(uid, cx);
            }
            return self.open_codex_thread(info, OpenAt::default(), cx);
        }
        if self.current_session_id().as_deref() == Some(info.id.as_str()) && self.turns > 0 {
            return;
        }
        if let Some(uid) = self.parked.iter().find(|p| p.session_id().as_deref() == Some(info.id.as_str())).map(|p| p.uid) {
            return self.switch_to(uid, cx);
        }
        self.new_session(info.env.id.clone(), cx);
        if self.agent != ccx_session::Agent::Claude {
            // A session keeps the agent it ran on, whatever agent new sessions use now.
            self.session = None;
            self.agent = ccx_session::Agent::Claude;
        }
        self.turn_end.extend(load_history_into(&mut self.transcript, &mut self.user_images, &info.path).map(|u| (0, u)));
        self.live_from = self.transcript.items.len();
        self.history_seen.insert(info.id.clone(), std::fs::metadata(&info.path).map(|m| m.len()).unwrap_or(0));
        self.resume = Some(info.id);
        self.worktree = false;
        self.outbox = Default::default();
        self.load_draft(cx);
        cx.notify();
    }

    pub(super) fn pick_environment(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Open folder".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, cx| this.new_session(p, cx));
                }
            }
        })
        .detach();
    }

    pub(super) fn toggle_env_menu(&mut self, cx: &mut Context<Self>) {
        self.env_menu = !self.env_menu;
        if self.env_menu {
            // Scanning every saved session is slow; show the current folder at once and fill the rest in off-thread.
            // A list from an earlier opening stays on screen while the refresh runs.
            let cwd = self.project_folder();
            if self.envs.len() < 2 || !self.envs.contains(&cwd) {
                self.envs = vec![cwd.clone()];
            }
            self.envs_loading = true;
            let pinned = self.state.pinned.clone();
            cx.spawn(async move |this, cx| {
                let envs = cx
                    .background_executor()
                    .spawn(async move {
                        let mut envs: Vec<PathBuf> = pinned.into_iter().filter(|p| p.exists()).collect();
                        
                        if !envs.contains(&cwd) {
                            envs.insert(0, cwd);
                        }
                        if let Some(dir) = ccx_history::LocalBackend::default_dir() {
                            for p in ccx_history::recent_dirs(&dir, 12) {
                                if !envs.contains(&p) {
                                    envs.push(p);
                                }
                            }
                        }
                        crate::no_folder::nest_copies(envs)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.env_menu {
                        this.envs = envs;
                        // Read the lists of the folders on offer now, so picking one shows its list at once.
                        let offered = this.envs.iter().filter(|p| **p != this.saved_for && !this.saved_cache.contains_key(*p)).cloned().collect::<Vec<_>>();
                        if !offered.is_empty() && !cfg!(test) {
                            this.load_saved(offered, cx);
                        }
                    }
                    this.envs_loading = false;
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }
}
