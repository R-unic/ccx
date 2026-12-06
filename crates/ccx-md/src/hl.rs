//! Syntax highlighting on a worker thread.
//!
//! Engine choice (measured in M2, see docs/findings/measurements.md): tree-sitter. For the same 308 KB of mixed source it
//! used 1.5 MB private working set and 0.17 s; syntect (default-fancy) used 46 MB and 1.4 s.
//!
//! Grammars load lazily on the worker the first time a language is requested, so a session with no code blocks pays
//! nothing. Results land in the block's [`HlCell`]; until then the UI shows plain text.

use crate::block::{CodeBlock, HlCell, HlRun, Token};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter as TsHighlighter};

/// Code longer than this stays plain (keeps the worker and memory bounded).
pub const MAX_HIGHLIGHT_BYTES: usize = 64 * 1024;
const CACHE_ENTRIES: usize = 256;

const NAMES: &[&str] = &[
    "keyword", "function", "function.builtin", "function.method", "type", "type.builtin", "constructor", "string",
    "string.special", "escape", "comment", "number", "constant", "constant.builtin", "variable", "variable.builtin",
    "variable.parameter", "property", "operator", "punctuation", "punctuation.bracket", "punctuation.delimiter",
    "attribute", "tag", "label", "module",
];

fn token_for(i: usize) -> Option<Token> {
    Some(match NAMES[i] {
        "keyword" => Token::Keyword,
        "function" | "function.builtin" | "function.method" | "constructor" => Token::Function,
        "type" | "type.builtin" | "module" => Token::Type,
        "string" | "string.special" | "escape" => Token::String,
        "comment" => Token::Comment,
        "number" => Token::Number,
        "constant" | "constant.builtin" => Token::Constant,
        "variable" | "variable.builtin" | "variable.parameter" => return None, // plain text reads better
        "property" | "attribute" | "label" => Token::Property,
        "operator" => Token::Operator,
        "punctuation" | "punctuation.bracket" | "punctuation.delimiter" => return None,
        "tag" => Token::Tag,
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Lang {
    Rust,
    Python,
    Js,
    Json,
    Bash,
    Toml,
}

fn lang_of(tag: &str) -> Option<Lang> {
    Some(match tag.to_ascii_lowercase().as_str() {
        "rust" | "rs" => Lang::Rust,
        "python" | "py" | "python3" => Lang::Python,
        "javascript" | "js" | "jsx" | "mjs" | "typescript" | "ts" | "tsx" => Lang::Js,
        "json" | "jsonc" => Lang::Json,
        "bash" | "sh" | "shell" | "zsh" | "console" => Lang::Bash,
        "toml" => Lang::Toml,
        _ => return None,
    })
}

fn make_config(l: Lang) -> Option<HighlightConfiguration> {
    let mut c = match l {
        Lang::Rust => HighlightConfiguration::new(tree_sitter_rust::LANGUAGE.into(), "rust", tree_sitter_rust::HIGHLIGHTS_QUERY, tree_sitter_rust::INJECTIONS_QUERY, ""),
        Lang::Python => HighlightConfiguration::new(tree_sitter_python::LANGUAGE.into(), "python", tree_sitter_python::HIGHLIGHTS_QUERY, "", ""),
        Lang::Js => HighlightConfiguration::new(
            tree_sitter_javascript::LANGUAGE.into(),
            "javascript",
            tree_sitter_javascript::HIGHLIGHT_QUERY,
            tree_sitter_javascript::INJECTIONS_QUERY,
            tree_sitter_javascript::LOCALS_QUERY,
        ),
        Lang::Json => HighlightConfiguration::new(tree_sitter_json::LANGUAGE.into(), "json", tree_sitter_json::HIGHLIGHTS_QUERY, "", ""),
        Lang::Bash => HighlightConfiguration::new(tree_sitter_bash::LANGUAGE.into(), "bash", tree_sitter_bash::HIGHLIGHT_QUERY, "", ""),
        Lang::Toml => HighlightConfiguration::new(tree_sitter_toml_ng::LANGUAGE.into(), "toml", tree_sitter_toml_ng::HIGHLIGHTS_QUERY, "", ""),
    }
    .ok()?;
    c.configure(NAMES);
    Some(c)
}

/// Synchronous highlight, used by the worker and by tests.
pub struct Engine {
    configs: HashMap<Lang, Option<HighlightConfiguration>>,
    ts: TsHighlighter,
}

impl Default for Engine {
    fn default() -> Self {
        Self { configs: HashMap::new(), ts: TsHighlighter::new() }
    }
}

impl Engine {
    pub fn supports(lang: &str) -> bool {
        lang_of(lang).is_some()
    }

    pub fn highlight(&mut self, lang: &str, text: &str) -> Option<Vec<HlRun>> {
        let l = lang_of(lang)?;
        let cfg = self.configs.entry(l).or_insert_with(|| make_config(l)).as_ref()?;
        let events = self.ts.highlight(cfg, text.as_bytes(), None, |_| None).ok()?;
        let mut stack: Vec<usize> = Vec::new();
        let mut out: Vec<HlRun> = Vec::new();
        for ev in events {
            match ev.ok()? {
                HighlightEvent::HighlightStart(h) => stack.push(h.0),
                HighlightEvent::HighlightEnd => {
                    stack.pop();
                }
                HighlightEvent::Source { start, end } => {
                    // innermost mapped token wins
                    if let Some(tok) = stack.iter().rev().find_map(|&i| token_for(i)) {
                        match out.last_mut() {
                            Some(last) if last.token == tok && last.end as usize == start => last.end = end as u32,
                            _ => out.push(HlRun { start: start as u32, end: end as u32, token: tok }),
                        }
                    }
                }
            }
        }
        Some(out)
    }
}

struct Job {
    lang: String,
    text: String,
    cell: Arc<HlCell>,
}

/// Handle to the highlight worker. Cheap to clone; the worker exits when the last handle drops.
#[derive(Clone)]
pub struct Highlighter {
    tx: Sender<Job>,
}

impl Highlighter {
    /// `on_done` runs on the worker after results are stored (use it to wake the UI).
    pub fn spawn(on_done: impl Fn() + Send + Sync + 'static) -> Self {
        let (tx, rx) = channel::<Job>();
        std::thread::Builder::new()
            .name("ccx-highlight".into())
            .spawn(move || {
                let mut engine = Engine::default();
                let mut cache: HashMap<u64, Arc<[HlRun]>> = HashMap::new();
                let mut order: VecDeque<u64> = VecDeque::new();
                while let Ok(job) = rx.recv() {
                    let key = hash(&job.lang, &job.text);
                    let runs = match cache.get(&key) {
                        Some(r) => Some(r.clone()),
                        None => engine.highlight(&job.lang, &job.text).map(|v| {
                            let r: Arc<[HlRun]> = v.into();
                            cache.insert(key, r.clone());
                            order.push_back(key);
                            if order.len() > CACHE_ENTRIES {
                                if let Some(old) = order.pop_front() {
                                    cache.remove(&old);
                                }
                            }
                            r
                        }),
                    };
                    if let Some(r) = runs {
                        job.cell.set(r);
                        on_done();
                    }
                }
            })
            .expect("spawn highlight thread");
        Self { tx }
    }

    pub fn request(&self, code: &CodeBlock) {
        let Some(lang) = code.lang.as_deref() else { return };
        if code.text.len() > MAX_HIGHLIGHT_BYTES || !Engine::supports(lang) {
            return;
        }
        let _ = self.tx.send(Job { lang: lang.to_owned(), text: code.text.clone(), cell: code.hl.clone() });
    }
}

fn hash(lang: &str, text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    lang.hash(&mut h);
    text.hash(&mut h);
    h.finish()
}
