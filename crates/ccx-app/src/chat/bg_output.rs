//! Viewing a background task's output, like Claude Code's background-task dialog. Clicking a row of the background
//! card opens an overlay that tails the task's output file. The CLI writes Bash `run_in_background` output to
//! `%TEMP%\claude\<hash>\<session id>\tasks\<task id>.output` and names the path in the tool result. The overlay
//! re-reads the file once a second while it is open, and keeps showing the output after the task ends.

use super::*;
use std::io::{Read as _, Seek, SeekFrom};
use std::path::Path;

/// Only the end of the file is read; a dev server can log for hours.
const TAIL_BYTES: u64 = 256 * 1024;
const MAX_LINES: usize = 2000;
const REFRESH: Duration = Duration::from_secs(1);

pub(super) struct BgView {
    /// Session the task belongs to. The overlay hides when another session is shown.
    pub uid: u64,
    pub task_id: String,
    pub kind: String,
    pub description: String,
    pub path: Option<PathBuf>,
    pub out: Tail,
    /// New output keeps the view at the bottom unless the user has scrolled up.
    pub scroll: ScrollHandle,
    _refresh: Task<()>,
}

#[derive(Default, Clone, PartialEq)]
pub(super) struct Tail {
    pub lines: Vec<String>,
    pub size: u64,
    /// The start of the file was skipped.
    pub cut: bool,
    pub error: Option<String>,
}

/// Short kind label for a CLI task type.
pub(super) fn kind_label(task_type: &str) -> String {
    match task_type {
        "local_bash" => "shell",
        "local_agent" | "remote_agent" => "agent",
        other => other.strip_prefix("local_").unwrap_or(other),
    }
    .to_owned()
}

/// Where a task's output is. Taken from the tool result if it was seen. Otherwise it is `<id>.output` beside another
/// known task of this session, or found under `%TEMP%\claude\*\<session id>\tasks` (a resumed session, a background
/// agent).
pub(super) fn resolve_path(task_id: &str, known: &HashMap<String, String>, session_id: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = known.get(task_id) {
        return Some(PathBuf::from(p));
    }
    let file = format!("{task_id}.output");
    if let Some(p) = known.values().filter_map(|p| Path::new(p).parent()).map(|d| d.join(&file)).find(|p| p.exists()) {
        return Some(p);
    }
    let sid = session_id?;
    std::fs::read_dir(std::env::temp_dir().join("claude")).ok()?.flatten().map(|e| e.path().join(sid).join("tasks").join(&file)).find(|p| p.exists())
}

/// The last part of a file as display lines (ANSI escapes removed, `\r` progress redraws collapsed).
pub(super) fn read_tail(path: &Path) -> Tail {
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Tail { error: Some("No output yet.".into()), ..Default::default() },
        Err(e) => return Tail { error: Some(format!("Cannot read the output file: {e}")), ..Default::default() },
    };
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let cut = size > TAIL_BYTES;
    if cut && f.seek(SeekFrom::Start(size - TAIL_BYTES)).is_err() {
        return Tail { size, error: Some("Cannot read the output file.".into()), ..Default::default() };
    }
    let mut buf = Vec::new();
    if let Err(e) = f.take(TAIL_BYTES).read_to_end(&mut buf) {
        return Tail { size, error: Some(format!("Cannot read the output file: {e}")), ..Default::default() };
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = to_lines(&text);
    if cut && !lines.is_empty() {
        lines.remove(0); // probably a partial line
    }
    let cut = cut || lines.len() > MAX_LINES;
    if lines.len() > MAX_LINES {
        lines.drain(..lines.len() - MAX_LINES);
    }
    Tail { lines, size, cut, error: None }
}

fn to_lines(text: &str) -> Vec<String> {
    let mut v: Vec<String> = text
        .split('\n')
        .map(|l| {
            let l = l.strip_suffix('\r').unwrap_or(l);
            // A progress bar redraws with `\r`: keep what ends up on screen.
            let l = l.rsplit('\r').find(|s| !s.is_empty()).unwrap_or("");
            strip_ansi(l).replace('\t', "    ")
        })
        .collect();
    if v.last().is_some_and(|l| l.is_empty()) {
        v.pop();
    }
    v
}

