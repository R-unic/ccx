//! Claude Code's own config files, by scope: a safe JSON writer (X6a), the permission rule model, matcher and hygiene
//! checks (X5), and a read-only inventory of CLAUDE.md, skills, hooks and MCP servers (X6a).
//!
//! Hard line: nothing here opens `~/.claude.json`, `.credentials.json` or `~/.claude-swap-backup`, and no secret value
//! (`env`, headers, command arguments) leaves the inventory.

pub mod hooks;
pub mod inventory;
pub mod manage;
pub mod rules;
pub mod scope;
pub mod writer;

pub use scope::Scope;
