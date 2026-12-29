use crate::branches::Fork;
use crate::{canonical, Environment};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum StateError {
    Io(io::Error),
    Parse(serde_json::Error),
}

impl From<io::Error> for StateError {
    fn from(e: io::Error) -> Self {
        StateError::Io(e)
    }
}

/// ccx's own state, in `%APPDATA%\ccx\state.json`: pinned environments, the last environment, and session names.
/// Holds no credentials and nothing from the CLI's files except session ids.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub version: u32,
    pub pinned: Vec<PathBuf>,
    pub last_env: Option<PathBuf>,
    /// Session id -> display name set in ccx. The CLI's own history is never edited, so renames live here.
    pub names: BTreeMap<String, String>,
    /// Session ids hidden from the sidebar's recent list (still found by search, and shown under "Archived").
    pub archived: BTreeSet<String>,
    /// Environment folder (canonical) -> extra variables for every `claude` process started there. They go on top of
    /// the global `env` in settings.json.
    pub env_vars: BTreeMap<PathBuf, BTreeMap<String, String>>,
    /// X7: forks ccx made, `child session -> (parent session, message uuid, time)`. The CLI's files do not say where a
    /// forked session came from, so this is the only record of cross-file branches.
    pub forks: BTreeMap<String, Fork>,
    /// X8.1: which cswap account a session ran under, by account **number** (never the email), oldest first. A session
    /// can change account mid-way, so it is a list. Sessions that predate ccx have no entry ("unknown").
    pub accounts: BTreeMap<String, Vec<AccountTag>>,
    /// X8.3: folder (canonical) -> the account number it prefers.
    pub preferred_account: BTreeMap<PathBuf, u32>,
    /// X8: session id -> the account number it is pinned to (runs through `cswap run` while that account is not the
    /// active one). Sessions without an entry follow the active account.
    pub account_pins: BTreeMap<String, u32>,
    /// X6: session id -> MCP servers the user disconnected in that session. Claude Code keeps its own per-folder choice;
    /// this is what lets a resumed or restarted session turn its own servers off again. Names only.
    pub mcp_off: BTreeMap<String, BTreeSet<String>>,
    /// Session ids in the order the user dragged them into in the sidebar's recent list. Sessions not listed (new
    /// ones) come first, in recency order.
    pub session_order: Vec<String>,
    /// M15: session id -> the coding agent's key (`"codex"`) for sessions that did not run on Claude. The CLI's files
    /// do not say which agent wrote them; no entry means Claude, which is every session that predates agents.
    pub agents: BTreeMap<String, String>,
    /// M15: ChatGPT logins ccx keeps besides Codex's own, each a `CODEX_HOME` folder `%APPDATA%\ccx\codex\<id>`.
    /// Labels only: what Codex writes in those folders (its login included) is never read.
    pub codex_logins: Vec<CodexLogin>,
    /// Session id -> the `codex_logins` id it ran on. No entry: Codex's own login (`~/.codex`).
    pub codex_login_of: BTreeMap<String, u32>,
    /// ChatGPT session id -> the git worktree it runs in. Codex lists threads by their exact folder, so this is how the
    /// project's list finds them, also after the worktree was removed.
    pub codex_copy_of: BTreeMap<String, PathBuf>,
    /// The login new ChatGPT sessions start on: 0 is Codex's own.
    pub codex_login_default: u32,
    /// The highest login number handed out. Numbers are never reused, so a folder left behind is never taken over.
    pub codex_login_last: u32,
    /// Session worktrees whose merge into the main checkout was skipped and is still to be tried again.
    pub merge_waiting: Vec<PathBuf>,
}

/// One extra ChatGPT login: its folder is named by `id`, never by anything read from a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexLogin {
    pub id: u32,
    pub label: String,
}

/// Move `items[from]` to index `to` (the others shift). Out-of-range or equal indices do nothing; true if it moved.
pub fn move_item<T>(items: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= items.len() || to >= items.len() || from == to {
        return false;
    }
    let x = items.remove(from);
    items.insert(to, x);
    true
}

/// A session started (or carried on) under account `account` at `from_ts` (Unix seconds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountTag {
    pub account: u32,
    pub from_ts: u64,
}

