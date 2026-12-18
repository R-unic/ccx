# Account switchers for Codex and for several agents (2026-12-18)

How obtained: web search plus reading each project's README and docs through a fetch agent. Nothing was installed or
run, and no account was touched. Star counts and versions are as read on the day and unverified beyond that.

## Result

No tool does for Codex what `cswap` does for Claude (switch, run one process on another account, usage, auto-switch).
Codex has no built-in switcher either. Its one isolation primitive is **`CODEX_HOME`**: the folder holding its login
(`auth.json`), config and history. A different folder is a different login, and two folders can run at once.

| Tool | Agents | Windows | How it isolates | Machine output | Run under an account without switching | Usage / auto-switch |
|---|---|---|---|---|---|---|
| [burakdede/aisw](https://github.com/burakdede/aisw) (Rust, MIT, v0.3.14 on 2026-12-18) | Claude Code, Codex, Gemini, others | yes (x64 `.exe`, `cargo install aisw --locked`, `pwsh` shell hook) | `CLAUDE_CONFIG_DIR` / `CODEX_HOME` per profile in `~/.aisw/profiles/`, or swaps live files; credentials in files or the OS keyring | `list`, `status`, `doctor`, `verify` accept `--json` | **no** (`use` changes the global login; `--emit-env` prints exports; an `exec` mode is "planned") | none ("no daemon, no quota polling") |
| [caiohenrqq/codex-account](https://github.com/caiohenrqq/codex-account) (Python, MIT, 0 stars) | Codex | **no** (needs symlinks) | one `CODEX_HOME` per account, other files symlinked to `~/.codex` | `usage --json` | yes (`codex-account work exec ...`) | 5-hour and weekly usage; optional warn/stop threshold; no auto-switch |
| [hculap/codex-account](https://github.com/hculap/codex-account) (shell, MIT) | Codex | no (zsh/bash) | swaps `auth.json` | none | no | none |
| [farion1231/cc-switch](https://github.com/farion1231/cc-switch) (Tauri GUI, MIT) | Claude, Codex, Gemini, others | yes | mainly API provider and endpoint profiles; some account sign-in per a summary, unverified | none documented | not shown | usage dashboard |
| `cswap` (current) | Claude only | yes | stored profiles, `cswap run <n>` | `list`/`status`/`auto --json` | yes | yes |

`amishasdf/aisw` is an unofficial fork of `burakdede/aisw`; use the upstream. `aisw` and both `codex-account` tools read
and copy credential files and decode tokens themselves (as `cswap` does), so they could only be driven the way `cswap`
is: ccx runs them and reads their JSON, never the credential files.

## What follows

- `aisw` is the closest universal harness (one Rust tool for Claude and Codex, Windows, JSON) but lacks the two things
  ccx's per-session accounts and routing rely on: running one process on a named account, and usage.
- For Codex, ccx can do both without any third-party tool: keep a profile folder per account, set `CODEX_HOME` on the
  child process only, and let `codex login` write into it. Usage comes from the app-server's `account/rateLimits/read`
  (see [codex-protocol.md](codex-protocol.md)), asked of the process, so ccx never opens `auth.json`.
- Open: whether `CODEX_HOME` profiles should share config, skills and history with `~/.codex` (the `codex-account`
  tool symlinks them; symlinks are unreliable on Windows) or stay separate. Not tested.
- Open: whether Codex refreshes ChatGPT tokens in place such that copied `auth.json` files go stale (a doc for `aisw`
  warns of this). A per-account `CODEX_HOME` avoids copying, so it is not affected.
