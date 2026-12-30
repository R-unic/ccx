//! File paths in the transcript are links: find them in a piece of text, check that they exist, and open them in an
//! editor (never by running them). A path is only a link when the file or folder is really there, looked up from the
//! session's folder, its repository root, or the files the session's tools have touched. Network shares are never
//! looked up (a path in a reply must not make this machine sign in to someone's server).

use crate::theme;
use gpui::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Marks a link address as a file: `ccx-file:<line>:<column>:<path>`, zero for "none".
const SCHEME: &str = "ccx-file:";

/// Longest text searched for paths; a longer one (a huge tool output) has no links.
const MAX_TEXT: usize = 200_000;
/// Most links in one piece of text.
const MAX_LINKS: usize = 300;
/// Most look-ups on disk for one piece of text.
const MAX_LOOKUPS: usize = 600;
/// Longest path looked up.
const MAX_PATH: usize = 400;
/// Most words a path with spaces may run over (`C:\Users\A B\My Files\x.txt`).
const MAX_SPACED_WORDS: usize = 8;
/// How long "it is there" and "it is not" are believed. The short one lets a file made a moment later become a link.
const FOUND_FOR: Duration = Duration::from_secs(30);
const MISSING_FOR: Duration = Duration::from_secs(3);

/// Opened by the system's own viewer, editor or not.
const DOCUMENTS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "pdf", "docx", "xlsx", "pptx", "mp3", "mp4", "wav", "webm", "mov"];
/// Without an editor these are still safe to hand to the system: opening them runs nothing. Everything else is only
/// shown in Explorer, because "open" runs a script or program.
const PLAIN: &[&str] = &["txt", "md", "log", "csv", "tsv", "json", "toml", "yaml", "yml", "ini"];

pub type Links = Vec<(Range<usize>, SharedString)>;

#[derive(Default)]
struct Context {
    cwd: PathBuf,
    /// The nearest folder at or above `cwd` that holds `.git`.
    root: Option<PathBuf>,
    /// Files the session's tools have named, for bare names such as `md_view.rs`.
    known: Rc<Vec<PathBuf>>,
    /// What each path turned out to be: `Some(is_dir)`, or `None` for "not there".
    stats: HashMap<PathBuf, (Instant, Option<bool>)>,
    texts: HashMap<u64, (Instant, Rc<Links>)>,
}

thread_local! {
    static CONTEXT: RefCell<Context> = RefCell::default();
}

/// The `editor` setting: a program name or path, empty for "find one".
static EDITOR: Mutex<String> = Mutex::new(String::new());
/// The editor found for the current setting.
static FOUND: Mutex<Option<(String, Option<PathBuf>)>> = Mutex::new(None);

pub fn set_editor(name: &str) {
    if let Ok(mut e) = EDITOR.lock() {
        name.trim().clone_into(&mut e);
    }
}

/// The folder relative paths start from and the files already seen. Called on every frame; cheap when unchanged.
pub fn set_context(cwd: &Path, known: &Rc<Vec<PathBuf>>) {
    CONTEXT.with(|c| {
        let mut c = c.borrow_mut();
        if c.cwd == cwd && Rc::ptr_eq(&c.known, known) {
            return;
        }
        if c.cwd != cwd {
            c.cwd = cwd.to_owned();
            c.root = cwd.ancestors().find(|a| a.join(".git").exists()).map(Path::to_owned);
            c.stats.clear();
        }
        c.known = known.clone();
        c.texts.clear();
    });
}

/// The paths in `text`, as byte ranges with the address to open.
pub fn find(text: &str) -> Rc<Links> {
    if text.len() > MAX_TEXT {
        return Rc::default();
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    let key = h.finish();
    CONTEXT.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((at, links)) = c.texts.get(&key) {
            if at.elapsed() < MISSING_FOR {
                return links.clone();
            }
        }
        let links = Rc::new(scan(text, &mut c));
        if c.texts.len() >= 512 {
            c.texts.clear();
        }
        c.texts.insert(key, (Instant::now(), links.clone()));
        links
    })
}

