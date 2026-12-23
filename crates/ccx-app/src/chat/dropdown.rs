//! One dropdown for every "pick one of a few" setting, so no button has to cycle through the options.

use super::*;

/// One entry of [`ChatView::dropdown`]: its label, an optional one-line explanation, and whether it is the current one.
pub(super) struct DropOpt {
    pub label: String,
    pub note: Option<&'static str>,
    pub on: bool,
}

impl DropOpt {
    pub(super) fn new(label: impl Into<String>, note: Option<&'static str>, on: bool) -> Self {
        DropOpt { label: label.into(), note, on }
    }
}

impl ChatView {
    /// Close an open dropdown or popover (`el`) when a left click starts and ends outside it. `state` says what is open
    /// and `close` shuts it. Closing waits for the click's own handlers: if they already changed `state` (the button that
    /// toggles this dropdown, or one that opens another), it is left as they set it. It acts on release, so an in-flow
    /// list does not shift the clicked control away before the click lands.
    pub(super) fn click_away<E: InteractiveElement, K: PartialEq + 'static>(&self, el: E, state: fn(&ChatView) -> K, close: fn(&mut ChatView, &mut Context<ChatView>), cx: &mut Context<Self>) -> E {
        let was = Rc::new(state(self));
        el.capture_any_mouse_down(cx.listener(|this, _, _, _| this.pressed_outside = false))
            .on_mouse_down_out(cx.listener(|this, _, _, _| this.pressed_outside = true))
            .on_mouse_up_out(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                // A drag that began inside (a scrollbar) and ended outside is not a click away.
                if !this.pressed_outside {
                    return;
                }
                let was = was.clone();
                cx.defer_in(window, move |this, _, cx| {
                    if state(this) == *was {
                        close(this, cx);
                        cx.notify();
                    }
                });
            }))
    }

    /// A dropdown: a head showing `shown`, and a list of `options` that opens in the flow of the row (not floating)
    /// so the settings page's scroll area never clips it. A click on an option passes its index to `pick` and closes
    /// the list. Only one dropdown is open at a time (`dropdown_open` holds its id).
    pub(super) fn dropdown(&self, id: &'static str, shown: String, options: Vec<DropOpt>, cx: &mut Context<Self>, pick: fn(&mut ChatView, usize, &mut Context<ChatView>)) -> AnyElement {
        let open = self.dropdown_open == Some(id);
        let head = div()
            .id((id, usize::MAX))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2p5()
            .py_1()
            .rounded(ui::radius(8.))
            .bg(theme::bg())
            .border_1()
            .border_color(if open { theme::accent().opacity(0.6) } else { theme::border() })
            .cursor_pointer()
            .hover(|s| s.border_color(theme::accent().opacity(0.6)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.dropdown_open = if this.dropdown_open == Some(id) { None } else { Some(id) };
                cx.notify();
            }))
            .child(shown)
            .child(ui::glyph(if open { "▴" } else { "▾" }, 12., theme::dim()));
        let list = open.then(|| {
            div().flex().flex_col().mt_1().rounded(ui::radius(8.)).border_1().p(px(3.)).gap(px(1.)).border_color(theme::border()).bg(theme::surface()).overflow_hidden().children(options.into_iter().enumerate().map(|(i, o)| {
                div()
                    .id((id, i))
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .px_2()
                    .py_1()
                    .rounded(ui::radius(6.))
                    .cursor_pointer()
                    .when(o.on, |d| d.bg(theme::selected_bg()))
                    .hover(|d| d.bg(theme::selected_bg()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dropdown_open = None;
                        pick(this, i, cx);
                    }))
                    .child(div().flex().items_center().justify_between().gap_2().child(o.label).children(o.on.then(|| ui::glyph("✓", 14., theme::accent()))))
                    .children(o.note.map(|n| div().text_xs().text_color(theme::dim()).child(n)))
            }))
        });
        let root = div().w(px(280.)).flex().flex_col().child(head).children(list);
        // Only the open one listens: a closed dropdown must not shut the open one.
        if open { self.click_away(root, |t| t.dropdown_open, |t, _| t.dropdown_open = None, cx) } else { root }.into_any_element()
    }
}
