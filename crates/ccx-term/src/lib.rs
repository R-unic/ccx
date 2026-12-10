//! A shell in a pseudoconsole (ConPTY) with a terminal grid (`alacritty_terminal`) and command tracking. No GPUI:
//! the panel in `ccx-app` draws [`Screen`] snapshots and feeds keys through [`keys`].
//!
//! The shell is started once and lives with its [`Terminal`]. Dropping the terminal ends the shell's whole tree
//! through a kill-on-close Job Object. [`Terminal::run`] types a one-line call of a helper function into the shell
//! (defined at start-up, nothing visible) that runs a temporary script and writes the exit code to a file; the output
//! is read back from the grid, so interactive programs keep a real terminal.

#![cfg(windows)]

pub mod keys;
mod screen;

pub use screen::{Palette, Rgb, Screen, Span};pub use keys::{mouse_bytes, MouseBtn, MouseKind};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::tty::{self, Options, Shell as PtyShell};
use alacritty_terminal::Term;
use ccx_proc::JobObject;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

/// Lines of scrollback kept.
pub const SCROLLBACK: usize = 2000;

/// Which shell to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shell {
    PowerShell,
    GitBash,
    /// A shell inside this WSL distribution. Commands can be typed but not run through [`Terminal::run`].
    Wsl(String),
}

impl Shell {
    pub fn from_name(s: &str) -> Shell {
        match s {
            "bash" | "gitbash" | "git-bash" => Shell::GitBash,
            _ => Shell::PowerShell,
        }
    }
}

/// Shell language of a code block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    PowerShell,
    Bash,
    Cmd,
}

impl Lang {
    /// From a markdown fence info string (`bash`, `sh`, `powershell`, `pwsh`, `ps1`, `cmd`, `bat`); `None` for
    /// anything else, which gets no Run button.
    pub fn from_fence(info: &str) -> Option<Lang> {
        match info.split_whitespace().next()?.to_ascii_lowercase().as_str() {
            "bash" | "sh" | "shell" | "zsh" | "console" => Some(Lang::Bash),
            "powershell" | "pwsh" | "ps1" | "ps" => Some(Lang::PowerShell),
            "cmd" | "bat" | "batch" => Some(Lang::Cmd),
            _ => None,
        }
    }
}

/// How a run ended up, or where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReport {
    pub id: u64,
    pub command: String,
    /// `None` while the command still runs (a snapshot taken for "send output now").
    pub exit: Option<i32>,
    /// Plain text of what it printed: no colour codes, wrapped lines joined.
    pub output: String,
}

struct ActiveRun {
    id: u64,
    command: String,
    done: PathBuf,
    /// The line typed into the shell; output begins on the line after it.
    typed: String,
}

struct Shared {
    dirty: AtomicBool,
    last_output: Mutex<Instant>,
    exited: Mutex<Option<i32>>,
    title: Mutex<String>,
    sender: OnceLock<EventLoopSender>,
    wake: Box<dyn Fn() + Send + Sync>,
}

#[derive(Clone)]
struct Listener(Arc<Shared>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let s = &self.0;
        match event {
            Event::Wakeup => {
                *s.last_output.lock().unwrap() = Instant::now();
                if !s.dirty.swap(true, Ordering::AcqRel) {
                    (s.wake)();
                }
            }
            // Replies the terminal itself owes the program (cursor position reports and the like).
            Event::PtyWrite(text) => {
                if let Some(tx) = s.sender.get() {
                    let _ = tx.send(Msg::Input(text.into_bytes().into()));
                }
            }
            Event::Title(t) => {
                *s.title.lock().unwrap() = t;
                (s.wake)();
            }
            Event::ResetTitle => s.title.lock().unwrap().clear(),
            Event::ChildExit(status) => {
                *s.exited.lock().unwrap() = Some(status.code().unwrap_or(-1));
                s.dirty.store(true, Ordering::Release);
                (s.wake)();
            }
            _ => {}
        }
    }
}

/// How a selection grows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelKind {
    /// Cell by cell (click and drag).
    Simple,
    /// Whole words (double click).
    Word,
    /// Whole lines (triple click).
    Line,
}

