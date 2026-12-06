<div align="center">

<img src="assets/brand/ccx.svg" width="96" alt="ccx logo">

# ccx

**A native Rust desktop client for the `claude` CLI, built to spend fewer tokens without hiding anything the model needs.**

[![CI](https://github.com/R-unic/ccx/actions/workflows/ci.yml/badge.svg)](https://github.com/R-unic/ccx/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Rust](https://img.shields.io/badge/rust-2021-orange?logo=rust)
![Platform](https://img.shields.io/badge/platform-Windows%2011-0078D6?logo=windows)
![UI](https://img.shields.io/badge/UI-GPUI-blueviolet)
![Tests](https://img.shields.io/badge/tests-440%2B%20written-brightgreen)
![Crates](https://img.shields.io/badge/workspace-18%20crates-informational)

</div>

ccx wraps the official `claude` CLI and `cswap` in a GPUI window. It uses only supported CLI surfaces (flags, `--settings`, hooks, the stream-json control protocol), so it needs no API key, never reads credentials and never uses skip-permissions.

The headline goal is a measurable difference against plain Claude Code in throughput, efficiency, output quality and usage. Every figure below comes from this repository's fixtures, tests or recorded measurements. Where a feature did **not** pay off, that is stated too.

## Token saving

| Feature | What it does | Measured result |
|---|---|---|
| **Output filter** (`ccx-filter`) | Rewrites simple `git` and `cargo` Bash calls so ANSI codes, progress lines, passing-test lines, duplicate lines and hints never reach the model | On the recorded real-output fixtures: `git log` **-65 %** bytes, `cargo test` (all pass) **-71 %**, `git status` -24 %, `cargo build` with errors -32 %, `cargo test` with failures -27 %, `git diff` -1 %. Total across the six fixtures: **11,788 to 7,842 bytes (-33 %)** |
| **Token ledger** (`ccx-usage`) | Per-turn and per-session tokens by category, cache hit rate and exact cost from the stream's own `usage` fields; filter savings as a labelled estimate (bytes / 4) | Uses data the CLI already emits, with no extra calls |
| **Efficiency guide** | A short guide appended to the system prompt: no re-reads after an off-by-one range, no identical retries, check exit codes | On by default, switchable in Settings > Code |
| **Image downscaling** | Pasted images are reduced to the API's own full-detail limits before sending | |
| **Idle exit and `--resume`** | An idle `claude` process is stopped after 10 min and resumed on the next message | Resume within the cache TTL reads the warm cache (measured on haiku: turn 2 read 22,919 cached tokens) |
| **Context cap and tips** | Cap the window at 100K to 600K; tips for long messages, context at 80 % or more, large edited files and oversized CLAUDE.md | |
| **Read-dedup hook** | Refuses a repeat read of an unchanged file range | Honest result: across **1,632 recorded sessions** only 0.5 % of reads qualified, about **0.6 % of read tokens**. Kept on, but not a headline saving |

<div align="center">

<img src="docs/img/filter-savings.svg" alt="Bar chart of bytes removed by the output filter per recorded fixture" width="720">

</div>

The filter's savings are labelled estimates, and the fixtures are samples rather than a benchmark of your workload. The ledger shows your real numbers per session.

## Output quality

Savings are only worth having if the model still sees what it needs.

- **Error lines are never dropped.** Every filter golden test also checks that no error-like line is lost, and on a non-zero exit the filter keeps more, not less.
- **Nothing is unrecoverable.** The raw output is saved to `%APPDATA%\ccx\tee` and the filtered output names the file whenever anything with information was dropped.
- **Exit codes are preserved exactly** (checked for 0, 1 and 127).
- **A filter panic falls back to the raw output.**
- **Permissions stay as they are without ccx.** The hook only rewrites calls that would have been allowed anyway (read-only git, or a command matching your own allow rules). Everything else is untouched.
- **Opt-outs everywhere:** `CCX_RAW=1`, the `output_filter` setting, and a deferral to a global `rtk` hook if you have one.
- **Failing builds and tests lead with a one-line summary** (`ccx: 2 errors, 1 warning; first error at src/main.rs:42:9`), counted from the raw output so it is exact. A clean run gets no extra line.
- **`ccx quality-report`** counts wasted-turn events (failed edits, repeated failures, repeated reads, unverified "tests pass" claims) over your own recorded sessions. On this repo's owner's 1,679 sessions every one was 2 per 1,000 tool calls or less, so none is claimed as a gain.
- **Changes that alter model context are validated on recorded sessions** before they are kept (see the read-dedup row above for an example of a feature measured honestly and not oversold).

## Features

### Talk to Claude

| | |
|---|---|
| **Chat** | Streaming transcript, collapsible Thought rows, permission and plan cards |
| **Input** | `/` command menu, `@` file mentions (gitignore-aware), `AskUserQuestion` modal |
| **Results** | Tool-result images with a lightbox |
| **Queue and drafts** | Queue messages while a turn runs; drafts survive restarts |

### Run many sessions

| | |
|---|---|
| **Parallel sessions** | Up to 8 live `claude` processes (default 4); the least-recently-used idle one is stopped |
| **Organise** | Pins, archive, rename, full-text search across all folders |
| **Environment** | Per-folder environment variables |
| **Rewind** | Content-addressed file checkpoints to undo what Claude edited |

### Accounts and git

| | |
|---|---|
| **Accounts** | Active account and plan usage via `cswap` |
| **Auto-switch** | Off at every start, with a watch-only dry run |
| **Usage limit** | Modal with an opt-in auto-continue at the reset |
| **Git** | Branch chip, Git card, worktree merge and remove. Commits only after you confirm; never `--no-verify` or `--force` |

### Automation

| | |
|---|---|
| **Workflows** | Runner with triggers and a budget guard; runs are sessions |
| **Retro** | Improvement loop that feeds an inbox |
| **Remote Control** | Start a new session from a phone prompt |
| **Hot reload** | Ask Claude to change ccx; it rebuilds and reopens on the same session, and a failed build sends the errors back |

### Desktop

| | |
|---|---|
| **Tray** | Close to tray, plus a notification when a turn finishes while you are elsewhere |
| **Discord Rich Presence** | On by default, switchable off; sends only "Coding with Claude" and elapsed time |
| **Theming** | Live `theme.json` with contrast floors (text 4.5:1, accent 3:1), saved themes, "make my theme pink" handled by Claude |

## Performance

Release build, `--mock` (no tokens), recorded in `docs/01-findings.md`:

| Metric | Measured | Target |
|---|---|---|
| Cold start to first frame | median 0.74 s | < 1 s (met) |
| Private working set, 2,000 rows, idle | 32.1 MB | < 150 MB (met) |
| Each extra live session | about 0.5 MB in ccx | |
| Idle CPU, 2,000 rows | 1.46 % of one core | ~0 % (**missed**, being bisected) |

The real memory cost of a busy session is the `claude` process itself, which is why the live-session cap and idle exit exist. A comparison with the official desktop app is not done yet.

## Privacy

Everything ccx writes lives under `%APPDATA%\ccx` and Settings > Privacy lists it with sizes. ccx sends nothing anywhere itself, and credentials are never stored: account switching goes through `cswap`.

## Run

C: is nearly full on the dev machine, so build output goes to D: (set in `.cargo/config.toml`). Change `target-dir` there if you build elsewhere. Optional: `powershell -File tools\setup-sccache.ps1` installs [sccache](https://github.com/mozilla/sccache) and enables it for your user, caching compiled dependencies across clean builds. Nothing in the repo requires it, so builds never fail without it; CI enables it itself.

```powershell
cargo build --release -p ccx-app -p mock-claude
D:\ccx-target\release\ccx.exe                                   # real claude CLI, current folder
D:\ccx-target\release\ccx.exe --mock --scenario stream:300      # mock, no tokens
cargo test --workspace
```

Logs go to `%APPDATA%\ccx\logs\ccx.log`; raise detail with `--log debug` or `CCX_LOG=debug`.

### Install

```powershell
cargo build --release -p ccx-app
powershell -File tools\install.ps1      # %LOCALAPPDATA%\Programs\ccx\ccx.exe + src\ + Start menu shortcut
```

The installer ships the built `ccx.exe` and a copy of the source beside it. Rebuilding needs Rust (rustup.rs); running does not. `-Zip out.zip` makes a portable bundle and `-Uninstall` removes it. Installed copies update themselves from GitHub releases while their source is unedited, and `CHANGELOG.md` lists what each release changed (`docs/09-releases.md`).

### Hot reload

Run `ccx.exe --hot` from a build of this checkout and ask Claude to change the app. When a turn that edited the source ends, ccx builds in the background and reopens on the same session. `Ctrl+Shift+R` rebuilds on demand.

## Requirements

Windows 11, the [`claude` CLI](https://docs.claude.com/en/docs/claude-code), optionally `cswap` for account switching, and Rust to build from source.

## Status

M2 to M4b are done. Accounts (M5), the performance pass (M6) and new sessions from Remote Control (M7) are built but still being reviewed or measured. Most of the feature plan in `docs/05-feature-plan.md` (X0 to X8, X10) is built, X9 partly; the speed plan (`docs/11-speed-plan.md`), the multi-session efficiency plan (`docs/10-multi-session-efficiency-plan.md`) and most of the output-quality plan (`docs/09-output-quality-plan.md`) are plans only. ccx is released under the MIT license (see `LICENSE`).

## Legal

- **Not affiliated with Anthropic.** ccx is an independent, unofficial client. "Claude" and "Claude Code" are trademarks of Anthropic, PBC, and "Discord" is a trademark of Discord Inc. All trademarks belong to their respective owners and are used only to describe compatibility.
- **No warranty.** The software is provided "as is", without warranty of any kind, express or implied, as stated in the MIT license. The authors are not liable for any claim, damages or other liability arising from its use.
- **Your accounts and usage.** ccx drives the `claude` CLI and can switch between accounts. You are responsible for following the terms of service and usage policies of Anthropic and any other service you use it with.
- **Your data.** ccx runs locally and stores sessions, settings and logs on your machine. It can run commands and edit files through Claude Code with the permissions you grant. Review what you approve and keep backups.
- **Third-party software.** ccx depends on open-source crates that carry their own licenses.

## Documentation

- `docs/00-milestones.md`: handoff guide and milestone status (read first)
- `docs/01-findings.md`: environment, verified CLI protocol, cswap, measurements
- `docs/02-architecture.md`: architecture and "As built" deviations
- `docs/03-token-saving.md`: output filter and token ledger
- `docs/04-ui-pass.md`: UI pass design
- `docs/05-feature-plan.md`: feature plan X0 to X10 with a built/not-built table
- `docs/06-multi-session.md`: multi-session design
- `docs/07-automation-and-shell.md`: queue, drafts, tray, workflows, improvement loop
- `docs/09-releases.md`: versioning, automatic GitHub releases with changelogs (`.github/workflows`, `tools/release.ps1`) and ccx's own auto-update
- `docs/09-output-quality-plan.md`, `docs/10-multi-session-efficiency-plan.md`, `docs/11-speed-plan.md`: plans (mostly unbuilt)
- `docs/08-settings-and-features.md`: every setting, shortcut, flag and environment variable
- `fixtures/`: recorded real output, emails scrubbed
- `crates/`, `tools/`: the workspace, `mock-claude`, `mock-cswap`, install and measure scripts
- `proto/`: GPUI feasibility prototype (not in the workspace)
