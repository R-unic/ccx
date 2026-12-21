//! Incremental markdown for the transcript: block model, parser, streaming accumulator, worker-thread highlighting, HTML-to-markdown for previews.

mod block;
mod hl;
mod html;
mod incremental;
mod parse;
mod rich;

pub use block::*;
pub use rich::{callout, is_source_pill, parse_chips, parse_stats, CalloutKind, Stat, StatCard, Tone};
pub use html::html_to_markdown;
pub use hl::{Engine, Highlighter, MAX_HIGHLIGHT_BYTES};
pub use incremental::IncrementalMd;
pub use parse::parse_blocks;
