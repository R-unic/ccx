//! Voice dictation into the composer: the mic button and Ctrl+Shift+D start and stop it; finished phrases are
//! inserted at the cursor and the phrase being spoken shows dimmed under the text.

use super::*;
use ccx_dictate::{Dictation, Event as Dict};

#[derive(Default)]
pub(super) struct DictationUi {
    session: Option<Dictation>,
    /// Phrase still being recognised, or the last failure message.
    line: Option<(String, bool)>,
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
                self.dictation.line = Some((e, true));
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
                self.dictation.line = Some((e, true));
            }
            Dict::Stopped => {
                self.dictation.session = None;
                self.dictation.line = None;
            }
        }
        cx.notify();
    }

    pub(super) fn dictation_line(&self) -> Option<Div> {
        let (text, err) = self.dictation.line.as_ref()?;
        Some(div().px_1().text_xs().text_color(if *err { theme::danger() } else { theme::dim() }).child(text.clone()))
    }
}
