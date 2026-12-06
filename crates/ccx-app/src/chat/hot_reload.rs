//! Rebuild and relaunch (`--hot`): ccx rebuilding itself after Claude edits its source.

use super::*;

/// Inputs of [`probe`].
pub(super) struct WatchIn {
    cwd: PathBuf,
    settings_stamp: Option<std::time::SystemTime>,
}

/// Everything the 0.7 s file watch learns from disk. Built off the UI thread.
pub(super) struct Probe {
    cwd: PathBuf,
    theme: Option<std::time::SystemTime>,
    settings: Option<std::time::SystemTime>,
    /// The new `settings.json`, read only when its time changed.
    settings_bytes: Option<Vec<u8>>,
    git: Option<(Option<std::time::SystemTime>, Option<std::time::SystemTime>)>,
    /// Claude left a rebuild request (the file is consumed here).
    reload_request: bool,
}

pub(super) fn probe(i: WatchIn) -> Probe {
    let mtime = |p: Option<PathBuf>| p.and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok());
    let settings_path = crate::settings::Settings::path();
    let settings = mtime(settings_path.clone());
    let settings_bytes = if settings != i.settings_stamp { settings_path.and_then(|p| std::fs::read(p).ok()) } else { None };
    // The file is always consumed, but only one written after this process started counts as a request.
    let reload_request = hot::reload_request_path().filter(|p| p.is_file()).is_some_and(|p| {
        let fresh = std::fs::metadata(&p).and_then(|m| m.modified()).map_or(true, hot::request_is_fresh);
        let _ = std::fs::remove_file(p);
        fresh
    });
    Probe { theme: mtime(crate::theme_file::path()), settings, settings_bytes, git: super::git_view::git_stamp(&i.cwd), reload_request, cwd: i.cwd }
}

impl ChatView {
    /// A turn just ended: with `--hot`, rebuild if Claude changed ccx's source during it.
    pub(super) fn hot_check(&mut self, cx: &mut Context<Self>) {
        if !self.opts.hot || self.hot.building {
            return;
        }
        if hot::workspace_root().is_some_and(|r| hot::source_stamp(&r) > self.hot.stamp) {
            self.rebuild(cx);
        }
    }

    /// What the file probe needs from the view (the probe itself runs on a worker thread).
    pub(super) fn watch_input(&self) -> WatchIn {
        WatchIn { cwd: self.cwd.clone(), settings_stamp: self.settings_stamp }
    }

    /// Every ~0.7 s, with the result of [`probe`]: apply a changed `theme.json` and `settings.json`, refresh git state, and
    /// pick up a rebuild request from Claude.
    pub(super) fn watch_apply(&mut self, p: Probe, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        if p.theme != self.theme_stamp {
            self.theme_stamp = p.theme;
            let changed = crate::theme_store::note_change();
            match crate::theme_file::reload() {
                Ok(notes) => {
                    if changed {
                        self.transcript.push_notice(Notice::Info(format!("Theme changed. Undo it in Settings > Appearance. {}", notes.join(" "))));
                    } else if !notes.is_empty() {
                        self.transcript.push_notice(Notice::Info(format!("Theme applied. {}", notes.join(" "))));
                    }
                }
                Err(e) => self.transcript.push_notice(Notice::Error(format!("{e}. Keeping the current theme."))),
            }
            cx.notify();
        }
        if p.cwd == self.cwd {
            self.git_tick(p.git, cx);
        }
        if p.settings != self.settings_stamp {
            self.settings_stamp = p.settings;
            if let Some(bytes) = p.settings_bytes {
                self.apply_settings_bytes(&bytes, cx);
            }
        }
        if p.reload_request {
            if hot::workspace_root().is_some() {
                self.hot.requested = true;
                self.hot.from_claude = true;
                if self.any_busy() {
                    self.notice_all(Notice::Info("Claude asked for a rebuild. It starts when every running turn has finished.".into()));
                    cx.notify();
                }
            } else {
                self.notice_all(Notice::Error("Claude asked for a rebuild, but ccx's source folder was not found (looked next to the exe in `src`, then at the checkout this build came from), so nothing was rebuilt.".into()));
                cx.notify();
            }
        }
        if self.hot.requested && !self.hot.building && !self.any_busy() {
            self.hot.requested = false;
            self.rebuild(cx);
        }
    }

    /// `settings.json` changed on disk. Our own saves come back here too and are recognised (the parsed file equals
    /// the settings in memory, so nothing happens). A file that does not parse is refused and the current settings stay.
    pub(super) fn apply_settings_bytes(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        if let Err(e) = serde_json::from_slice::<serde_json::Value>(bytes) {
            self.transcript.push_notice(Notice::Error(format!("settings.json does not parse ({e}). Keeping the current settings.")));
            return cx.notify();
        }
        let mut new = crate::settings::Settings::from_bytes(bytes);
        if new == self.settings {
            return;
        }
        let zoom = std::mem::replace(&mut new.zoom, self.settings.zoom);
        self.settings = new;
        theme::set_mode(self.settings.theme);
        ui::set_fps(self.settings.fps);
        self.set_zoom(zoom, cx);
        self.transcript.push_notice(Notice::Info("settings.json changed on disk and was applied.".into()));
        cx.notify();
    }