/// The address for `text` when all of it is one path (a code span, a tool's `file_path`). Spaces are allowed.
pub fn whole(text: &str) -> Option<SharedString> {
    let t = text.trim();
    let (path, line, column, _) = split_position(t.strip_prefix('@').unwrap_or(t))?;
    CONTEXT.with(|c| resolve(&path, &mut c.borrow_mut(), &mut 0).map(|p| address(&p, line, column)))
}

/// The address for the destination of a markdown link that is not a web address.
pub fn link_destination(url: &str) -> Option<SharedString> {
    if url.starts_with('#') {
        return None;
    }
    let decoded = percent_decode(url);
    let t = decoded.strip_prefix("file:///").or_else(|| decoded.strip_prefix("file://")).unwrap_or(&decoded);
    // `file:///home/me` loses its root with the slashes.
    let rooted;
    let t = if decoded.starts_with("file:///") && t.as_bytes().get(1) != Some(&b':') {
        rooted = format!("/{t}");
        &rooted
    } else {
        t
    };
    whole(t)
}

fn address(path: &Path, line: u32, column: u32) -> SharedString {
    format!("{SCHEME}{line}:{column}:{}", path.display()).into()
}

/// `(line, column, path)` of a file address; `None` for any other link.
fn parse_address(a: &str) -> Option<(u32, u32, PathBuf)> {
    let mut parts = a.strip_prefix(SCHEME)?.splitn(3, ':');
    let line = parts.next()?.parse().ok()?;
    let column = parts.next()?.parse().ok()?;
    Some((line, column, PathBuf::from(parts.next()?)))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Splits `path:12:5`, `path:12-20`, `path#L12` and `path(12,5)` into the path, line, column (zero: none) and how many
/// bytes of `t` the link covers. Whatever follows the position (`:12:let x`) is not part of it.
fn split_position(t: &str) -> Option<(String, u32, u32, usize)> {
    fn number(s: &str) -> (u32, usize) {
        let n = s.bytes().take_while(u8::is_ascii_digit).count();
        (s[..n].parse().unwrap_or(0), n)
    }
    // The drive's own colon is not a separator.
    let b = t.as_bytes();
    let skip = if b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' { 2 } else { 0 };
    let (mut line, mut column) = (0, 0);
    let (path, used) = if let Some(i) = t[skip..].find(':').map(|i| i + skip) {
        let mut used = i;
        let (l, n) = number(&t[i + 1..]);
        if n > 0 {
            line = l;
            used = i + 1 + n;
            if let Some(rest) = t[used..].strip_prefix(':') {
                let (c, n) = number(rest);
                if n > 0 {
                    column = c;
                    used += 1 + n;
                }
            }
            if let Some(rest) = t[used..].strip_prefix('-') {
                let n = number(rest).1;
                if n > 0 {
                    used += 1 + n;
                }
            }
        }
        (&t[..i], used)
    } else if let Some(i) = t.find("#L") {
        let (l, n) = number(&t[i + 2..]);
        line = l;
        (&t[..i], if n > 0 { t.len() } else { i })
    } else if let Some((i, inside)) = t.strip_suffix(')').and_then(|s| s.rfind('(').map(|i| (i, &s[i + 1..]))) {
        let (l, c) = inside.split_once(',').unwrap_or((inside, ""));
        match (l.trim().parse(), c.trim()) {
            (Ok(l), c) if c.is_empty() || c.parse::<u32>().is_ok() => {
                line = l;
                column = c.parse().unwrap_or(0);
                (&t[..i], t.len())
            }
            _ => (t, t.len()),
        }
    } else {
        (t, t.len())
    };
    (!path.is_empty()).then(|| (path.to_owned(), line, column, used))
}

/// Worth looking up: it has a folder separator or looks like `name.ext`.
fn looks_like_path(p: &str) -> bool {
    if p.len() > MAX_PATH || p.contains(['<', '>', '"', '|', '?', '*']) || p.chars().any(char::is_control) || p.contains("://") {
        return false;
    }
    if !p.chars().any(char::is_alphanumeric) {
        return false;
    }
    if p.contains(['/', '\\']) {
        return true;
    }
    p.rsplit_once('.').is_some_and(|(_, e)| !e.is_empty() && e.len() <= 10 && e.bytes().all(|b| b.is_ascii_alphanumeric()) && e.bytes().any(|b| b.is_ascii_alphabetic()))
}

/// The absolute places `p` could mean, best first. Nothing here touches the disk.
fn places(p: &str, c: &Context) -> Vec<PathBuf> {
    let b = p.as_bytes();
    let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\');
    // JSON writes `C:\\Users\\me`.
    let p: std::borrow::Cow<str> = if drive && p.contains("\\\\") { p.replace("\\\\", "\\").into() } else { p.into() };
    // A share or device path, or any other colon (a stream, a label, `C:file`).
    if p.starts_with("\\\\") || p.starts_with("//") || p[if drive { 2 } else { 0 }..].contains(':') {
        return Vec::new();
    }
    let windows = |s: &str| PathBuf::from(s.replace('/', "\\"));
    if drive {
        return vec![windows(&p)];
    }
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        return std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(windows(rest))).into_iter().collect();
    }
    let distro = ccx_proc::wsl::distro_of(&c.cwd);
    if p.starts_with('/') {
        // `/mnt/c/…` (WSL) and `/c/…` (Git Bash) name a Windows drive.
        let tail = p.strip_prefix("/mnt/").or_else(|| distro.is_none().then(|| &p[1..]));
        if let Some(t) = tail {
            let mut chars = t.chars();
            if let (Some(d), Some('/')) = (chars.next().filter(char::is_ascii_alphabetic), chars.next()) {
                return vec![windows(&format!("{}:/{}", d.to_ascii_uppercase(), &t[2..]))];
            }
        }
        return distro.map(|d| PathBuf::from(ccx_proc::wsl::to_unc(&d, &p))).into_iter().collect();
    }
    if p.starts_with('\\') {
        return Vec::new();
    }
    let rel = windows(p.strip_prefix("./").or_else(|| p.strip_prefix(".\\")).unwrap_or(&p));
    let mut out = Vec::new();
    if !c.cwd.as_os_str().is_empty() {
        out.push(c.cwd.join(&rel));
    }
    if let Some(root) = c.root.as_ref().filter(|r| **r != c.cwd) {
        out.push(root.join(&rel));
    }
    // One of the files the session used, when exactly one ends this way.
    let tail = format!("\\{}", rel.to_string_lossy().to_lowercase());
    let mut hits = c.known.iter().filter(|k| k.to_string_lossy().replace('/', "\\").to_lowercase().ends_with(&tail));
    if let Some(first) = hits.next() {
        let same = |k: &PathBuf| k.to_string_lossy().replace('/', "\\").eq_ignore_ascii_case(&first.to_string_lossy().replace('/', "\\"));
        if hits.all(same) {
            // A tool may have named it inside the distro, or relative to the folder.
            let k = first.to_string_lossy();
            match &distro {
                Some(d) if k.starts_with('/') => out.push(PathBuf::from(ccx_proc::wsl::to_unc(d, &k))),
                _ if first.is_absolute() => out.push(windows(&k)),
                _ => {}
            }
        }
    }
    out
}