impl State {
    /// `%APPDATA%\ccx\state.json`.
    pub fn default_path() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("state.json"))
    }

    /// A missing file is an empty state; a corrupt one is an error, and is first copied to `state.json.bad`: the app
    /// then starts empty and its next save replaces the file.
    pub fn load(path: &Path) -> Result<State, StateError> {
        match std::fs::read(path) {
            Ok(b) => serde_json::from_slice(b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&b)).map_err(|e| {
                let _ = std::fs::copy(path, path.with_extension("json.bad"));
                StateError::Parse(e)
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Write atomically (temp file + rename) so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> Result<(), StateError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        let mut s = self.clone();
        s.version = 1;
        std::fs::write(&tmp, serde_json::to_vec_pretty(&s).map_err(StateError::Parse)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn is_pinned(&self, env: &Environment) -> bool {
        self.pinned.contains(&env.id)
    }

    pub fn toggle_pin(&mut self, env: &Environment) {
        match self.pinned.iter().position(|p| p == &env.id) {
            Some(i) => {
                self.pinned.remove(i);
            }
            None => self.pinned.push(canonical(&env.id)),
        }
    }

    /// Empty or whitespace-only names remove the entry.
    pub fn rename(&mut self, session_id: &str, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            self.names.remove(session_id);
        } else {
            self.names.insert(session_id.to_owned(), name.to_owned());
        }
    }

    pub fn is_archived(&self, session_id: &str) -> bool {
        self.archived.contains(session_id)
    }

    pub fn set_archived(&mut self, session_id: &str, on: bool) {
        if on {
            self.archived.insert(session_id.to_owned());
        } else {
            self.archived.remove(session_id);
        }
    }

    /// Drop everything ccx keeps about a session (after its history file was deleted).
    pub fn forget(&mut self, session_id: &str) {
        self.names.remove(session_id);
        self.archived.remove(session_id);
        self.accounts.remove(session_id);
        self.account_pins.remove(session_id);
        self.mcp_off.remove(session_id);
        self.forks.remove(session_id);
        self.agents.remove(session_id);
        self.codex_login_of.remove(session_id);
        self.codex_copy_of.remove(session_id);
    }

    /// A new extra ChatGPT login, numbered after the highest one ever handed out (from 1); its id.
    pub fn add_codex_login(&mut self) -> u32 {
        let id = self.codex_logins.iter().map(|l| l.id).max().unwrap_or(0).max(self.codex_login_last) + 1;
        self.codex_login_last = id;
        self.codex_logins.push(CodexLogin { id, label: format!("Login {}", id + 1) });
        id
    }

    /// Forget an extra login: sessions that ran on it, and the default if it was one, go back to Codex's own.
    pub fn remove_codex_login(&mut self, id: u32) {
        self.codex_logins.retain(|l| l.id != id);
        self.codex_login_of.retain(|_, l| *l != id);
        if self.codex_login_default == id {
            self.codex_login_default = 0;
        }
    }

    /// The extra login `id` still listed; `None` for 0 (Codex's own) or one removed since.
    pub fn codex_login(&self, id: u32) -> Option<&CodexLogin> {
        self.codex_logins.iter().find(|l| l.id == id)
    }

    /// The login a ChatGPT session ran on: 0 for Codex's own, and for an extra login removed since.
    pub fn codex_login_of(&self, session_id: &str) -> u32 {
        self.codex_login_of.get(session_id).copied().filter(|id| self.codex_login(*id).is_some()).unwrap_or(0)
    }

    /// Remember the login `session_id` runs on (0 clears the entry). True when something changed.
    pub fn set_codex_login_of(&mut self, session_id: &str, id: u32) -> bool {
        if id == 0 {
            return self.codex_login_of.remove(session_id).is_some();
        }
        self.codex_login_of.insert(session_id.to_owned(), id) != Some(id)
    }

    /// The agent key `session_id` ran on, `None` for Claude (and for sessions ccx never recorded).
    pub fn agent_key(&self, session_id: &str) -> Option<&str> {
        self.agents.get(session_id).map(String::as_str)
    }

    /// Remember which agent `session_id` runs on. `"claude"` clears the entry (absent means Claude). True when
    /// something changed.
    pub fn set_agent_key(&mut self, session_id: &str, key: &str) -> bool {
        if key == "claude" {
            return self.agents.remove(session_id).is_some();
        }
        self.agents.insert(session_id.to_owned(), key.to_owned()).as_deref() != Some(key)
    }

    /// Remember the worktree ChatGPT session `session_id` runs in. True when something changed.
    pub fn set_codex_copy_of(&mut self, session_id: &str, copy: &Path) -> bool {
        if self.codex_copy_of.get(session_id).is_some_and(|c| c == copy) {
            return false;
        }
        self.codex_copy_of.insert(session_id.to_owned(), copy.to_owned());
        true
    }

    /// The MCP servers `session_id` disconnected (empty when none).
    pub fn mcp_off(&self, session_id: &str) -> BTreeSet<String> {
        self.mcp_off.get(session_id).cloned().unwrap_or_default()
    }

    /// Remember the set of servers `session_id` has disconnected; an empty set removes the entry. Returns true when
    /// something changed.
    pub fn set_mcp_off(&mut self, session_id: &str, servers: &BTreeSet<String>) -> bool {
        if servers.is_empty() {
            return self.mcp_off.remove(session_id).is_some();
        }
        self.mcp_off.insert(session_id.to_owned(), servers.clone()).as_ref() != Some(servers)
    }

    /// The account `session_id` is pinned to; `None` follows the active account.
    pub fn account_pin(&self, session_id: &str) -> Option<u32> {
        self.account_pins.get(session_id).copied()
    }

    /// `None` unpins. Returns true when something changed.
    pub fn set_account_pin(&mut self, session_id: &str, account: Option<u32>) -> bool {
        match account {
            Some(n) => self.account_pins.insert(session_id.to_owned(), n) != Some(n),
            None => self.account_pins.remove(session_id).is_some(),
        }
    }

    /// Record that `session_id` runs under `account` from `ts`. Returns true when something was written (a repeat of the
    /// current account is not).
    pub fn tag_account(&mut self, session_id: &str, account: u32, ts: u64) -> bool {
        let list = self.accounts.entry(session_id.to_owned()).or_default();
        if list.last().is_some_and(|t| t.account == account) {
            return false;
        }
        list.push(AccountTag { account, from_ts: ts });
        true
    }

    /// The account a session last ran under, or `None` (shown as "unknown").
    pub fn session_account(&self, session_id: &str) -> Option<u32> {
        self.accounts.get(session_id).and_then(|l| l.last()).map(|t| t.account)
    }

    /// Every account number a session used, oldest first, without repeats.
    pub fn session_accounts(&self, session_id: &str) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        for t in self.accounts.get(session_id).into_iter().flatten() {
            if !out.contains(&t.account) {
                out.push(t.account);
            }
        }
        out
    }

    pub fn preferred_account(&self, env: &Environment) -> Option<u32> {
        self.preferred_account.get(&env.id).copied()
    }

    /// `None` clears the preference.
    pub fn set_preferred_account(&mut self, env: &Environment, account: Option<u32>) {
        match account {
            Some(n) => {
                self.preferred_account.insert(canonical(&env.id), n);
            }
            None => {
                self.preferred_account.remove(&env.id);
            }
        }
    }

    /// Record a fork made by ccx. Re-recording the same child replaces the old record.
    pub fn record_fork(&mut self, child: &str, parent: &str, at: &str, ts: u64) {
        if child != parent {
            self.forks.insert(child.to_owned(), Fork { parent: parent.to_owned(), at: at.to_owned(), ts });
        }
    }

    /// The folder's own variables, sorted by name (empty when it has none).
    pub fn env_vars(&self, env: &Environment) -> Vec<(String, String)> {
        self.env_vars.get(&env.id).map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default()
    }

    /// Replace the folder's variables; an empty list removes the entry.
    pub fn set_env_vars(&mut self, env: &Environment, vars: impl IntoIterator<Item = (String, String)>) {
        let m: BTreeMap<String, String> = vars.into_iter().collect();
        if m.is_empty() {
            self.env_vars.remove(&env.id);
        } else {
            self.env_vars.insert(canonical(&env.id), m);
        }
    }

    /// Our name wins over the CLI's.
    pub fn display_title<'a>(&'a self, session_id: &str, cli_title: &'a str) -> &'a str {
        self.names.get(session_id).map(String::as_str).unwrap_or(cli_title)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_item_shifts_the_others_and_ignores_bad_indices() {
        let mut v = vec!['a', 'b', 'c'];
        assert!(move_item(&mut v, 0, 2));
        assert_eq!(v, ['b', 'c', 'a']);
        assert!(!move_item(&mut v, 1, 1));
        assert!(!move_item(&mut v, 3, 0));
        assert!(!move_item(&mut v, 0, 3));
    }

    #[test]
    fn chatgpt_logins_number_up_and_removing_one_sends_its_sessions_home() {
        let mut s = State::default();
        assert_eq!((s.add_codex_login(), s.add_codex_login()), (1, 2));
        assert_eq!(s.codex_login(2).map(|l| l.label.as_str()), Some("Login 3"), "Codex's own is login 1");
        assert!(s.set_codex_login_of("t", 2) && !s.set_codex_login_of("t", 2));
        s.codex_login_default = 2;
        s.remove_codex_login(2);
        assert_eq!((s.codex_login_of("t"), s.codex_login_default), (0, 0));
        assert_eq!(s.add_codex_login(), 3, "a removed number never comes back");
        assert!(s.set_codex_login_of("u", 1) && s.set_codex_login_of("u", 0) && s.codex_login_of.is_empty());
    }

    #[test]
    fn agent_keys_record_only_non_claude_sessions() {
        let mut s = State::default();
        assert_eq!(s.agent_key("a"), None);
        assert!(s.set_agent_key("a", "codex"));
        assert!(!s.set_agent_key("a", "codex"));
        assert_eq!(s.agent_key("a"), Some("codex"));
        let back: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(back.agent_key("a"), Some("codex"));
        assert!(s.set_agent_key("a", "claude"), "back to Claude clears the entry");
        assert!(!s.set_agent_key("a", "claude"));
        assert!(s.agents.is_empty());
        s.set_agent_key("b", "codex");
        s.forget("b");
        assert_eq!(s.agent_key("b"), None);
    }

    #[test]
    fn account_tags_are_a_list_without_repeats_and_hold_no_email() {
        let mut s = State::default();
        assert_eq!(s.session_account("a"), None);
        assert!(s.tag_account("a", 2, 10));
        assert!(!s.tag_account("a", 2, 20));
        assert!(s.tag_account("a", 3, 30));
        assert!(s.tag_account("a", 2, 40));
        assert_eq!(s.session_account("a"), Some(2));
        assert_eq!(s.session_accounts("a"), [2, 3]);
        let json = serde_json::to_string(&s).unwrap();
        assert!(!json.contains('@'));
        let back: State = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
        s.forget("a");
        assert_eq!(s.session_account("a"), None);
    }

    #[test]
    fn account_pins_set_clear_and_are_forgotten_with_the_session() {
        let mut s = State::default();
        assert_eq!(s.account_pin("a"), None);
        assert!(s.set_account_pin("a", Some(2)));
        assert!(!s.set_account_pin("a", Some(2)));
        assert_eq!(s.account_pin("a"), Some(2));
        let back: State = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.account_pin("a"), Some(2));
        assert!(s.set_account_pin("a", None) && !s.set_account_pin("a", None));
        s.set_account_pin("b", Some(3));
        s.forget("b");
        assert_eq!(s.account_pin("b"), None);
    }

    #[test]
    fn mcp_off_sets_round_trip_clear_and_are_forgotten_with_the_session() {
        let mut s = State::default();
        let set = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<BTreeSet<_>>();
        assert!(s.mcp_off("a").is_empty());
        assert!(s.set_mcp_off("a", &set(&["Gmail", "db"])));
        assert!(!s.set_mcp_off("a", &set(&["db", "Gmail"])), "same set, nothing to save");
        let back: State = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.mcp_off("a"), set(&["Gmail", "db"]));
        assert!(s.set_mcp_off("a", &set(&["db"])));
        assert!(s.set_mcp_off("a", &set(&[])) && !s.set_mcp_off("a", &set(&[])), "an empty set removes the entry");
        s.set_mcp_off("b", &set(&["db"]));
        s.forget("b");
        assert!(s.mcp_off("b").is_empty());
        let old: State = serde_json::from_str(r#"{"version":1}"#).unwrap();
        assert!(old.mcp_off.is_empty(), "files from before X6 still load");
    }

    #[test]
    fn old_state_files_still_load_and_forks_round_trip() {
        let s: State = serde_json::from_str(r#"{"version":1,"names":{"x":"y"}}"#).unwrap();
        assert!(s.forks.is_empty() && s.accounts.is_empty() && s.preferred_account.is_empty());
        let mut s = s;
        s.record_fork("child", "parent", "uuid-1", 5);
        s.record_fork("same", "same", "u", 5);
        assert_eq!(s.forks.len(), 1);
        let back: State = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.forks["child"].at, "uuid-1");
    }

    #[test]
    fn preferred_account_per_folder() {
        let mut s = State::default();
        let env = Environment { id: PathBuf::from("Z:/nowhere/proj") };
        assert_eq!(s.preferred_account(&env), None);
        s.set_preferred_account(&env, Some(2));
        assert_eq!(s.preferred_account(&env), Some(2));
        s.set_preferred_account(&env, None);
        assert_eq!(s.preferred_account(&env), None);
    }
}