/// Mouse reporting modes the running program turned on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MouseMode {
    /// Button presses and releases are reported.
    pub click: bool,
    /// Movement with a button down is reported.
    pub drag: bool,
    /// All movement is reported.
    pub motion: bool,
    /// Reports use the SGR form (`CSI < b ; x ; y M`).
    pub sgr: bool,
    /// A full-screen program is showing.
    pub alt_screen: bool,
}

/// The grid point under a panel cell, counting the scrolled-back view.
fn view_point<T>(term: &Term<T>, row: usize, col: usize) -> Point {
    let g = term.grid();
    let row = row.min(g.screen_lines().saturating_sub(1)) as i32;
    Point::new(Line(row - g.display_offset() as i32), Column(col.min(g.columns().saturating_sub(1))))
}

struct Size(usize, usize);
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.1
    }
    fn screen_lines(&self) -> usize {
        self.1
    }
    fn columns(&self) -> usize {
        self.0
    }
}

/// Everything [`Terminal::spawn`] needs.
pub struct Options_ {
    pub shell: Shell,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
}

pub struct Terminal {
    term: Arc<FairMutex<Term<Listener>>>,
    sender: EventLoopSender,
    shared: Arc<Shared>,
    job: JobObject,
    shell: Shell,
    dir: PathBuf,
    size: Mutex<(u16, u16)>,
    run: Mutex<Option<ActiveRun>>,
    next_id: AtomicU64,
    pid: u32,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

const PS_HELPER: &str = r#"function global:ccxrun { param($id,$exe) $d=$env:CCX_TERM_DIR; $f=(Get-ChildItem -LiteralPath $d -Filter "run-$id.*" | Select-Object -First 1).FullName; $global:LASTEXITCODE=0; $c=130; try { if($exe){ if($exe -eq 'cmd'){ & cmd /c $f.Replace('/','\') } else { & $exe $f }; $c=[int]$LASTEXITCODE } else { & ([scriptblock]::Create((Get-Content -Raw -Encoding UTF8 -LiteralPath $f) + [char]10 + '$global:ccxok=$?')); $c=if($global:ccxok){0}elseif($LASTEXITCODE){$LASTEXITCODE}else{1} } } catch { $c=1; $_ | Out-String | Write-Host } finally { Set-Content -LiteralPath "$d/done-$id" -Value $c; $e=[char]27; Write-Host "$e[8mCCXDONE-$id-END$e[0m" } }"#;

const BASH_RC: &str = r#"[ -f ~/.bashrc ] && . ~/.bashrc
ccxrun() { local id="$1" f c; shift; f=$(ls "$CCX_TERM_DIR"/run-"$id".* | head -n 1); if [ $# -gt 0 ]; then "$@" "$f"; else . "$f"; fi; c=$?; echo $c > "$CCX_TERM_DIR/done-$id"; printf '\033[8mCCXDONE-%s-END\033[0m\n' "$id"; }
"#;

/// The hidden line a run prints when it ends. It marks exactly where the output stops, whatever the prompt prints.
fn marker(id: u64) -> String {
    format!("CCXDONE-{id}-END")
}

/// Git for Windows' bash, never the WSL launcher that `bash.exe` on PATH may be.
pub fn find_git_bash() -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .iter()
        .filter_map(|v| std::env::var_os(v))
        .map(PathBuf::from)
        .collect();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Programs"));
    }
    roots.into_iter().map(|r| r.join("Git").join("bin").join("bash.exe")).find(|p| p.is_file())
}

/// The smallest grid that works.
fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.max(2), rows.max(1))
}

