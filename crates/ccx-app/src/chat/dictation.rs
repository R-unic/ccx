//! Voice dictation into the composer: the mic button and Ctrl+Shift+D start and stop it; finished phrases are
//! inserted at the cursor and the phrase being spoken shows dimmed under the text.

use super::*;
use ccx_dictate::{Dictation, Event as Dict};

/// How long a failure message stays under the box.
const ERROR_FOR: std::time::Duration = std::time::Duration::from_secs(12);

#[derive(Default)]
pub(super) struct DictationUi {
    session: Option<Dictation>,
    /// Phrase still being recognised, or the last failure message.
    line: Option<(String, bool)>,
    /// Counts failures, so an old one's timer leaves a newer message alone.
    failures: u64,
}

impl DictationUi {
    pub(super) fn active(&self) -> bool {
        self.session.is_some()
    }
}

impl ChatView {
    pub(super) fn toggle_dictation(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = self.dictation.session.take() {
            d.stop();
            self.dictation.line = None;
            cx.notify();
            return;
        }
        let (tx, rx) = async_channel::unbounded();
        match Dictation::start(tx) {
            Ok(d) => self.dictation.session = Some(d),
            Err(e) => {
                self.dictation_failed(e, cx);
                cx.notify();
                return;
            }
        }
        self.dictation.line = Some(("Starting microphone…".into(), false));
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                let last = matches!(ev, Dict::Failed(_) | Dict::Stopped);
                if this.update(cx, |this, cx| this.on_dictation(ev, cx)).is_err() || last {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn on_dictation(&mut self, ev: Dict, cx: &mut Context<Self>) {
        match ev {
            Dict::Listening => self.dictation.line = Some(("Listening…".into(), false)),
            Dict::Notice(t) => self.dictation.line = Some((t, true)),
            Dict::Partial(t) => self.dictation.line = Some((t, false)),
            Dict::Final(t) => {
                self.composer.update(cx, |c, cx| c.insert_dictated(&t, cx));
                self.dictation.line = Some(("Listening…".into(), false));
            }
            Dict::Failed(e) => {
                self.dictation.session = None;
                self.dictation_failed(e, cx);
            }
            Dict::Stopped => {
                self.dictation.session = None;
                self.dictation.line = None;
            }
        }
        cx.notify();
    }

    /// Show why dictation failed, for `ERROR_FOR`.
    fn dictation_failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.dictation.line = Some((error, true));
        self.dictation.failures += 1;
        let this_one = self.dictation.failures;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ERROR_FOR).await;
            let _ = this.update(cx, |this, cx| {
                if this.dictation.failures == this_one {
                    this.clear_dictation_message(cx);
                }
            });
        })
        .detach();
    }

    /// Drop a message left over from a stopped dictation; a running one keeps its line.
    pub(super) fn clear_dictation_message(&mut self, cx: &mut Context<Self>) {
        if !self.dictation.active() && self.dictation.line.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn dictation_line(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let (text, err) = self.dictation.line.as_ref()?;
        let line = div().id("dictation-line").px_1().text_xs().text_color(if *err { theme::danger() } else { theme::dim() }).child(text.clone());
        Some(line.on_click(cx.listener(|this, _, _, cx| this.clear_dictation_message(cx))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use gpui::TestAppContext;

    fn opts() -> Arc<Options> {
        let claude = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
    }

    #[gpui::test]
    fn a_failure_message_expires_and_does_not_follow_into_another_session(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        let fail = |v: &mut ChatView, cx: &mut Context<ChatView>| v.on_dictation(Dict::Failed("no speech".into()), cx);
        view.update(cx, fail);
        cx.executor().advance_clock(ERROR_FOR / 2);
        view.update(cx, fail); // the newer message gets its full time
        cx.executor().advance_clock(ERROR_FOR / 2);
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.dictation.line.is_some()));
        cx.executor().advance_clock(ERROR_FOR);
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.dictation.line.is_none()));

        view.update(cx, fail);
        let other = tempfile::tempdir().unwrap();
        view.update(cx, |v, cx| v.new_session(other.path().to_path_buf(), cx));
        view.read_with(cx, |v, _| assert!(v.dictation.line.is_none()));
    }
}