    /// Build in the background; on success start the new exe resuming this session and quit, on failure keep running.
    pub(super) fn rebuild(&mut self, cx: &mut Context<Self>) {
        if self.hot.building {
            return;
        }
        if self.any_busy() {
            self.transcript.push_notice(Notice::Info("Cannot rebuild yet: a turn is still running in this session or another one, and quitting would kill it. Rebuild when they finish.".into()));
            return cx.notify();
        }
        let Some(root) = hot::workspace_root() else {
            self.transcript.push_notice(Notice::Error("ccx's source folder was not found (looked next to the exe in `src`, then at the checkout this build came from), so it cannot rebuild itself.".into()));
            return cx.notify();
        };
        self.hot.building = true;
        self.hot.stamp = hot::source_stamp(&root);
        self.notice_all(Notice::Info("Rebuilding ccx… (this window keeps working until the build succeeds)".into()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let t0 = std::time::Instant::now();
            let r = cx.background_executor().spawn(async move { hot::build(&root) }).await;
            let _ = this.update(cx, |this, cx| this.rebuilt(r, t0.elapsed(), cx));
        })
        .detach();
    }

    /// Show a notice in every session of this window, not just the one on screen: the user may be looking at another
    /// tab when a build starts, finishes or fails.
    pub(super) fn notice_all(&mut self, n: Notice) {
        for p in &mut self.parked {
            p.transcript.push_notice(n.clone());
        }
        self.transcript.push_notice(n);
    }

    pub(super) fn rebuilt(&mut self, r: Result<(), String>, took: Duration, cx: &mut Context<Self>) {
        self.hot.building = false;
        let secs = took.as_secs();
        match r {
            Ok(()) => {
                let parked = self.parked.iter().filter_map(|p| p.session_id().map(|id| (id, p.cwd.clone()))).collect();
                let h = hot::Handoff { cwd: self.cwd.clone(), session: self.current_session_id(), bounds: self.hot.bounds, parked };
                match hot::relaunch(&h) {
                    Ok(()) => cx.quit(),
                    Err(e) => self.notice_all(Notice::Error(format!("Built in {secs}s, but the new build did not start: {e}. This window is still the old build; the new exe is in place, so starting ccx again will use it."))),
                }
            }
            Err(errors) => {
                let head = hot::error_headline(&errors).map_or(String::new(), |h| format!(" ({h})"));
                self.notice_all(Notice::Error(format!("Rebuild failed after {secs}s{head}. Still running the old build.\n{errors}")));
                if (self.opts.hot || self.hot.from_claude) && !self.busy() {
                    if self.hot.fixes < hot::MAX_AUTO_FIXES {
                        self.hot.fixes += 1;
                        self.hot.requested = self.hot.from_claude;
                        self.transcript.push_notice(Notice::Info(format!("Asking Claude to fix the build errors (attempt {} of {}).", self.hot.fixes, hot::MAX_AUTO_FIXES)));
                        self.submit(hot::fix_prompt(&errors), cx);
                    } else {
                        self.notice_all(Notice::Info(format!("Stopped after {} failed builds in a row. Fix the errors above, then press Ctrl+Shift+R to retry.", hot::MAX_AUTO_FIXES)));
                        self.hot.fixes = 0;
                    }
                }
            }
        }
        cx.notify();
    }

    /// A turn is running in this session or in a parked one: quitting now would kill it.
    pub(super) fn any_busy(&self) -> bool {
        self.busy() || self.parked.iter().any(|p| p.session.as_ref().is_some_and(|s| s.is_busy()))
    }

    /// After a relaunch: bring back a session that was parked, idle, with its text; the next message `--resume`s it.
    pub(super) fn restore_parked(&mut self, id: String, cwd: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn({
                    let (id, cwd) = (id.clone(), cwd.clone());
                    async move {
                        use ccx_history::Backend;
                        let dir = ccx_history::LocalBackend::default_dir()?;
                        ccx_history::LocalBackend::new(dir).sessions(Some(&ccx_history::Environment::from_path(&cwd))).into_iter().find(|s| s.id == id)
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(info) = found else { return };
                if this.current_session_id().as_deref() == Some(id.as_str()) || this.parked.iter().any(|p| p.session_id().as_deref() == Some(id.as_str())) {
                    return;
                }
                let mut live = this.blank_live(cwd);
                load_history_into(&mut live.transcript, &info.path);
                live.live_from = live.transcript.items.len();
                live.resume = Some(id);
                this.parked.push(live);
                cx.notify();
            });
        })
        .detach();
    }

    /// After a relaunch: show the old conversation's text and `--resume` it on the next message.
    pub(super) fn restore_session(&mut self, id: String, cx: &mut Context<Self>) {
        let cwd = self.cwd.clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn({
                    let (id, cwd) = (id.clone(), cwd.clone());
                    async move {
                        use ccx_history::Backend;
                        let dir = ccx_history::LocalBackend::default_dir()?;
                        ccx_history::LocalBackend::new(dir).sessions(Some(&ccx_history::Environment::from_path(&cwd))).into_iter().find(|s| s.id == id)
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(info) = found {
                    load_history_into(&mut this.transcript, &info.path);
                }
                this.live_from = this.transcript.items.len();
                this.resume = Some(id);
                this.outbox = Default::default();
                this.load_draft(cx);
                this.transcript.push_notice(Notice::Info("Relaunched with the new build.".into()));
                cx.notify();
            });
        })
        .detach();
    }
}
