//! Embedded SVG icons, served to gpui's `svg().path("icons/<name>.svg")`.
use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

const ICONS: &[(&str, &str)] = &[
    ("icons/info.svg", include_str!("../assets/icons/info.svg")),
    ("icons/file-text.svg", include_str!("../assets/icons/file-text.svg")),
    ("icons/file.svg", include_str!("../assets/icons/file.svg")),
    ("icons/image.svg", include_str!("../assets/icons/image.svg")),
    ("icons/pencil.svg", include_str!("../assets/icons/pencil.svg")),
    ("icons/terminal.svg", include_str!("../assets/icons/terminal.svg")),
    ("icons/search.svg", include_str!("../assets/icons/search.svg")),
    ("icons/globe.svg", include_str!("../assets/icons/globe.svg")),
    ("icons/sparkles.svg", include_str!("../assets/icons/sparkles.svg")),
    ("icons/menu.svg", include_str!("../assets/icons/menu.svg")),
    ("icons/diamond.svg", include_str!("../assets/icons/diamond.svg")),
    ("icons/circle-half.svg", include_str!("../assets/icons/circle-half.svg")),
    ("icons/circle-quarter.svg", include_str!("../assets/icons/circle-quarter.svg")),
    ("icons/circle-dot.svg", include_str!("../assets/icons/circle-dot.svg")),
    ("icons/circle.svg", include_str!("../assets/icons/circle.svg")),
    ("icons/dot.svg", include_str!("../assets/icons/dot.svg")),
    ("icons/refresh.svg", include_str!("../assets/icons/refresh.svg")),
    ("icons/chevron-up.svg", include_str!("../assets/icons/chevron-up.svg")),
    ("icons/chevron-down.svg", include_str!("../assets/icons/chevron-down.svg")),
    ("icons/chevron-right.svg", include_str!("../assets/icons/chevron-right.svg")),
    ("icons/check.svg", include_str!("../assets/icons/check.svg")),
    ("icons/external.svg", include_str!("../assets/icons/external.svg")),
    ("icons/x.svg", include_str!("../assets/icons/x.svg")),
    ("icons/panel-right.svg", include_str!("../assets/icons/panel-right.svg")),
    ("icons/panel-left-close.svg", include_str!("../assets/icons/panel-left-close.svg")),
    ("icons/sliders.svg", include_str!("../assets/icons/sliders.svg")),
    ("icons/cpu.svg", include_str!("../assets/icons/cpu.svg")),
    ("icons/zap.svg", include_str!("../assets/icons/zap.svg")),
    ("icons/arrow-up.svg", include_str!("../assets/icons/arrow-up.svg")),
    ("icons/arrow-down.svg", include_str!("../assets/icons/arrow-down.svg")),
    ("icons/arrow-left.svg", include_str!("../assets/icons/arrow-left.svg")),
    ("icons/arrow-right.svg", include_str!("../assets/icons/arrow-right.svg")),
    ("icons/send.svg", include_str!("../assets/icons/send.svg")),
    ("icons/alert.svg", include_str!("../assets/icons/alert.svg")),
    ("icons/lightbulb.svg", include_str!("../assets/icons/lightbulb.svg")),
    ("icons/undo.svg", include_str!("../assets/icons/undo.svg")),
    ("icons/rewind.svg", include_str!("../assets/icons/rewind.svg")),
    ("icons/copy.svg", include_str!("../assets/icons/copy.svg")),
    ("icons/archive.svg", include_str!("../assets/icons/archive.svg")),
    ("icons/archive-restore.svg", include_str!("../assets/icons/archive-restore.svg")),
    ("icons/folder.svg", include_str!("../assets/icons/folder.svg")),
    ("icons/trash.svg", include_str!("../assets/icons/trash.svg")),
    ("icons/moon.svg", include_str!("../assets/icons/moon.svg")),
    ("icons/sun.svg", include_str!("../assets/icons/sun.svg")),
    ("icons/star.svg", include_str!("../assets/icons/star.svg")),
    ("icons/star-fill.svg", include_str!("../assets/icons/star-fill.svg")),
    ("icons/enter.svg", include_str!("../assets/icons/enter.svg")),
    ("icons/triangle-fill.svg", include_str!("../assets/icons/triangle-fill.svg")),
    ("icons/accounts.svg", include_str!("../assets/icons/accounts.svg")),
    ("icons/git.svg", include_str!("../assets/icons/git.svg")),
    ("icons/mic.svg", include_str!("../assets/icons/mic.svg")),
    ("icons/workflows.svg", include_str!("../assets/icons/workflows.svg")),
    ("icons/prompts.svg", include_str!("../assets/icons/prompts.svg")),
    ("icons/plus.svg", include_str!("../assets/icons/plus.svg")),
    ("icons/minus.svg", include_str!("../assets/icons/minus.svg")),
    ("icons/swap.svg", include_str!("../assets/icons/swap.svg")),
    ("icons/mail.svg", include_str!("../assets/icons/mail.svg")),
    ("icons/help.svg", include_str!("../assets/icons/help.svg")),
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS.iter().find(|(p, _)| *p == path).map(|(_, s)| Cow::Borrowed(s.as_bytes())))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS.iter().filter(|(p, _)| p.starts_with(path)).map(|(p, _)| SharedString::from(*p)).collect())
    }
}
