//! Incremental markdown for the transcript: block model, parser, streaming accumulator, worker-thread highlighting.

mod block;
mod hl;
mod incremental;
mod parse;

pub use block::*;
pub use hl::{Engine, Highlighter, MAX_HIGHLIGHT_BYTES};
pub use incremental::IncrementalMd;
pub use parse::parse_blocks;