fn slashes(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

impl Terminal {
    /// Start the shell. `wake` is called (from another thread) when there is something new to draw; it is called
    /// once until [`Terminal::take_dirty`] is next called.
    pub fn spawn(opts: Options_, wake: impl Fn() + Send + Sync + 'static) -> io::Result<Terminal> {
        let dir = std::env::temp_dir().join(format!("ccx-term-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir)?;
        let mut env: HashMap<String, String> = opts.env.into_iter().collect();
        env.insert("CCX_TERM_DIR".into(), slashes(&dir));
        env.entry("TERM".into()).or_insert_with(|| "xterm-256color".into());
        env.entry("COLORTERM".into()).or_insert_with(|| "truecolor".into());
        let mut cwd = Some(opts.cwd.clone());
        let shell = match &opts.shell {
            Shell::PowerShell => PtyShell::new(
                "powershell.exe".into(),
                vec!["-NoLogo".into(), "-NoExit".into(), "-Command".into(), PS_HELPER.into()],
            ),
            Shell::GitBash => {
                let bash = find_git_bash().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Git Bash not found"))?;
                let rc = dir.join("rc.sh");
                std::fs::write(&rc, BASH_RC)?;
                PtyShell::new(bash.to_string_lossy().into_owned(), vec!["--rcfile".into(), slashes(&rc), "-i".into()])
            }
            Shell::Wsl(distro) => {
                let linux = ccx_proc::wsl::to_linux(distro, &opts.cwd).unwrap_or_else(|| "~".into());
                cwd = None;
                PtyShell::new("wsl.exe".into(), vec!["--distribution".into(), distro.clone(), "--cd".into(), linux])
            }
        };
        let options = Options { shell: Some(shell), working_directory: cwd, drain_on_exit: true, env, escape_args: true };
        // ConPTY refuses an empty console.
        let (cols, rows) = clamp_size(opts.cols, opts.rows);
        let size = WindowSize { num_lines: rows, num_cols: cols, cell_width: 1, cell_height: 1 };
        let pty = tty::new(&options, size, 0)?;
        let pid = pty.child_watcher().pid().map(|p| p.get()).unwrap_or(0);
        let job = JobObject::new_kill_on_close()?;
        if pid != 0 {
            // Joined right after the start: the shell has not had time to start anything that could escape.
            let _ = job.assign_pid(pid);
        }
        let shared = Arc::new(Shared {
            dirty: AtomicBool::new(true),
            last_output: Mutex::new(Instant::now()),
            exited: Mutex::new(None),
            title: Mutex::new(String::new()),
            sender: OnceLock::new(),
            wake: Box::new(wake),
        });
        let listener = Listener(shared.clone());
        let config = Config { scrolling_history: SCROLLBACK, ..Config::default() };
        let term = Arc::new(FairMutex::new(Term::new(config, &Size(cols as usize, rows as usize), listener.clone())));
        let event_loop = EventLoop::new(term.clone(), listener, pty, true, false)?;
        let sender = event_loop.channel();
        let _ = shared.sender.set(sender.clone());
        event_loop.spawn();
        Ok(Terminal {
            term,
            sender,
            shared,
            job,
            shell: opts.shell,
            dir,
            size: Mutex::new((cols, rows)),
            run: Mutex::new(None),
            next_id: AtomicU64::new(1),
            pid,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn shell(&self) -> &Shell {
        &self.shell
    }

    /// Window title the program set, if any.
    pub fn title(&self) -> String {
        self.shared.title.lock().unwrap().clone()
    }

    /// Exit code once the shell itself has ended.
    pub fn exited(&self) -> Option<i32> {
        *self.shared.exited.lock().unwrap()
    }

    /// True once since the last call if the grid changed; the panel repaints only then.
    pub fn take_dirty(&self) -> bool {
        self.shared.dirty.swap(false, Ordering::AcqRel)
    }

    /// Bytes typed by the user (or pasted) go to the shell.
    pub fn write(&self, bytes: impl Into<std::borrow::Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            // Typing snaps the view back to the prompt.
            self.term.lock().scroll_display(Scroll::Bottom);
            let _ = self.sender.send(Msg::Input(bytes));
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let (cols, rows) = clamp_size(cols, rows);
        let mut size = self.size.lock().unwrap();
        if *size == (cols, rows) {
            return;
        }
        *size = (cols, rows);
        self.term.lock().resize(Size(cols as usize, rows as usize));
        let _ = self.sender.send(Msg::Resize(WindowSize { num_lines: rows, num_cols: cols, cell_width: 1, cell_height: 1 }));
        self.shared.dirty.store(true, Ordering::Release);
    }

    pub fn size(&self) -> (u16, u16) {
        *self.size.lock().unwrap()
    }

    pub fn scroll(&self, lines: i32) {
        self.term.lock().scroll_display(Scroll::Delta(lines));
        self.shared.dirty.store(true, Ordering::Release);
    }

    /// Scroll to the prompt.
    pub fn scroll_to_bottom(&self) {
        self.term.lock().scroll_display(Scroll::Bottom);
        self.shared.dirty.store(true, Ordering::Release);
    }

    /// Scroll to the oldest scrollback line.
    pub fn scroll_to_top(&self) {
        self.term.lock().scroll_display(Scroll::Top);
        self.shared.dirty.store(true, Ordering::Release);
    }

    /// Start a selection at a visible cell (`row` and `col` count from the top left of the panel). `right` is true
    /// when the pointer is on the right half of the cell, which decides whether a drag includes it.
    pub fn select_start(&self, kind: SelKind, row: usize, col: usize, right: bool) {
        let mut term = self.term.lock();
        let p = view_point(&term, row, col);
        let ty = match kind {
            SelKind::Simple => SelectionType::Simple,
            SelKind::Word => SelectionType::Semantic,
            SelKind::Line => SelectionType::Lines,
        };
        term.selection = Some(Selection::new(ty, p, if right { Side::Right } else { Side::Left }));
        drop(term);
        self.shared.dirty.store(true, Ordering::Release);
        (self.shared.wake)();
    }

    /// Extend the selection to a visible cell.
    pub fn select_update(&self, row: usize, col: usize, right: bool) {
        let mut term = self.term.lock();
        let p = view_point(&term, row, col);
        if let Some(s) = term.selection.as_mut() {
            s.update(p, if right { Side::Right } else { Side::Left });
        }
        drop(term);
        self.shared.dirty.store(true, Ordering::Release);
        (self.shared.wake)();
    }

    pub fn select_clear(&self) {
        let had = self.term.lock().selection.take().is_some();
        if had {
            self.shared.dirty.store(true, Ordering::Release);
            (self.shared.wake)();
        }
    }

    /// The selected text, `None` when nothing (or only an empty range) is selected.
    pub fn selection_text(&self) -> Option<String> {
        self.term.lock().selection_to_string().filter(|s| !s.is_empty())
    }

    /// What the program asked to be told about the mouse.
    pub fn mouse_mode(&self) -> MouseMode {
        let m = *self.term.lock().mode();
        MouseMode {
            click: m.contains(TermMode::MOUSE_REPORT_CLICK) || m.contains(TermMode::MOUSE_DRAG) || m.contains(TermMode::MOUSE_MOTION),
            drag: m.contains(TermMode::MOUSE_DRAG) || m.contains(TermMode::MOUSE_MOTION),
            motion: m.contains(TermMode::MOUSE_MOTION),
            sgr: m.contains(TermMode::SGR_MOUSE),
            alt_screen: m.contains(TermMode::ALT_SCREEN),
        }
    }

    pub fn bracketed_paste(&self) -> bool {
        self.term.lock().mode().contains(TermMode::BRACKETED_PASTE)
    }

    pub fn app_cursor(&self) -> bool {
        self.term.lock().mode().contains(TermMode::APP_CURSOR)
    }

    /// The grid as drawn now.
    pub fn screen(&self, pal: &Palette) -> Screen {
        screen::snapshot(&*self.term.lock(), pal)
    }

    /// How long the program has printed nothing. Used to tell when typed keys have had their effect.
    pub fn idle_for(&self) -> std::time::Duration {
        self.shared.last_output.lock().unwrap().elapsed()
    }

    /// The last `n` non-empty lines of the screen and scrollback, as plain text.
    pub fn tail_text(&self, n: usize) -> String {
        let term = self.term.lock();
        let total = (term.grid().history_size() + term.grid().screen_lines()) as i32;
        let mut lines = screen::text_lines(&*term, 0, total);
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        let from = lines.len().saturating_sub(n);
        lines[from..].join("\n")
    }

    /// Run a code block in the shell. Fails if the shell has ended or another run is still going.
    pub fn run(&self, lang: Lang, code: &str) -> io::Result<u64> {
        if self.exited().is_some() {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "the shell has ended"));
        }
        if matches!(self.shell, Shell::Wsl(_)) {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "running blocks needs PowerShell or Git Bash"));
        }
        let mut slot = self.run.lock().unwrap();
        if slot.is_some() {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "a command is already running"));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (ext, body) = match lang {
            // The byte order mark makes Windows PowerShell's `-File` read the script as UTF-8.
            Lang::PowerShell => ("ps1", format!("\u{feff}{code}")),
            Lang::Bash => ("sh", code.replace("\r\n", "\n")),
            Lang::Cmd => ("cmd", format!("@echo off\r\n{}", code.replace("\r\n", "\n").replace('\n', "\r\n"))),
        };
        std::fs::write(self.dir.join(format!("run-{id}.{ext}")), body)?;
        let done = self.dir.join(format!("done-{id}"));
        let _ = std::fs::remove_file(&done);
        let line = self.typed_line(lang, id);
        *slot = Some(ActiveRun { id, command: code.to_string(), done, typed: line.clone() });
        drop(slot);
        self.write(format!("{line}\r").into_bytes());
        Ok(id)
    }

    /// The one line typed into the shell for a run.
    fn typed_line(&self, lang: Lang, id: u64) -> String {
        let ps = matches!(self.shell, Shell::PowerShell);
        match (ps, lang) {
            (true, Lang::PowerShell) | (false, Lang::Bash) => format!("ccxrun {id}"),
            (true, Lang::Bash) => match find_git_bash() {
                Some(b) => format!("ccxrun {id} '{}'", b.to_string_lossy().replace('\'', "''")),
                None => format!("ccxrun {id} bash"),
            },
            (true, Lang::Cmd) => format!("ccxrun {id} cmd"),
            (false, Lang::PowerShell) => format!("ccxrun {id} powershell.exe -NoProfile -ExecutionPolicy Bypass -File"),
            (false, Lang::Cmd) => format!("ccxrun {id} cmd //c"),
        }
    }

    pub fn running(&self) -> Option<u64> {
        self.run.lock().unwrap().as_ref().map(|r| r.id)
    }

    /// The finished run, once its exit code is written and its end marker is in the grid. Cheap enough to call
    /// from a short timer while a run is active.
    pub fn poll_run(&self) -> Option<RunReport> {
        let mut slot = self.run.lock().unwrap();
        let active = slot.as_ref()?;
        let shell_gone = self.exited().is_some();
        let code = std::fs::read_to_string(&active.done).ok().and_then(|c| c.trim().parse::<i32>().ok());
        if code.is_none() && !shell_gone {
            return None;
        }
        let output = self.read_output(active, false);
        if output.is_none() && !shell_gone {
            return None;
        }
        let active = slot.take()?;
        let output = output.unwrap_or_else(|| self.read_output(&active, true).unwrap_or_default());
        Some(RunReport { id: active.id, command: active.command, exit: Some(code.unwrap_or(-1)), output })
    }

    /// What the running command has printed so far, without ending the run.
    pub fn snapshot_run(&self) -> Option<RunReport> {
        let slot = self.run.lock().unwrap();
        let a = slot.as_ref()?;
        let output = self.read_output(a, true).unwrap_or_default();
        Some(RunReport { id: a.id, command: a.command.clone(), exit: None, output })
    }

    /// Stop tracking the run (the user chose "Don't send" or "Send output now").
    pub fn forget_run(&self) {
        *self.run.lock().unwrap() = None;
    }

    /// The run's text. With `include_cursor_line` false it is `None` until the end marker has been printed.
    fn read_output(&self, a: &ActiveRun, include_cursor_line: bool) -> Option<String> {
        let term = self.term.lock();
        let hist = term.grid().history_size() as i32;
        let cur = term.grid().cursor.point.line.0 + hist;
        // Output begins after the typed helper call. It is searched for in the whole buffer, because lines move as a
        // full scrollback drops its oldest ones.
        let mut lines = screen::text_lines(&*term, 0, cur + 1);
        let mark = marker(a.id);
        match lines.iter().position(|l| l.trim_end().ends_with(&a.typed)) {
            Some(echo) => {
                lines.drain(..=echo);
            }
            // The call itself is gone: the command cleared the screen, or printed more than the scrollback holds.
            // Everything left is its own.
            None if lines.iter().any(|l| l.contains(&mark)) || (include_cursor_line && hist as usize >= SCROLLBACK) => {}
            None => return None,
        }
        match lines.iter().position(|l| l.contains(&mark)) {
            Some(i) => {
                let cut = lines[i].find(&mark).unwrap_or(0);
                lines[i].truncate(cut);
                lines.truncate(i + 1);
            }
            None if !include_cursor_line => return None,
            None => {}
        }
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        Some(lines.join("\n"))
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.sender.send(Msg::Shutdown);
        self.job.terminate();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod hostile;
#[cfg(test)]
mod tests;
