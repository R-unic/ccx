//! The transcript pane as its own view, rendered through `AnyView::cached`.
//!
//! The composer's caret blink notifies the composer, which dirties its ancestors but not this sibling, so the blink
//! reuses this pane's previous layout and paint instead of rebuilding every visible row. `ChatView` notifies this view
//! whenever it is itself notified (see the self-observer in `ChatView::new`), so real changes still redraw it.

use super::*;

pub(super) struct TranscriptView {
    chat: WeakEntity<ChatView>,
}

impl TranscriptView {
    pub(super) fn new(chat: WeakEntity<ChatView>) -> Self {
        Self { chat }
    }
}

impl Render for TranscriptView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(chat) = self.chat.upgrade() else {
            return div().size_full().into_any_element();
        };
        let pointer = window.mouse_position();
        chat.update(cx, |this, cx| {
            this.drop_stale_hover(pointer);
            let body = if this.list.item_count() == 0 {
                this.empty_state(cx).into_any_element()
            } else {
                list(this.list.clone(), cx.processor(|this: &mut ChatView, ix: usize, w: &mut Window, cx: &mut Context<ChatView>| this.render_row(ix, w, cx))).size_full().into_any_element()
            };
            div()
                .size_full()
                .relative()
                .child(body)
                .children((this.list.item_count() > 0).then(|| ui::scrollbar("transcript", this.list.clone())))
                .children(this.jump_pill(cx))
                .into_any_element()
        })
    }
}
