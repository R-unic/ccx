//! M5: account management through `cswap` (https://github.com/realiti4/claude-swap).
//!
//! Hard rules (see docs/handoff.md): this crate never reads credential files or tokens, never calls
//! `list --token-status`, and only runs the cswap subcommands listed in [`Cswap`]. `switch` and `auto` change the
//! owner's real accounts, so callers must confirm with the user first; tests use `tools/mock-cswap`.
//! Account emails are shown in the UI but never written to logs (accounts are logged by number).

mod auto;
mod model;
mod route;
mod run;

pub use auto::{AutoEvent, AutoKind, AutoMsg, AutoOptions, AutoRun, Strategy};
pub use model::{parse_list, parse_status, Account, AccountList, UsageWindow, STALE_AFTER_SECS};
pub use route::{best_account, changes, cold_cache_note, dashboard, describe_forecast, effective_pct, evaluate, forecast, preflight, queue_fit, standing, week_forecast, Best, Ctx, Decision, Forecast, Pick, Rule, Row as PoolRow, Sample, Series, Standing, Warning, Window, DEFAULT_PREFLIGHT_PCT, MIN_HEADROOM_PCT};
pub use run::{sign_in, sign_in_hinted, HintSink, SignInHint, Cswap, Output, Target};
