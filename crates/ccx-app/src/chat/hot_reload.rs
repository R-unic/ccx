//! Rebuild and relaunch (`--hot`): ccx rebuilding itself after Claude edits its source.

use super::*;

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

    /// Every ~0.7 s: apply a changed `theme.json`, and pick up a rebuild request from Claude. Two `stat` calls.
    pub(super) fn watch_files(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let stamp = crate::theme_file::path().and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok());
        if stamp != self.theme_stamp {
            self.theme_stamp = stamp;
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
        self.git_tick(cx);
        let sstamp = crate::settings::Settings::path().and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok());
        if sstamp != self.settings_stamp {
            self.settings_stamp = sstamp;
            if let Some(bytes) = crate::settings::Settings::path().and_then(|p| std::fs::read(p).ok()) {
                self.apply_settings_bytes(&bytes, cx);
            }
        }
        if let Some(p) = hot::reload_request_path().filter(|p| p.is_file()) {
            let _ = std::fs::remove_file(p);
            if hot::workspace_root().is_some() {
                self.hot.requested = true;
                self.hot.from_claude = true;
            } else {
                self.transcript.push_notice(Notice::Error("Claude asked for a rebuild, but ccx's source folder is not on disk.".into()));
                cx.notify();
            }
        }
        if self.hot.requested && !self.hot.building && !self.busy() {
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
        if self.busy() {
            self.transcript.push_notice(Notice::Info("Wait for the current turn to finish, then rebuild.".into()));
            return cx.notify();
        }
        let Some(root) = hot::workspace_root() else {
            self.transcript.push_notice(Notice::Error("ccx's source folder is not on disk, so it cannot rebuild itself.".into()));
            return cx.notify();
        };
        self.hot.building = true;
        self.hot.stamp = hot::source_stamp(&root);
        self.transcript.push_notice(Notice::Info("Rebuilding ccx… (this window keeps working until the build succeeds)".into()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_executor().spawn(async move { hot::build(&root) }).await;
            let _ = this.update(cx, |this, cx| this.rebuilt(r, cx));
        })
        .detach();
    }

    pub(super) fn rebuilt(&mut self, r: Result<(), String>, cx: &mut Context<Self>) {
        self.hot.building = false;
        match r {
            Ok(()) => {
                let h = hot::Handoff { cwd: self.cwd.clone(), session: self.current_session_id(), bounds: self.hot.bounds };
                match hot::relaunch(&h) {
                    Ok(()) => cx.quit(),
                    Err(e) => self.transcript.push_notice(Notice::Error(format!("Built, but could not relaunch: {e}"))),
                }
            }
            Err(errors) => {
                self.transcript.push_notice(Notice::Error(format!("Rebuild failed; still running the old build.
{errors}")));
                if (self.opts.hot || self.hot.from_claude) && !self.busy() {
                    if self.hot.fixes < hot::MAX_AUTO_FIXES {
                        self.hot.fixes += 1;
                        self.hot.requested = self.hot.from_claude;
                        self.submit(hot::fix_prompt(&errors), cx);
                    } else {
                        self.transcript.push_notice(Notice::Info(format!("Stopped after {} failed builds. Fix the errors or press Ctrl+Shift+R to retry.", hot::MAX_AUTO_FIXES)));
                        self.hot.fixes = 0;
                    }
                }
            }
        }
        cx.notify();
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
