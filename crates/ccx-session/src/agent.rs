//! Which coding agent a session drives (`Agent`), what each one can do (`Capabilities`) and the wording for it.
//!
//! ccx is a client, never the assistant: every reply is attributed to the agent's own name. UI text that is about the
//! agent in general (not about a Claude-only thing such as `CLAUDE.md` or the claude.ai connectors) is written with
//! the tokens `{agent}`, `{cli}` and `{product}` and passed through [`expand`].

use std::cell::Cell;

/// A coding agent ccx can plug in. `Claude` is the original; `Codex` is OpenAI's CLI (sign-in with a ChatGPT account),
/// driven through `codex app-server` ([findings](../../../docs/findings/codex-protocol.md)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    #[default]
    Claude,
    Codex,
}

/// What an agent's CLI offers that ccx's features depend on. A feature whose flag is off is hidden or disabled for
/// that agent's sessions instead of failing when used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// A driver for it exists in this build. Without one, a session cannot be started.
    pub driver: bool,
    /// Host-registered hooks around tool calls (conflict guard, build lock, output filter, read dedup).
    pub hooks: bool,
    /// The CLI carries messages between local sessions itself.
    pub native_messaging: bool,
    /// Several stored accounts switched through `cswap`.
    pub cswap_accounts: bool,
    /// The host answers permission requests (an allow/deny card).
    pub permission_prompts: bool,
    /// Continue from an earlier message in a fork (rewind).
    pub resume_at: bool,
    /// A session in its own git worktree started by the CLI.
    pub cli_worktree: bool,
    /// Remote Control (phone link).
    pub remote_control: bool,
}

impl Agent {
    pub const ALL: [Agent; 2] = [Agent::Claude, Agent::Codex];

    /// The name replies are attributed to.
    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "Claude",
            Agent::Codex => "ChatGPT",
        }
    }

    /// The product the CLI belongs to, for settings text.
    pub fn product(self) -> &'static str {
        match self {
            Agent::Claude => "Claude Code",
            Agent::Codex => "Codex",
        }
    }

    /// The executable looked up on PATH.
    pub fn cli(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
        }
    }

    /// The value in `settings.json`.
    pub fn key(self) -> &'static str {
        self.cli()
    }

    pub fn from_key(s: &str) -> Option<Agent> {
        Self::ALL.into_iter().find(|a| a.key() == s.trim().to_ascii_lowercase())
    }

    /// The folder the CLI keeps its own state in, under the home directory.
    pub fn home_dir_name(self) -> &'static str {
        match self {
            Agent::Claude => ".claude",
            Agent::Codex => ".codex",
        }
    }

    pub fn capabilities(self) -> Capabilities {
        match self {
            Agent::Claude => Capabilities { driver: true, hooks: true, native_messaging: true, cswap_accounts: true, permission_prompts: true, resume_at: true, cli_worktree: true, remote_control: true },
            // `hooks` and `native_messaging` are Claude's own mechanisms; ccx's broker and Codex's hooks cover the shared parts.
            Agent::Codex => Capabilities { driver: true, hooks: false, native_messaging: false, cswap_accounts: false, permission_prompts: true, resume_at: true, cli_worktree: false, remote_control: false },
        }
    }

    /// Why a session cannot be started for this agent, if it cannot.
    pub fn unavailable(self) -> Option<String> {
        (!self.capabilities().driver).then(|| format!("{} sessions are not supported in this build yet (docs/roadmap/agents.md).", self.name()))
    }

    /// Replace `{agent}`, `{cli}` and `{product}` with this agent's wording.
    pub fn expand(self, text: &str) -> String {
        if !text.contains('{') {
            return text.to_owned();
        }
        text.replace("{agent}", self.name()).replace("{product}", self.product()).replace("{cli}", self.cli())
    }
}

// Per thread: only the UI thread sets and reads it, and tests that share a process must not change each other's.
thread_local!(static ACTIVE: Cell<Agent> = const { Cell::new(Agent::Claude) });

/// The agent new sessions use (`agent` in settings.json). Set at startup and when the setting changes; UI wording
/// follows it. UI thread only.
pub fn active() -> Agent {
    ACTIVE.get()
}

pub fn set_active(a: Agent) {
    ACTIVE.set(a);
}

/// [`Agent::expand`] for the active agent.
pub fn expand(text: &str) -> String {
    active().expand(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_tokens() {
        assert_eq!(Agent::Claude.expand("Notify when {agent} finishes"), "Notify when Claude finishes");
        assert_eq!(Agent::Codex.expand("Running {cli} processes of {product}"), "Running codex processes of Codex");
        assert_eq!(Agent::Codex.expand("no tokens"), "no tokens");
    }

    /// `cargo test` runs a crate's tests in one process: one that picks ChatGPT must not change another's sessions.
    #[test]
    fn the_active_agent_is_the_threads_own() {
        set_active(Agent::Codex);
        assert_eq!(std::thread::spawn(active).join().unwrap(), Agent::Claude);
        assert_eq!(active(), Agent::Codex);
        set_active(Agent::Claude);
    }

    #[test]
    fn keys_round_trip_and_unknown_is_none() {
        for a in Agent::ALL {
            assert_eq!(Agent::from_key(a.key()), Some(a));
        }
        assert_eq!(Agent::from_key(" Codex "), Some(Agent::Codex));
        assert_eq!(Agent::from_key("gpt"), None);
        assert_eq!(serde_json::to_string(&Agent::Codex).unwrap(), "\"codex\"");
    }

    #[test]
    fn both_agents_have_a_driver_but_only_claude_has_the_extras() {
        assert!(Agent::Claude.unavailable().is_none());
        assert!(Agent::Codex.unavailable().is_none());
        let c = Agent::Codex.capabilities();
        assert!(!c.hooks && !c.native_messaging && !c.cswap_accounts && !c.remote_control);
    }
}