/// The first of `places` that exists. A folder only counts when the text had a separator, so plain words that happen to
/// name one stay plain.
fn resolve(p: &str, c: &mut Context, lookups: &mut usize) -> Option<PathBuf> {
    if !looks_like_path(p) {
        return None;
    }
    let name = p.trim_end_matches(['/', '\\']);
    if name.is_empty() || matches!(name, "." | "..") {
        return None;
    }
    for place in places(p, c) {
        let found = match c.stats.get(&place) {
            Some((at, found)) if at.elapsed() < if found.is_some() { FOUND_FOR } else { MISSING_FOR } => *found,
            _ => {
                if *lookups >= MAX_LOOKUPS {
                    return None;
                }
                *lookups += 1;
                let found = std::fs::metadata(&place).ok().filter(|m| m.is_file() || m.is_dir()).map(|m| m.is_dir());
                if c.stats.len() >= 4096 {
                    c.stats.clear();
                }
                c.stats.insert(place.clone(), (Instant::now(), found));
                found
            }
        };
        match found {
            Some(false) => return Some(place),
            Some(true) if p.contains(['/', '\\']) => return Some(place),
            _ => {}
        }
    }
    None
}

/// The words of `text`: everything between spaces and quotes. Prose is drawn with curly quotes and `…`
/// (`ccx_md`'s smart punctuation), which end a word like the typed ones.
fn words(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, ch) in text.char_indices() {
        if ch.is_whitespace() || matches!(ch, '"' | '\'' | '`' | '<' | '>' | '|' | '“' | '”' | '‘' | '’' | '…') {
            if let Some(s) = start.take() {
                out.push(s..i);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    out.extend(start.map(|s| s..text.len()));
    out
}

/// `r` without the punctuation around a path: opening brackets, `@`, `--flag=`, closing brackets that have no partner,
/// and the end of a sentence.
fn trimmed(text: &str, r: Range<usize>) -> Range<usize> {
    let (mut s, mut e) = (r.start, r.end);
    while s < e && matches!(text.as_bytes()[s], b'(' | b'[' | b'{' | b'*' | b'@' | b',') {
        s += 1;
    }
    if let Some(i) = text[s..e].find('=') {
        if !text[s..s + i].contains(['/', '\\', '.']) {
            s += i + 1;
        }
    }
    while s < e {
        let w = &text[s..e];
        let unpaired = |open: char, close: char| w.ends_with(close) && w.matches(close).count() > w.matches(open).count();
        if w.ends_with(['.', ',', ';', ':', '!', '?', '*']) || unpaired('(', ')') || unpaired('[', ']') || unpaired('{', '}') {
            e -= 1;
        } else {
            break;
        }
    }
    s..e
}

/// The link for the span `r` of `text`, if it names something that exists.
fn link(text: &str, r: Range<usize>, c: &mut Context, lookups: &mut usize) -> Option<(Range<usize>, SharedString)> {
    let r = trimmed(text, r);
    let (path, line, column, used) = split_position(&text[r.clone()])?;
    let found = resolve(&path, c, lookups)?;
    Some((r.start..r.start + used, address(&found, line, column)))
}

fn scan(text: &str, c: &mut Context) -> Links {
    let words = words(text);
    let mut out = Links::new();
    let mut lookups = 0;
    let mut i = 0;
    while i < words.len() && out.len() < MAX_LINKS && lookups < MAX_LOOKUPS {
        let first = trimmed(text, words[i].clone());
        let w = &text[first.clone()];
        let b = w.as_bytes();
        // Only an absolute path is tried with spaces in it: a relative one would swallow the prose after it.
        let absolute = (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\')) || (b.len() > 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/');
        if absolute {
            let mut last = i;
            while last + 1 < words.len() && last - i < MAX_SPACED_WORDS && text[words[last].end..words[last + 1].start].bytes().all(|b| b == b' ') {
                last += 1;
            }
            // The longest run that exists wins.
            if let Some((end, found)) = (i..=last).rev().find_map(|end| link(text, first.start..words[end].end, c, &mut lookups).map(|f| (end, f))) {
                out.push(found);
                i = end + 1;
                continue;
            }
        } else if let Some(found) = link(text, words[i].clone(), c, &mut lookups) {
            out.push(found);
        }
        i += 1;
    }
    out
}

// --- opening ---

#[derive(Debug, PartialEq, Eq)]
enum Action {
    /// Run the editor with these arguments.
    Editor(PathBuf, Vec<String>),
    /// The system's default app (folders open in Explorer).
    System,
    /// Show it selected in Explorer.
    Reveal,
}

fn plan(path: &Path, is_dir: bool, line: u32, column: u32, editor: Option<&Path>, reveal: bool) -> Action {
    if reveal {
        return Action::Reveal;
    }
    if is_dir {
        return Action::System;
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if DOCUMENTS.contains(&ext.as_str()) {
        return Action::System;
    }
    match editor {
        Some(e) => Action::Editor(e.to_owned(), editor_args(e, path, line, column)),
        None if PLAIN.contains(&ext.as_str()) => Action::System,
        None => Action::Reveal,
    }
}

/// How each family of editors is told which line to show.
fn editor_args(editor: &Path, path: &Path, line: u32, column: u32) -> Vec<String> {
    let name = editor.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    let file = path.display().to_string();
    let at = match (line, column) {
        (0, _) => file.clone(),
        (l, 0) => format!("{file}:{l}"),
        (l, c) => format!("{file}:{l}:{c}"),
    };
    if ["code", "cursor", "windsurf", "codium"].iter().any(|n| name.contains(n)) {
        vec!["-g".into(), at]
    } else if ["rider", "idea", "clion", "pycharm", "webstorm", "rustrover", "goland", "phpstorm", "rubymine"].iter().any(|n| name.starts_with(n)) {
        let mut a = Vec::new();
        if line > 0 {
            a.extend(["--line".into(), line.to_string()]);
            if column > 0 {
                a.extend(["--column".into(), column.to_string()]);
            }
        }
        a.push(file);
        a
    } else if name.starts_with("notepad++") && line > 0 {
        vec![format!("-n{line}"), file]
    } else if matches!(name.as_str(), "subl" | "sublime_text" | "zed") {
        vec![at]
    } else {
        vec![file]
    }
}

/// VS Code and its relatives, by command name and program name.
const EDITORS: [(&str, &str); 5] = [("code", "Code.exe"), ("code-insiders", "Code - Insiders.exe"), ("cursor", "Cursor.exe"), ("windsurf", "Windsurf.exe"), ("codium", "VSCodium.exe")];

/// The program behind a `bin\code.cmd`-style launcher, so no `cmd.exe` sits between ccx and the editor.
fn behind_launcher(found: PathBuf) -> PathBuf {
    let stem = found.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    let is_script = found.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    match EDITORS.iter().find(|(cmd, _)| is_script && *cmd == stem) {
        Some((_, exe)) => found.ancestors().skip(1).take(5).map(|a| a.join(exe)).find(|p| p.is_file()).unwrap_or(found),
        None => found,
    }
}

fn detect(setting: &str) -> Option<PathBuf> {
    if !setting.is_empty() {
        return ccx_proc::resolve_program(setting).map(behind_launcher);
    }
    if let Some(found) = EDITORS.iter().find_map(|(cmd, _)| ccx_proc::resolve_program(cmd)) {
        return Some(behind_launcher(found));
    }
    // Installed without "Add to PATH".
    let dirs = [std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs")), std::env::var_os("ProgramFiles").map(PathBuf::from)];
    let installs = [("Microsoft VS Code", "Code.exe"), ("Microsoft VS Code Insiders", "Code - Insiders.exe"), ("cursor", "Cursor.exe")];
    dirs.into_iter().flatten().flat_map(|d| installs.map(|(f, exe)| d.join(f).join(exe))).find(|p| p.is_file())
}

fn editor() -> Option<PathBuf> {
    let setting = EDITOR.lock().ok()?.clone();
    let mut found = FOUND.lock().ok()?;
    match &*found {
        Some((s, e)) if *s == setting => e.clone(),
        _ => {
            let e = detect(&setting);
            *found = Some((setting, e.clone()));
            e
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Tests record what a click asked for; nothing is started.
    pub static OPENED: RefCell<Vec<(String, bool)>> = const { RefCell::new(Vec::new()) };
}

/// Opens a link if it is a file; false for any other address. `reveal` (Ctrl+click) shows it in Explorer instead.
pub fn open(link: &str, reveal: bool, cx: &mut App) -> bool {
    let Some((line, column, path)) = parse_address(link) else { return false };
    #[cfg(test)]
    OPENED.with(|o| o.borrow_mut().push((path.display().to_string(), reveal)));
    if !cfg!(test) {
        run(plan(&path, path.is_dir(), line, column, editor().as_deref(), reveal), &path, cx);
    }
    true
}

fn run(action: Action, path: &Path, cx: &mut App) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let shown = match action {
        Action::System => {
            cx.open_with_system(path);
            return;
        }
        Action::Editor(program, args) => {
            let mut c = std::process::Command::new(&program);
            // An Electron editor started with this set would run as plain Node.
            c.args(args).env_remove("ELECTRON_RUN_AS_NODE").creation_flags(CREATE_NO_WINDOW);
            c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            c.spawn().map(drop).or_else(|e| {
                ccx_log::warn!("could not start {}: {e}", program.display());
                ccx_tray::files::reveal(path)
            })
        }
        Action::Reveal => ccx_tray::files::reveal(path),
    };
    if let Err(e) = shown {
        ccx_log::warn!("could not show {}: {e}", path.display());
    }
}

/// The colour runs that make `links` read as links in prose.
pub fn colored(links: &[(Range<usize>, SharedString)]) -> Vec<(Range<usize>, HighlightStyle)> {
    links.iter().map(|(r, _)| (r.clone(), HighlightStyle { color: Some(theme::link()), ..Default::default() })).collect()
}

// --- text that is not selectable ---

fn underlined(links: &[(Range<usize>, SharedString)]) -> Vec<(Range<usize>, HighlightStyle)> {
    let line = UnderlineStyle { thickness: crate::ui::px(1.), color: Some(theme::link().opacity(0.55)), wavy: false };
    links.iter().map(|(r, _)| (r.clone(), HighlightStyle { underline: Some(line), ..Default::default() })).collect()
}

/// `text` with its colour runs, the paths in it underlined and clickable. `id` must be unique on screen.
pub fn text(id: impl Into<ElementId>, text: SharedString, colors: Vec<(Range<usize>, HighlightStyle)>) -> AnyElement {
    let links = find(&text);
    if links.is_empty() {
        return StyledText::new(text).with_highlights(colors).into_any_element();
    }
    let styled = StyledText::new(text).with_highlights(combine_highlights(colors, underlined(&links)).collect::<Vec<_>>());
    let ranges = links.iter().map(|(r, _)| r.clone()).collect();
    InteractiveText::new(id, styled)
        .on_click(ranges, move |i, w, cx| {
            cx.stop_propagation();
            open(&links[i].1, w.modifiers().control, cx);
        })
        .into_any_element()
}

/// `child` as one clickable link when `path` exists, else just `child`. A click does not reach what is around it.
pub fn whole_link(id: impl Into<ElementId>, path: &str, child: impl IntoElement) -> AnyElement {
    let Some(link) = whole(path) else { return child.into_any_element() };
    div()
        .id(id)
        .min_w_0()
        .cursor_pointer()
        .hover(|s| s.underline().text_color(theme::link()))
        .child(child)
        .on_click(move |_, w, cx| {
            cx.stop_propagation();
            open(&link, w.modifiers().control, cx);
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in gpui's own `test` macro.
    use super::{behind_launcher, editor_args, find, link_destination, parse_address, plan, set_context, split_position, whole, Action, OPENED};
    use gpui::{div, point, px, Context, IntoElement, Modifiers, ParentElement, Render, Styled, TestAppContext, Window};
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    struct Reply(&'static str);

    impl Render for Reply {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let blocks = ccx_md::parse_blocks(self.0);
            div().w(px(600.)).children(blocks.iter().map(|b| crate::md_view::render_one(b, 3)))
        }
    }

    /// Prose, a code span, a markdown link and a code block each open the file; Ctrl asks for Explorer.
    #[gpui::test]
    fn clicking_a_path_in_a_reply_opens_it(cx: &mut TestAppContext) {
        let (_d, root) = project(&[]);
        let expected = root.join("src\\a.rs").display().to_string();
        for reply in ["src/a.rs holds it", "`src/a.rs:3` holds it", "[the file](src/a.rs) holds it", "```\nsrc/a.rs\n```"] {
            OPENED.with(|o| o.borrow_mut().clear());
            let (_, cx) = cx.add_window_view(|_, _| Reply(reply));
            cx.run_until_parked();
            // A code block has a title bar above its text.
            let ys: &[f32] = if reply.starts_with("```") { &[30., 35., 40., 45., 50.] } else { &[8.] };
            let x = if reply.starts_with("```") { 24. } else { 10. };
            for y in ys {
                cx.simulate_click(point(px(x), px(*y)), Modifiers::default());
                if !OPENED.with(|o| o.borrow().is_empty()) {
                    cx.simulate_click(point(px(x), px(*y)), Modifiers { control: true, ..Default::default() });
                    break;
                }
            }
            assert_eq!(OPENED.with(|o| o.borrow().clone()), vec![(expected.clone(), false), (expected.clone(), true)], "{reply}");
        }
    }

    /// A folder with `src/a.rs`, `docs/note.md` and `My Files/b.txt`, set as the session's.
    fn project(known: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().to_owned();
        for f in ["src/a.rs", "docs/note.md", "My Files/b.txt", "deep/er/only.rs"] {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        }
        set_context(&root, &Rc::new(known.iter().map(|k| root.join(k)).collect()));
        (d, root)
    }

    /// `(linked text, file name, line, column)` of every link.
    fn linked(text: &str) -> Vec<(String, String, u32, u32)> {
        find(text)
            .iter()
            .map(|(r, a)| {
                let (line, column, path) = parse_address(a).unwrap();
                (text[r.clone()].to_owned(), path.file_name().unwrap().to_string_lossy().into_owned(), line, column)
            })
            .collect()
    }

    fn one(text: &str, shown: &str, file: &str, line: u32, column: u32) {
        assert_eq!(linked(text), vec![(shown.to_owned(), file.to_owned(), line, column)], "{text}");
    }

    #[test]
    fn paths_are_found_with_their_positions_and_without_the_punctuation() {
        let _d = project(&[]);
        one("see src/a.rs.", "src/a.rs", "a.rs", 0, 0);
        one("(src\\a.rs:12)", "src\\a.rs:12", "a.rs", 12, 0);
        one("src/a.rs:12:5: error", "src/a.rs:12:5", "a.rs", 12, 5);
        one("src/a.rs:12-20,", "src/a.rs:12-20", "a.rs", 12, 0);
        one("src/a.rs:7:let x = 1;", "src/a.rs:7", "a.rs", 7, 0);
        one("src/a.rs#L3-L9", "src/a.rs#L3-L9", "a.rs", 3, 0);
        one("src/a.rs(4,2): bad", "src/a.rs(4,2)", "a.rs", 4, 2);
        one("@docs/note.md", "docs/note.md", "note.md", 0, 0);
        one("**docs/note.md**", "docs/note.md", "note.md", 0, 0);
        one("--out=docs/note.md", "docs/note.md", "note.md", 0, 0);
        one("in ./src/ now", "./src/", "src", 0, 0);
        one("“src/a.rs” holds it", "src/a.rs", "a.rs", 0, 0);
        one("‘src/a.rs:3’ holds it", "src/a.rs:3", "a.rs", 3, 0);
        one("see src/a.rs… next", "src/a.rs", "a.rs", 0, 0);
    }

    /// An aligned table cell is drawn and clicked in the same place.
    #[gpui::test]
    fn a_path_in_a_right_aligned_table_cell_is_clicked_where_it_is_drawn(cx: &mut TestAppContext) {
        let (_d, _) = project(&[]);
        OPENED.with(|o| o.borrow_mut().clear());
        let (_, cx) = cx.add_window_view(|_, _| Reply("| a | file |\n|--:|--:|\n| x | src/a.rs |"));
        cx.run_until_parked();
        // Where the path would be if it were on the left of its column, then at the column's right edge.
        for x in [315., 580.] {
            for y in (30..60).step_by(4) {
                cx.simulate_click(point(px(x), px(y as f32)), Modifiers::default());
            }
            assert_eq!(OPENED.with(|o| !o.borrow().is_empty()), x > 400., "at x = {x}");
        }
    }

    #[test]
    fn what_is_not_there_or_not_a_path_stays_plain() {
        let _d = project(&[]);
        for t in ["src/missing.rs", "and/or", "e.g. v1.2", "https://example.com/src/a.rs", "docs", "/help", "\\\\server\\share\\x.txt", "//server/share/x.txt", "label:src/a.rs", "*.rs"] {
            assert!(linked(t).is_empty(), "{t}: {:?}", linked(t));
        }
    }

    #[test]
    fn absolute_paths_may_hold_spaces_and_come_in_several_spellings() {
        let (_d, root) = project(&[]);
        let windows = root.join("My Files").join("b.txt").display().to_string();
        one(&format!("open {windows} and look"), &windows, "b.txt", 0, 0);
        one(&format!("\"{windows}:2\""), &format!("{windows}:2"), "b.txt", 2, 0);
        let forward = windows.replace('\\', "/");
        one(&forward, &forward, "b.txt", 0, 0);
        let json = format!("{{\"file_path\": \"{}\"}}", windows.replace('\\', "\\\\"));
        assert_eq!(linked(&json).len(), 1, "{json}");
        let bash = format!("/{}{}", forward[..1].to_ascii_lowercase(), &forward[2..]);
        one(&bash, &bash, "b.txt", 0, 0);
    }

    #[test]
    fn a_bare_name_means_the_one_file_the_session_used() {
        let (_d, _) = project(&["deep/er/only.rs"]);
        one("change only.rs:3 please", "only.rs:3", "only.rs", 3, 0);
        one("er/only.rs", "er/only.rs", "only.rs", 0, 0);
        assert!(linked("nly.rs").is_empty(), "a whole name, not its end");
        let (_d, root) = project(&[]);
        std::fs::create_dir_all(root.join("other")).unwrap();
        std::fs::write(root.join("other/only.rs"), "x").unwrap();
        set_context(&root, &Rc::new(vec![root.join("deep/er/only.rs"), root.join("other/only.rs")]));
        assert!(linked("only.rs").is_empty(), "two files of that name: no guess");
    }

    #[test]
    fn code_spans_and_markdown_destinations_are_whole_paths() {
        let (_d, root) = project(&[]);
        assert!(whole("My Files/b.txt").is_some());
        assert!(whole("cargo test src/a.rs").is_none());
        for url in ["src/a.rs:4", "My%20Files/b.txt", &format!("file:///{}", root.join("src/a.rs").display())] {
            assert!(link_destination(url).is_some(), "{url}");
        }
        for url in ["#heading", "javascript:alert(1)", "file://server/share/x", "vscode://file/x"] {
            assert!(link_destination(url).is_none(), "{url}");
        }
    }

    #[test]
    fn positions_split_off_the_path() {
        assert_eq!(split_position("C:\\a.rs:3"), Some(("C:\\a.rs".into(), 3, 0, 9)));
        assert_eq!(split_position("C:\\a (x86)\\b"), Some(("C:\\a (x86)\\b".into(), 0, 0, 12)));
        assert_eq!(split_position("a.rs:x"), Some(("a.rs".into(), 0, 0, 4)));
        assert_eq!(split_position(":3"), None);
    }

    /// Opening must never run the file: with no editor, a script is only shown.
    #[test]
    fn a_click_never_runs_the_file() {
        let code = Path::new("C:\\v\\Code.exe");
        for script in ["a.ps1", "a.bat", "a.js", "a.py", "a.exe", "a.lnk", "a.html", "Makefile"] {
            assert_eq!(plan(Path::new(script), false, 0, 0, None, false), Action::Reveal, "{script}");
            assert!(matches!(plan(Path::new(script), false, 0, 0, Some(code), false), Action::Editor(..)), "{script}");
        }
        assert_eq!(plan(Path::new("a.PNG"), false, 0, 0, Some(code), false), Action::System);
        assert_eq!(plan(Path::new("a.md"), false, 0, 0, None, false), Action::System);
        assert_eq!(plan(Path::new("dir"), true, 0, 0, Some(code), false), Action::System);
        assert_eq!(plan(Path::new("a.rs"), false, 0, 0, Some(code), true), Action::Reveal);
    }

    #[test]
    fn each_editor_gets_the_line_its_own_way() {
        let args = |e: &str| editor_args(Path::new(e), Path::new("C:\\a b.rs"), 3, 2);
        assert_eq!(args("C:\\v\\Code - Insiders.exe"), ["-g", "C:\\a b.rs:3:2"]);
        assert_eq!(args("rider64.exe"), ["--line", "3", "--column", "2", "C:\\a b.rs"]);
        assert_eq!(args("notepad++.exe"), ["-n3", "C:\\a b.rs"]);
        assert_eq!(args("notepad.exe"), ["C:\\a b.rs"]);
    }

    #[test]
    fn a_launcher_script_gives_way_to_its_program() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("bin")).unwrap();
        std::fs::write(d.path().join("Code.exe"), "").unwrap();
        assert_eq!(behind_launcher(d.path().join("bin\\code.cmd")), d.path().join("Code.exe"));
        assert_eq!(behind_launcher(d.path().join("bin\\other.cmd")), d.path().join("bin\\other.cmd"));
    }
}
