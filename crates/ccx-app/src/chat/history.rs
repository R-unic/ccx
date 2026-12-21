//! Saved sessions and environments: titles, rename, pins, search, and opening a saved session.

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

    /// A saved session opened here but still running (or last written) somewhere else, e.g. plain Claude Code in a
    /// terminal: when its file has grown and nothing of ours is live in it, show the new messages.
    pub(super) fn refresh_open_history(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || self.session.is_some() || self.turns > 0 || self.transcript.items.len() != self.live_from {
            return;
        }
        let Some(id) = self.resume.clone() else { return };
        let Some(path) = self.saved.iter().find(|s| s.id == id).map(|s| s.path.clone()) else { return };
        let seen = self.history_seen.get(&id).copied();
        cx.spawn(async move |this, cx| {
            let p = path.clone();
            let len = cx.background_executor().spawn(async move { std::fs::metadata(&p).map(|m| m.len()).ok() }).await;
            let Some(len) = len else { return };
            let _ = this.update(cx, |this, cx| {
                // Still the same idle session, and nothing was started meanwhile.
                if this.resume.as_deref() != Some(id.as_str()) || this.session.is_some() || this.turns > 0 {
                    return;
                }
                let Some(old) = seen else {
                    this.history_seen.insert(id, len);
                    return;
                };
                if len == old {
                    return;
                }
                this.history_seen.insert(id, len);
                this.transcript = Transcript::new(Some(this.waker.highlighter(this.uid)));
                this.turn_end.extend(load_history_into(&mut this.transcript, &path).map(|u| (0, u)));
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
        a.into_iter().chain(b).collect()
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
        let codex = self.codex_program();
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
                    if let Some(program) = codex.filter(|_| !cancel.load(Ordering::Relaxed)) {
                        hits.extend(codex_search(&program, &q));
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
        let codex = self.codex_program();
        let limit = self.codex_limit;
        cx.spawn(async move |this, cx| {
            let (found, more) = cx
                .background_executor()
                .spawn(async move {
                    let envs: Vec<_> = folders.iter().map(ccx_history::Environment::from_path).collect();
                    // 30 recent and up to 30 archived, so archiving never empties the recent list.
                    let lists = ccx_history::LocalBackend::default_dir().map(|d| ccx_history::recent_sessions(&d, &envs, 30, |id| archived.contains(id))).unwrap_or_default();
                    let mut found = folders.into_iter().zip(lists).collect::<Vec<_>>();
                    let mut more = Vec::new();
                    if let Some(program) = codex {
                        for (folder, list) in &mut found {
                            let (rows, has_more) = codex_saved(&program, folder, limit);
                            more.push((folder.clone(), has_more));
                            merge_codex_threads(list, rows, |id| archived.contains(id));
                        }
                    }
                    (found, more)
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
                if let Some((_, m)) = more.iter().find(|(f, _)| *f == this.saved_for) {
                    this.codex_more = *m;
                }
                for (folder, list) in found {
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

    /// `codex` when Codex saved threads should be listed: it is the chosen agent or a session ran on it. Never in tests
    /// (they would start a real `codex`); the mock stands in under `--mock`.
    pub(super) fn codex_program(&self) -> Option<PathBuf> {
        let used = self.settings.agent == ccx_session::Agent::Codex || self.state.agents.values().any(|k| k == "codex");
        if cfg!(test) || !used {
            return None;
        }
        let mock = self.opts.claude.file_stem().is_some_and(|s| s == "mock-claude");
        if mock { Some(self.opts.claude.clone()) } else { ccx_proc::resolve_program(ccx_session::Agent::Codex.cli()) }
    }

    /// Open a saved Codex thread: its items come from `thread/read` on a worker thread; the next message resumes it.
    fn open_codex_thread(&mut self, info: ccx_history::SessionInfo, cx: &mut Context<Self>) {
        self.new_session(info.env.id.clone(), cx);
        if self.agent != ccx_session::Agent::Codex {
            self.session = None;
            self.agent = ccx_session::Agent::Codex;
        }
        let uid = self.uid;
        let id = info.id.clone();
        self.live_from = self.transcript.items.len();
        self.resume = Some(info.id);
        self.worktree = false;
        self.outbox = Default::default();
        self.load_draft(cx);
        let Some(program) = self.codex_program() else { return cx.notify() };
        cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { ccx_session::codex_history::read_thread(&program, &id).map_err(|e| e.to_string()) }).await;
            let _ = this.update(cx, |this, cx| {
                // Only while that same session is still on screen and untouched.
                if this.uid != uid || this.turns > 0 || this.transcript.items.len() != this.live_from {
                    return;
                }
                match read {
                    Ok(entries) => {
                        for e in entries {
                            push_thread_entry(&mut this.transcript, e);
                        }
                        this.live_from = this.transcript.items.len();
                    }
                    Err(e) => this.toast(Notice::Error(format!("Could not read that ChatGPT conversation: {e}"))),
                }
                cx.notify();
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
            return self.open_codex_thread(info, cx);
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
        self.turn_end.extend(load_history_into(&mut self.transcript, &info.path).map(|u| (0, u)));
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
                        
                        envs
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

/// Saved ChatGPT threads listed per folder at first, and added by each "More ChatGPT" click.
pub(super) const CODEX_PAGE: u32 = 30;

/// A saved Codex thread has no file: its `SessionInfo::path` is this prefix and the thread id.
const CODEX_PATH_PREFIX: &str = "codex-thread:";

fn is_codex_thread(path: &std::path::Path) -> bool {
    path.to_str().is_some_and(|p| p.starts_with(CODEX_PATH_PREFIX))
}

/// The saved Codex threads started in `folder`, as sidebar rows. Empty when `codex` cannot be asked.
fn codex_saved(program: &std::path::Path, folder: &std::path::Path, limit: u32) -> (Vec<ccx_history::SessionInfo>, bool) {
    let (threads, next) = ccx_session::codex_history::list_threads_page(program, Some(folder), limit, None, None).unwrap_or_else(|e| {
        ccx_log::warn!("codex thread list failed: {e}");
        (Vec::new(), None)
    });
    let env = ccx_history::Environment::from_path(folder);
    (threads.into_iter().map(|t| thread_info(t, env.clone())).collect(), next.is_some())
}

/// A saved thread as a session row.
fn thread_info(t: ccx_proto::codex::ThreadSummary, env: ccx_history::Environment) -> ccx_history::SessionInfo {
    ccx_history::SessionInfo {
        path: PathBuf::from(format!("{CODEX_PATH_PREFIX}{}", t.id)),
        env,
        title: t.title(),
        renamed: t.name.as_deref().is_some_and(|n| !n.trim().is_empty()),
        last_prompt: Some(t.preview.clone()).filter(|p| !p.is_empty()),
        modified: std::time::UNIX_EPOCH + Duration::from_secs(t.updated_at.max(0) as u64),
        bytes: 0,
        id: t.id,
    }
}

/// Saved ChatGPT threads (any folder) whose title contains `query`, as search hits: the server filters, so there is no
/// local index. Empty when `codex` cannot be asked.
fn codex_search(program: &std::path::Path, query: &str) -> Vec<ccx_history::SearchHit> {
    let (threads, _) = ccx_session::codex_history::list_threads_page(program, None, 50, None, Some(query)).unwrap_or_else(|e| {
        ccx_log::warn!("codex thread search failed: {e}");
        (Vec::new(), None)
    });
    threads
        .into_iter()
        .map(|t| {
            let snippet = t.preview.clone();
            let env = ccx_history::Environment::from_path(std::path::Path::new(&t.cwd));
            ccx_history::SearchHit { session: thread_info(t, env), snippet }
        })
        .collect()
}

/// The `Hit::kind` of a saved ChatGPT thread in the global search overlay.
pub(super) const CODEX_HIT_KIND: &str = "codex_thread";

/// Overlay hits for saved ChatGPT threads whose title matches `query`: only for plain words (a filter such as
/// `tool:` or `file:` means the index, which has no ChatGPT rows). Empty when `codex` cannot be asked.
pub(super) fn codex_overlay_hits(program: &std::path::Path, query: &str) -> Vec<ccx_index::Hit> {
    let parsed = ccx_index::parse_query(query);
    let words = parsed.terms.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join(" ");
    let plain = ccx_index::Query { terms: parsed.terms.clone(), ..Default::default() };
    if words.trim().is_empty() || parsed != plain {
        return Vec::new();
    }
    codex_search(program, &words).into_iter().map(|h| codex_hit(&h.session, h.snippet)).collect()
}

/// A saved thread as an overlay hit: the title stands in for the project name.
fn codex_hit(s: &ccx_history::SessionInfo, snippet: String) -> ccx_index::Hit {
    ccx_index::Hit {
        session: s.id.clone(),
        env: s.env.id.display().to_string(),
        env_name: s.title.clone(),
        ts: s.modified.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64),
        role: "user".into(),
        kind: CODEX_HIT_KIND.into(),
        tool: String::new(),
        uuid: String::new(),
        snippet,
    }
}

/// The saved-session row a ChatGPT overlay hit opens.
pub(super) fn codex_hit_info(hit: &ccx_index::Hit) -> ccx_history::SessionInfo {
    ccx_history::SessionInfo {
        path: PathBuf::from(format!("{CODEX_PATH_PREFIX}{}", hit.session)),
        env: ccx_history::Environment::from_path(&hit.env),
        title: hit.env_name.clone(),
        renamed: false,
        last_prompt: None,
        modified: std::time::UNIX_EPOCH + Duration::from_secs(hit.ts.max(0) as u64),
        bytes: 0,
        id: hit.session.clone(),
    }
}

/// Add `threads` to a folder's list, newest first with archived rows last (the order `recent_sessions` returns).
fn merge_codex_threads(list: &mut Vec<ccx_history::SessionInfo>, threads: Vec<ccx_history::SessionInfo>, archived: impl Fn(&str) -> bool) {
    if threads.is_empty() {
        return;
    }
    list.extend(threads);
    list.sort_by(|a, b| archived(&a.id).cmp(&archived(&b.id)).then(b.modified.cmp(&a.modified)));
}

fn push_thread_entry(t: &mut Transcript, e: ccx_proto::codex::ThreadEntry) {
    use ccx_proto::codex::ThreadEntry as E;
    match e {
        E::User(text) => t.push_user(&text),
        E::Assistant(text) => t.push_history_text(&text),
        E::Thinking(text) => t.push_history_thinking(text),
        E::Tool { id, name, input, result, is_error } => t.push_history_tool(&id, &name, input, result, is_error),
    }
}

#[cfg(test)]
mod codex_tests {
    use super::*;
    use core::prelude::v1::test;

    fn row(id: &str, at: u64) -> ccx_history::SessionInfo {
        ccx_history::SessionInfo {
            id: id.into(),
            path: PathBuf::from(format!("{CODEX_PATH_PREFIX}{id}")),
            env: ccx_history::Environment::from_path("C:\\p"),
            title: id.into(),
            renamed: false,
            last_prompt: None,
            modified: std::time::UNIX_EPOCH + Duration::from_secs(at),
            bytes: 0,
        }
    }

    #[test]
    fn codex_rows_merge_newest_first_with_archived_last() {
        let mut list = vec![row("c1", 50), row("c2", 10)];
        merge_codex_threads(&mut list, vec![row("x1", 30), row("x2", 99)], |id| id == "c1");
        assert_eq!(list.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["x2", "x1", "c2", "c1"]);
        assert!(is_codex_thread(&list[0].path));
        assert!(!is_codex_thread(std::path::Path::new("C:\\Users\\x\\.claude\\projects\\p\\a.jsonl")));
        use ccx_proto::codex::ThreadEntry as E;
        let mut t = Transcript::new(None);
        for e in [E::User("q".into()), E::Assistant("a".into())] {
            push_thread_entry(&mut t, e);
        }
        assert_eq!(t.items.len(), 2);
    }

    #[test]
    fn a_thread_summary_becomes_a_session_row_that_opens_as_a_codex_thread() {
        let r = serde_json::json!({"data": [{"id": "t9", "name": "Fix build", "preview": "why does it fail", "cwd": "C:\\p", "createdAt": 5, "updatedAt": 7}]});
        let t = ccx_proto::codex::parse_thread_list(&r).0.remove(0);
        let info = thread_info(t, ccx_history::Environment::from_path("C:\\p"));
        assert!(is_codex_thread(&info.path));
        assert_eq!((info.id.as_str(), info.title.as_str(), info.renamed), ("t9", "Fix build", true));
        assert_eq!(info.last_prompt.as_deref(), Some("why does it fail"));
    }

    #[test]
    fn a_thread_overlay_hit_reopens_as_the_same_thread() {
        let hit = codex_hit(&row("t9", 7), "why does it fail".into());
        assert_eq!((hit.kind.as_str(), hit.session.as_str(), hit.ts), (CODEX_HIT_KIND, "t9", 7));
        let info = codex_hit_info(&hit);
        assert!(is_codex_thread(&info.path));
        assert_eq!((info.id.as_str(), info.title.as_str()), ("t9", "t9"));
        assert_eq!(info.env.id, row("t9", 7).env.id);
    }

    #[test]
    fn filters_and_empty_queries_skip_the_chatgpt_thread_search() {
        let nowhere = std::path::Path::new("D:/no-such-codex");
        for q in ["", "   ", "tool:Bash", "build file:chat.rs", "env:ccx role:user"] {
            assert!(codex_overlay_hits(nowhere, q).is_empty(), "{q}");
        }
    }
}
