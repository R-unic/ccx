//! M5: account management through `cswap` (https://github.com/realiti4/claude-swap).
//!
//! Hard rules (see docs/00-milestones.md): this crate never reads credential files or tokens, never calls
//! `list --token-status`, and only runs the cswap subcommands listed in [`Cswap`]. `switch` and `auto` change the
//! owner's real accounts, so callers must confirm with the user first; tests use `tools/mock-cswap`.
//! Account emails are shown in the UI but never written to logs (accounts are logged by number).

mod auto;
mod model;
mod run;

pub use auto::{AutoEvent, AutoKind, AutoMsg, AutoOptions, AutoRun, Strategy};
pub use model::{parse_list, parse_status, Account, AccountList, UsageWindow, STALE_AFTER_SECS};
pub use run::{Cswap, Output, Target};