/// Remove CSI / OSC escape sequences.
fn strip_ansi(s: &str) -> String {
    if !s.contains('\x1b') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('[') => {
                while let Some(c) = it.next() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = it.next() {
                    if c == '\x07' || (c == '\x1b' && it.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn human_size(n: u64) -> String {
    match n {
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.1} KB", n as f64 / 1024.),
        n => format!("{n} B"),
    }
}

impl ChatView {
    /// Open the output of background task `task_id` of the session on screen.
    pub(super) fn open_bg_output(&mut self, task_id: &str, cx: &mut Context<Self>) {
        let t = self.transcript.background.iter().find(|t| t.task_id == task_id);
        let (kind, description) = t.map(|t| (kind_label(&t.task_type), t.description.clone())).unwrap_or_default();
        let path = resolve_path(task_id, &self.transcript.task_outputs, self.current_session_id().as_deref());
        ccx_log::info!("background output open task={task_id} path={path:?}");
        let refresh = cx.spawn(async move |this, cx| loop {
            let Ok(Some((path, task_id, session))) = this.read_with(cx, |t, _| {
                t.bg_view.as_ref().map(|v| (v.path.clone(), v.task_id.clone(), t.current_session_id()))
            }) else {
                return;
            };
            let known = this.read_with(cx, |t, _| t.transcript.task_outputs.clone()).unwrap_or_default();
            let (path, out) = cx
                .background_executor()
                .spawn(async move {
                    // A task can start writing (or be announced) after the overlay opened.
                    let path = path.or_else(|| resolve_path(&task_id, &known, session.as_deref()));
                    let out = match &path {
                        Some(p) => read_tail(p),
                        None => Tail { error: Some("The output file for this task is not known yet.".into()), ..Default::default() },
                    };
                    (path, out)
                })
                .await;
            let alive = this.update(cx, |t, cx| {
                let Some(v) = t.bg_view.as_mut() else { return false };
                v.path = path;
                if v.out != out {
                    let at_bottom = -v.scroll.offset().y >= v.scroll.max_offset().height - px(4.);
                    v.out = out;
                    if at_bottom {
                        v.scroll.scroll_to_bottom();
                    }
                    cx.notify();
                }
                true
            });
            if !alive.unwrap_or(false) {
                return;
            }
            cx.background_executor().timer(REFRESH).await;
        });
        self.bg_view = Some(BgView { uid: self.uid, task_id: task_id.to_owned(), kind, description, path, out: Tail::default(), scroll: ScrollHandle::new(), _refresh: refresh });
        cx.notify();
    }

    pub(super) fn close_bg_output(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.bg_view.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    /// Ask the CLI to stop a background task. The row goes away when the CLI lists the tasks that are left.
    pub(super) fn stop_bg_task(&mut self, task_id: &str, cx: &mut Context<Self>) {
        if let Some(s) = self.session.as_ref().filter(|s| s.is_alive()) {
            if let Err(e) = s.stop_task(task_id) {
                self.transcript.push_notice(Notice::Error(format!("Could not stop the background task: {e}")));
            }
        }
        cx.notify();
    }

    /// The "stop" control of a running task, on its card row and in the output overlay. `None` without a live process,
    /// which is the only thing that can stop it.
    pub(super) fn stop_task_button(&self, id: String, task_id: &str, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        self.session.as_ref().filter(|s| s.is_alive())?;
        let task_id = task_id.to_owned();
        Some(
            div()
                .id(SharedString::from(id))
                .flex_none()
                .px_2()
                .rounded(ui::radius(6.))
                .border_1()
                .border_color(theme::border())
                .text_xs()
                .text_color(theme::dim())
                .cursor_pointer()
                .hover(|d| d.text_color(theme::text()).bg(theme::accent().opacity(0.15)))
                .tooltip(ui::tip("Stop this task"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // The row behind the button opens the output.
                    cx.stop_propagation();
                    this.stop_bg_task(&task_id, cx);
                }))
                .child("stop"),
        )
    }

    pub(super) fn bg_output_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let v = self.bg_view.as_ref().filter(|v| v.uid == self.uid)?;
        let running = self.transcript.background.iter().any(|t| t.task_id == v.task_id);
        let scrim = if theme::mode() == theme::Mode::Dark { hsla(0., 0., 0., 0.6) } else { hsla(0., 0., 0., 0.35) };
        // The title is one truncated line; the full command goes in a wrapped block under the header.
        let full = v.description.trim().to_string();
        let title = full.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string).unwrap_or_else(|| v.task_id.clone());
        let command = (full.lines().count() > 1 || full.chars().count() > 60).then(|| {
            div()
                .id("bg-out-command")
                .max_h(px(96.))
                .overflow_y_scroll()
                .flex_none()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(theme::border())
                .bg(theme::code_bg())
                .font_family(ui::MONO)
                .text_xs()
                .text_color(theme::dim())
                .children(full.lines().map(|l| div().min_h(px(16.)).whitespace_normal().child(l.to_string())))
        });
        let status = if running { "running" } else { "finished" };
        let mut meta = format!("{} · {}", v.task_id, status);
        if let Some(e) = self.task_elapsed(&v.task_id) {
            meta.push_str(&format!(" {e}"));
        }
        if v.out.size > 0 {
            meta.push_str(&format!(" · {}", human_size(v.out.size)));
        }
        if v.out.cut {
            meta.push_str(&format!(" · last {} lines", v.out.lines.len()));
        }
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(theme::border())
            .child(div().w(px(12.)).flex_none().child(ui::glyph(if running { "◉" } else { "○" }, 12., if running { theme::accent() } else { theme::dim() })))
            .children((!v.kind.is_empty()).then(|| div().flex_none().text_xs().text_color(theme::dim()).font_family(ui::MONO).child(v.kind.clone())))
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(ui::ellipsis(title)))
            .child(div().flex_none().text_xs().text_color(theme::dim()).child(meta))
            .children(running.then(|| self.stop_task_button("bg-out-stop".into(), &v.task_id, cx)).flatten())
            .children(v.path.clone().map(|p| {
                ui::icon_button("bg-out-open", "↗", false).tooltip(ui::tip("Open the output file")).on_click(cx.listener(move |_, _, _, cx| cx.open_with_system(&p)))
            }))
            .child(ui::icon_button("bg-out-close", "✕", false).tooltip(ui::tip("Close  ·  Esc")).on_click(cx.listener(|t, _, _, cx| {
                t.close_bg_output(cx);
            })));
        let body = match (&v.out.error, v.out.lines.is_empty()) {
            (Some(e), _) => div().p_4().text_color(theme::dim()).child(e.clone()).into_any_element(),
            (None, true) => div().p_4().text_color(theme::dim()).child(if running { "No output yet." } else { "The task printed nothing." }).into_any_element(),
            (None, false) => div()
                .id("bg-out-scroll")
                .track_scroll(&v.scroll)
                .overflow_y_scroll()
                .flex_1()
                .min_h_0()
                .px_4()
                .py_3()
                .font_family(ui::MONO)
                .text_xs()
                .children(v.out.lines.iter().map(|l| div().min_h(px(16.)).child(l.clone())))
                .into_any_element(),
        };
        Some(
            div()
                .id("bg-out-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_10()
                .bg(scrim)
                .on_click(cx.listener(|t, _, _, cx| {
                    t.close_bg_output(cx);
                }))
                .child(ui::enter(
                    div()
                        .id("bg-out-panel")
                        .w_full()
                        .max_w(px(760.))
                        .h_full()
                        .max_h(px(420.))
                        .flex()
                        .flex_col()
                        .rounded(ui::radius(12.))
                        .overflow_hidden()
                        .bg(theme::panel())
                        .border_1()
                        .border_color(theme::border())
                        .shadow(theme::elevation(2))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(head)
                        .children(command)
                        .child(body),
                    "bg-out-in",
                    160,
                    6.,
                )),
        )
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in `gpui::test`, which shadows the std `#[test]`.
    use super::{read_tail, resolve_path, strip_ansi, to_lines, MAX_LINES};
    use std::collections::HashMap;

    #[test]
    fn output_lines_drop_escapes_and_progress_redraws() {
        assert_eq!(to_lines("\x1b[32mok\x1b[0m\r\n 10%\r 50%\r100%\nend\n"), vec!["ok", "100%", "end"]);
        assert_eq!(strip_ansi("\x1b]0;title\x07x"), "x");
    }

    #[test]
    fn tail_skips_the_start_of_a_big_file() {
        let dir = std::env::temp_dir().join(format!("ccx-bgtail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.output");
        let line = "x".repeat(99) + "\n";
        std::fs::write(&p, line.repeat(5000)).unwrap(); // 500 KB
        let t = read_tail(&p);
        assert!(t.cut && t.lines.len() <= MAX_LINES && t.lines.iter().all(|l| l.len() == 99));
        assert_eq!(read_tail(&dir.join("missing")).error.as_deref(), Some("No output yet."));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_falls_back_to_a_sibling_of_a_known_task() {
        let dir = std::env::temp_dir().join(format!("ccx-bgpath-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.output"), "hi").unwrap();
        let known: HashMap<String, String> = [("a".to_owned(), dir.join("a.output").to_string_lossy().into_owned())].into();
        assert_eq!(resolve_path("a", &known, None), Some(dir.join("a.output")));
        assert_eq!(resolve_path("b", &known, None), Some(dir.join("b.output")));
        assert_eq!(resolve_path("c", &known, None), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
