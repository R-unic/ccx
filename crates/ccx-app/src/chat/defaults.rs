//! What a new session starts with: the saved defaults (Settings > Code, or the last composer pick of each), unless
//! `--model` / `--mode` pinned a value for this launch.

use super::*;

/// `--model` / `--mode` of this launch. Each one holds until that default is picked again.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct LaunchFlags {
    pub model: Option<Option<&'static str>>,
    pub mode: Option<PermissionMode>,
}

impl LaunchFlags {
    /// `main` fills `Options` from the saved settings when a flag is absent, so only a differing value is a flag.
    pub(super) fn of(opts: &Options, saved: &crate::settings::Settings) -> Self {
        let model = model_id(opts.model.as_deref());
        LaunchFlags {
            model: (model != model_id(saved.model.as_deref())).then_some(model),
            mode: (opts.mode != saved.mode).then_some(opts.mode),
        }
    }
}

/// The picker's entry for a saved model name (`None`: the CLI's default, also for a name the picker does not offer).
pub(super) fn model_id(name: Option<&str>) -> Option<&'static str> {
    if let Some(local) = name.filter(|n| crate::local_models::local_name(n).is_some()) {
        return Some(intern(local));
    }
    MODELS.iter().find(|(_, m)| *m == name).and_then(|(_, m)| *m)
}

/// A local model's id as a `&'static str`, like the built-in ones. One leaked string per distinct installed model.
pub(super) fn intern(id: &str) -> &'static str {
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<Vec<&'static str>>> = OnceLock::new();
    let mut seen = SEEN.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = seen.iter().find(|s| **s == id) {
        return s;
    }
    let s: &'static str = Box::leak(id.to_owned().into_boxed_str());
    seen.push(s);
    s
}

pub(super) fn effort_id(name: Option<&str>) -> Option<&'static str> {
    EFFORTS.iter().find(|(_, e, _)| *e == name).and_then(|(_, e, _)| *e)
}

impl ChatView {
    pub(super) fn default_model(&self) -> Option<&'static str> {
        self.launch.model.unwrap_or_else(|| model_id(self.settings.model.as_deref()))
    }

    pub(super) fn default_mode(&self) -> PermissionMode {
        self.launch.mode.unwrap_or(self.settings.mode)
    }

    pub(super) fn set_default_model(&mut self, m: Option<&'static str>, cx: &mut Context<Self>) {
        self.settings.model = m.map(str::to_owned);
        self.launch.model = None;
        self.defaults_changed(cx);
    }

    pub(super) fn set_default_effort(&mut self, e: Option<&'static str>, cx: &mut Context<Self>) {
        self.settings.effort = e.map(str::to_owned);
        self.defaults_changed(cx);
    }

    pub(super) fn set_default_ultracode(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.ultracode = on;
        self.defaults_changed(cx);
    }

    pub(super) fn set_default_mode(&mut self, m: PermissionMode, cx: &mut Context<Self>) {
        self.settings.mode = m;
        self.launch.mode = None;
        self.defaults_changed(cx);
    }

    /// Forget the remembered model, effort, Ultracode and mode, so new sessions use the CLI's defaults.
    pub(super) fn reset_session_defaults(&mut self, cx: &mut Context<Self>) {
        let s = &mut self.settings;
        (s.model, s.effort, s.ultracode, s.mode) = (None, None, false, PermissionMode::Default);
        self.launch = LaunchFlags::default();
        self.defaults_changed(cx);
    }

    /// Save, and bring the session on screen along when nothing has been said in it yet: it is the "new session".
    fn defaults_changed(&mut self, cx: &mut Context<Self>) {
        self.settings.save();
        let untouched = self.turns == 0 && self.resume.is_none() && !self.busy();
        let next = (self.default_model(), effort_id(self.settings.effort.as_deref()), self.settings.ultracode, self.default_mode());
        if untouched && (self.model, self.effort, self.ultracode, self.mode) != next {
            (self.model, self.effort, self.ultracode, self.mode) = next;
            self.restart_for_settings(cx);
        }
        cx.notify();
    }

    /// The Settings > Code rows that edit the defaults.
    pub(super) fn session_default_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let s = &self.settings;
        let models = MODELS.iter().map(|(label, m)| (*label, s.model.as_deref() == *m)).collect();
        let models = choices("set-def-model", models, cx, |t, i, cx| t.set_default_model(MODELS[i].1, cx));
        let efforts = EFFORTS.iter().map(|(label, e, _)| (*label, s.effort.as_deref() == *e)).collect();
        let efforts = choices("set-def-effort", efforts, cx, |t, i, cx| t.set_default_effort(EFFORTS[i].1, cx));
        let modes = PermissionMode::ALL.iter().map(|m| (m.label(), s.mode == *m)).collect();
        let modes = choices("set-def-mode", modes, cx, |t, i, cx| t.set_default_mode(PermissionMode::ALL[i], cx));
        let ultracode = ui::toggle("set-def-ultra", s.ultracode)
            .on_click(cx.listener(|t, _, _, cx| t.set_default_ultracode(!t.settings.ultracode, cx)))
            .into_any_element();
        let remembered = s.model.is_some() || s.effort.is_some() || s.ultracode || s.mode != PermissionMode::Default;
        let reset = ui::button("set-code-reset", "Use CLI defaults", ui::Kind::Ghost)
            .text_xs()
            .when(!remembered, |b| b.opacity(0.5).cursor_default())
            .on_click(cx.listener(move |this, _, _, cx| {
                if remembered {
                    this.reset_session_defaults(cx)
                }
            }))
            .into_any_element();
        vec![
            ("Default model", "What new sessions start with. Picking one in the composer changes it too. --model overrides it for one launch.", models),
            ("Default effort", "How hard new sessions think. Auto leaves it to the model.", efforts),
            ("Default Ultracode", "Start new sessions with Ultracode on.", ultracode),
            ("Default permission mode", "What new sessions may do without asking. --mode overrides it for one launch.", modes),
            ("Reset defaults", "Go back to Claude Code's own model, effort and mode.", reset),
        ]
    }
}

/// Wrapping one-of-many buttons: `options` are (label, selected); a click passes the index to `pick`.
fn choices(id: &'static str, options: Vec<(&'static str, bool)>, cx: &mut Context<ChatView>, pick: fn(&mut ChatView, usize, &mut Context<ChatView>)) -> AnyElement {
    div()
        .w(px(320.))
        .flex()
        .flex_wrap()
        .justify_end()
        .gap_1()
        .children(options.into_iter().enumerate().map(|(i, (label, on))| {
            ui::button((id, i), label, if on { ui::Kind::Secondary } else { ui::Kind::Ghost })
                .text_xs()
                .when(on, |b| b.font_weight(FontWeight::SEMIBOLD).border_color(theme::accent()))
                .on_click(cx.listener(move |t, _, _, cx| pick(t, i, cx)))
        }))
        .into_any_element()
}
