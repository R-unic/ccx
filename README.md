<div align="center">

<img src="assets/brand/ccx.svg" width="96" alt="ccx logo">

# ccx

**A native Rust desktop client for the `claude` and `codex` CLIs, built to spend fewer tokens without hiding anything the model needs.**

*ccx = Claude/Codex external.*

[![CI](https://github.com/R-unic/ccx/actions/workflows/ci.yml/badge.svg)](https://github.com/R-unic/ccx/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Rust](https://img.shields.io/badge/rust-2021-orange?logo=rust)
![Platform](https://img.shields.io/badge/platform-Windows%2011-0078D6?logo=windows)
![UI](https://img.shields.io/badge/UI-GPUI-blueviolet)
![Tests](https://img.shields.io/badge/tests-1000%2B%20written-brightgreen)
![Crates](https://img.shields.io/badge/workspace-19%20crates-informational)

</div>

ccx wraps the official `claude` CLI (and `cswap` for Claude accounts) and OpenAI's `codex` CLI (ChatGPT sessions) in a GPUI window. It uses only supported CLI surfaces (flags, `--settings`, hooks, the stream-json control protocol, Codex's app-server), so it needs no API key, never reads credentials and never uses skip-permissions.

The headline goal is a measurable difference against plain Claude Code in throughput, efficiency, output quality and usage. Every figure below comes from this repository's fixtures, tests or recorded measurements. Where a feature did **not** pay off, that is stated too.

## Token saving

| Feature | What it does | Measured result |
|---|---|---|
| **Short skill list** | Lists 12 bundled skills by name only; Claude can still use them. A switch also leaves out the claude.ai connectors | **2,607 tokens** off every request (haiku; about 2.6 % of recorded weighted usage, estimated), **5,410** with connectors off |
| **Output filter** (`ccx-filter`) | Rewrites simple `git`, `cargo`, `dotnet`, pytest, Vitest and Jest Bash calls so ANSI codes, progress lines, passing-test lines, duplicate lines and hints never reach the model | On the recorded real-output fixtures: `cargo test` (all pass) **-97 %** bytes, `git log` **-67 %**, `git status` -59 %, `cargo build` with errors -30 %, `cargo test` with failures -25 %, `git diff` -3 %. On small purpose-built projects: `pytest -v` -95 %, `dotnet build` -60 %, `dotnet test` -57 %, Vitest verbose -44 %, Jest with a failure -42 %, `pytest` -38 %. All 13 fixtures: **42,891 to 14,316 bytes (-67 %)**, or -41 % without the large `pytest -v` run |
| **Token ledger** (`ccx-usage`) | Per-turn and per-session tokens by category, cache hit rate and exact cost from the stream's own `usage` fields; filter savings as a labelled estimate (bytes / 4) | Uses data the CLI already emits, with no extra calls |
| **Efficiency guide** | A short guide appended to the system prompt: no re-reads after an off-by-one range, no identical retries, check exit codes | On by default, switchable in Settings > Code |
| **Image downscaling** | Pasted images are reduced to the API's own full-detail limits before sending | |
| **Idle exit and `--resume`** | An idle `claude` process is stopped after 15 min (Settings > Code: Never to 1 h) and resumed on the next message (never with Remote Control on) | Resume within the cache TTL reads the warm cache (measured on haiku: turn 2 read 22,919 cached tokens) |
| **Context cap and tips** | Cap the window at 100K to 600K; tips for long messages, context at 80 % or more, large edited files and oversized CLAUDE.md | |
| **Handoff at task boundaries** (experimental) | When a task ends in a long session, offers a fresh one seeded with a note from the old one; nothing is sent without you. Not yet measured | |
| **Follow-up sessions** (experimental) | "When you're done, hand off X to a new session": ccx starts it and sends the task when the turn ends. Add "on account 2" to run it on that account | |
| **Read-dedup hook** | Refuses a repeat read of an unchanged file range | Honest result: across **1,632 recorded sessions** only 0.5 % of reads qualified, about **0.6 % of read tokens**, while its hook added about 80 ms to every read. Off by default since then (the hook now adds about 24 ms) |

<div align="center">

<img src="docs/img/filter-savings.svg" alt="Bar chart of the share of bytes removed by the output filter for each of the 13 recorded fixtures" width="720">

</div>

The filter's savings are labelled estimates, and the fixtures are samples rather than a benchmark of your workload. The ledger shows your real numbers per session.

The short skill list and the connector switch shrink every request of a session:

<div align="center">

<img src="docs/img/starting-context.svg" alt="Bar chart: first request 32,816 tokens without ccx's switches, 30,209 with the short skill list, 27,406 with connectors off too" width="720">

</div>

Large contexts are where the cost is, which is what the context cap, the tips and handoff are for:

<div align="center">

<img src="docs/img/cost-by-context.svg" alt="Grouped bar chart: responses over 200K of context are 49 % of responses and 70 % of weighted cost" width="720">

</div>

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

### Talk to Claude or ChatGPT

| | |
|---|---|
| **Chat** | Streaming transcript, collapsible Thought rows, permission cards, a plan review sidebar |
| **Input** | `/` command menu, `@` file mentions (gitignore-aware), `AskUserQuestion` modal |
| **Results** | Tool-result images with a lightbox: fit to window, zoom and pan; copy to the clipboard |
| **Queue and drafts** | Queue messages while a turn runs; drafts survive restarts |
| **Dictation** | A mic button and `Ctrl+Shift+D` speak into the composer through Windows speech recognition |
| **Local models** | The model list has a *Local* group of what Ollama has installed; models Claude Code cannot run on are greyed out with the reason. Chat templates still block most local models, see the [roadmap](docs/roadmap/README.md) |
| **Rich blocks** | The transcript draws stats cards, status chips, callouts and source pills |
| **ChatGPT beside Claude** | Pick ChatGPT in the model list to run a session on your `codex` login, next to Claude ones in the same window. Plan review, rewind, branches, search, separate copies, messages between the two, commit drafts and workflows work for both, and every reply says who wrote it. [What differs](docs/design/agents.md#what-a-chatgpt-session-has). No gain over Claude is claimed for it |

### Get better over time

| | |
|---|---|
| **Self-improvement** | A short, capped run reviews a session's friction (corrections, denials, failed and repeated calls) and proposes small changes: a CLAUDE.md line, an allow rule, a check, a workflow. Nothing is applied without you, each accepted change shows whether its failure stopped, and you can pick a better model than the one that did the work to do the reviewing ([how](docs/design/automation.md#w6-self-improvement-loop)) |
| **Commit check** | Off by default. After a turn that committed, one short run compares what you asked with the diff and speaks up only if something is missing; what you send back and gets fixed becomes evidence for the next review ([how](docs/design/agent-tools.md#the-commit-check)) |
| **By model** | The same figures for each model used in a folder, to see whether the next one, or an accepted change, helped |

No gain from these is claimed yet: the figures so far are in [findings](docs/findings/self-improvement-2026-12-29.md).

### Run many sessions

| | |
|---|---|
| **Parallel sessions** | Up to 8 live `claude` or `codex` processes (default 4); the least-recently-used idle one is stopped |
| **Conflict guard** | A session hears about another's uncommitted edits before it edits the same file, a commit of only another session's files is refused once, `ccx commit-mine` commits one session's hunks of a shared file, builds in one checkout run one at a time, and a blocked session can wait for the other one to go idle and carry on by itself |
| **Failed tests** | After a failed cargo test run, the failed tests run again alone and Claude is told which are only flaky. `ccx check` tests what the uncommitted files can affect. [Not measured in real sessions](docs/design/agent-tools.md) |
| **Session messages** | Messages sessions send each other, Claude or ChatGPT, show as rows, sessions go by their titles, and a held message waits for your Deliver or Drop. A first message to a session on another project is refused once, so a look-alike title does not cost that session a turn |
| **Organise** | Pins, archive, rename, full-text search across all folders |
| **No folder** | Chat with Claude without picking a project, from the start screen or the folder picker |
| **Environment** | Per-folder environment variables |
| **Rewind** | Content-addressed file checkpoints to undo what Claude edited |

### Accounts and git

| | |
|---|---|
| **Accounts** | Active Claude account and plan usage via `cswap`. An expired login is marked, with **Sign in again**. Several ChatGPT logins, each session on its own, with plan and usage |
| **Auto-switch** | Off at every start, with a watch-only dry run |
| **Usage limit** | A banner while Claude wraps up past the limit; a modal with auto-continue at the reset, on unless you untick it |
| **Git** | Branch chip, Git card with each changed file's diff, worktree merge and remove. Commits only after you confirm; never `--no-verify` or `--force` |

### Automation

| | |
|---|---|
| **Workflows** | Runner with triggers and a budget guard; runs are sessions |
| **Retro** | Improvement loop that feeds an inbox, from friction in a session or from a bug a later `fix` had to correct; shows the share of changes fixed within days |
| **Remote Control** | Start a new session from a phone prompt |
| **Hot reload** | Ask Claude to change ccx; it rebuilds and reopens with your sessions still running, and a failed build sends the errors back |

### Desktop

| | |
|---|---|
| **Tray** | Close to tray, plus a notification when a turn finishes while you are elsewhere |
| **Discord Rich Presence** | On by default, switchable off; sends only "Coding with agents" and elapsed time unless you opt in to session details |
| **Theming** | Live `theme.json` with contrast floors (text 4.5:1, accent 3:1), saved themes, "make my theme pink" handled by Claude |
| **Emoji** | Twemoji in place of the Windows emoji, built in |

## Performance

Release build, `--mock` (no tokens), recorded in [`docs/findings/measurements.md`](docs/findings/measurements.md):

| Metric | Measured | Target |
|---|---|---|
| Cold start to first frame | median 0.76 s (0.65 to 0.86, 8 runs) | < 1 s (met) |
| Private working set, 2,000 rows, idle | 32.1 MB | < 150 MB (met) |
| Each extra live session | about 0.5 MB in ccx | |
| Idle CPU, 2,000 rows | 1.46 % of one core | ~0 % (**missed**, being bisected) |

<div align="center">

<img src="docs/img/against-official-app.svg" alt="Bar charts: first window after 0.56 s for ccx and 0.73 s for the official app; idle memory 37 MB and 717 MB" width="720">

</div>

**Against the official app** (same PC: Ryzen 5 5600X, Windows 11; Claude desktop app 18.35363.2; 8 interleaved launches each, no prompt sent): idle memory is **37 MB against 717 MB**. Startup is close, 0.56 s against 0.73 s to the first visible window (a window, not finished content). An earlier single launch had read 2.45 s for the official app; repeating it did not reproduce that. Reproduce with `tools\measure_apps.ps1`. The first run of a freshly built `ccx.exe` is slower (2.4 to 4.6 s recorded) because antivirus scans it. These times do not include starting the `claude` process for your first message.

The real memory cost of a busy session is the `claude` process itself, which is why the live-session cap and idle exit exist.

## Privacy

Everything ccx writes lives under `%APPDATA%\ccx` and Settings > Privacy lists it with sizes. ccx uploads none of it, and credentials are never stored: account switching goes through `cswap`. File paths in the transcript are links that open in your editor at the right line (Ctrl+click: Explorer). Links in replies open on click; resting the pointer on one shows a preview, which requests that page from your PC (Settings > Privacy turns this off).

## Run

C: is nearly full on the dev machine, so build output goes to D: (set in `.cargo/config.toml`). Change `target-dir` there if you build elsewhere. Optional: `powershell -File tools\setup-sccache.ps1` installs [sccache](https://github.com/mozilla/sccache) and enables it for your user, caching compiled dependencies across clean builds. Nothing in the repo requires it, so builds never fail without it; CI enables it itself.

```powershell
cargo build --release -p ccx-app -p mock-claude
D:\ccx-target\release\ccx.exe                                   # real claude CLI, current folder
D:\ccx-target\release\ccx.exe --mock --scenario stream:300      # mock, no tokens
cargo nextest run --workspace      # or: cargo test --workspace
```

Logs go to `%APPDATA%\ccx\logs\ccx.log`; raise detail with `--log debug` or `CCX_LOG=debug`.

### Install

```powershell
cargo build --release -p ccx-app
powershell -File tools\install.ps1      # %LOCALAPPDATA%\Programs\ccx\ccx.exe + src\ + Start menu shortcut
```

The installer ships the built `ccx.exe` and a copy of the source beside it. Rebuilding needs Rust (rustup.rs); running does not. `-Zip out.zip` makes a portable bundle and `-Uninstall` removes it. Installed copies update themselves from GitHub releases while their source is unedited, and `CHANGELOG.md` lists what each release changed ([releases](docs/releases.md)).

### Hot reload

Run `ccx.exe --hot` from a build of this checkout and ask Claude to change the app. When a turn that edited the source ends, ccx builds in the background and reopens into the new build, even while other turns are running. The `claude` processes are not restarted, so running turns and background tasks carry on; only quitting ccx stops them. `Ctrl+Shift+R` rebuilds on demand.

## Requirements

Windows 11, the [`claude` CLI](https://docs.claude.com/en/docs/claude-code) and/or the [`codex` CLI](https://github.com/openai/codex) signed in to ChatGPT (only needed for ChatGPT sessions), optionally `cswap` for Claude account switching, and Rust to build from source.

Without `claude` or `cswap`, **Install for me** on the first-run card or the Accounts page installs what is missing with their official installers, into `%USERPROFILE%\.local\bin` for your user only. You still sign in yourself.

## Limitations

- **Windows 11 only.**
- **WSL support is partial and untested on a real distro.** WSL history is missing from the sidebar and search, git and checkpoints do not work on UNC folders, and the hooks do not work inside WSL. There is no SSH backend.
- **Claude's own access to the side terminal (M8.3) is off by default and not yet tried through the ccx window.** It is tested with mocks and a real shell, and a real `claude` called it through a stand-in for the app; its token cost is not measured.
- **Running sessions on different accounts is new.** A session pinned to another account runs through `cswap run`, which is experimental upstream. Two sessions drawing on separate limits at once has not been measured yet.
- **The output filter covers only the tools listed under [Token saving](#token-saving)**, alone or in `&&`, `||` and `;` chains. Pipelines pass through unfiltered, as do `ls`, `find`, `grep`, `rg`, package installs, docker and curl.
- **ChatGPT sessions are mostly checked against a mock, with a few short live runs.** Accounts, Edit, Rewind and Remote Control are off for them, most guard hooks (build lock, read dedup, bulk-output) are Claude-only, and the output filter's gain on Codex is not measured.
- **No dollar figures for past sessions**, because the CLI's history records no cost.
- **Idle CPU misses its target** (see [Performance](#performance)).
- **Some features are built but unproven** against the real thing (see [Status](#status) and [verification](docs/roadmap/verification.md)).

## Status

| Milestone | State |
|---|---|
| Environment check, protocol findings, architecture (M1) | Done |
| Single-session streaming chat (M2) and UI pass (M2.5) | Done |
| Permission cards, tool cards, diffs, attachments, checkpoints, rewind (M3) | Done |
| Environments, session history, search, rename, idle exit (M4) | Done, owner review pending |
| Several live sessions (M4b) | Done |
| Accounts, auto-switch, usage-limit modal (M5) | Built. The event `cswap auto --json` emits on a real switch is still unverified |
| Performance pass, comparison report, installer (M6) | Mostly done. Idle CPU, account-switch time and frame-rate targets are still open |
| New session from a Remote Control prompt (M7) | Built. Needs a test from a real phone |
| Side terminal, a Run button that sends Claude the output, and tools that let Claude read and run commands in it (M8.1 to M8.3) | Built. The tools are off by default; a real `claude` has used them with a stand-in for the app, not yet through the window |

### Claude pre-warming (V3.1)

`prewarm` (on by default; Settings > Code > "Start Claude ahead") starts and initializes an idle `claude` for a new, empty chat, so the process is already up when you press Enter. For a separate copy or a reopened session it starts while you write. The runs in this table used `haiku` in an empty temp folder with `python tools/spike_claude.py ttft`.

| Benchmark | Result |
|---|---|
| Enter to first token, first spike (3 runs each) | Cold process median **2.94 s**, pre-warmed median **1.48 s**: **1.46 s saved** (bar was 300 ms) |
| Spawn to `initialize` reply | 1.7 s in the first spike, 0.59 s in the re-run (the first run was on a slower start) |
| Enter to first token, re-run (3 runs) | Cold **1.62 s**, pre-warmed **1.00 s**: **613 ms saved**, still above the bar |
| Token cost of the idle process | A process left idle for 30 s emitted one event, the `control_response`. No `assistant` or `result` event, so **no model call and no usage** |
| Resume within the cache TTL (idle exit and `--resume`) | Turn 2 read 22,919 cached tokens and wrote 10,073 |

The saving is 0.6 to 1.5 s per cold first prompt, depending on the machine's start speed. The test folder has no project MCP servers or memory files, so a real project should save more, not less. The timing used 6 haiku turns on the active account and the idle check used none. A pre-warmed process counts toward `max_live`. Keep-warm tips (X9.3) were removed because they fired before the user had done anything wrong. Whether a keep-alive can refresh the cache without adding a turn is still untested.

<div align="center">

<img src="docs/img/prewarm.svg" alt="Grouped bar chart: Enter to first token 2.94 s cold and 1.48 s pre-warmed in the first spike, 1.62 s and 1.00 s in the re-run" width="720">

</div>

The graphs are written by `python tools/readme_graphs.py`.

Separate copies and reopened sessions have no figure from real use yet. With the real CLI in a clone of a large repository and a local stand-in for the model (two runs each), the time from Enter to the request fell from **2.27 s to 0.07 s** for a separate copy and from **0.41 s to 0.04 s** for a reopened session.

### Less waiting around each shell command

Before every shell command, ccx's own checks (conflict guard, build lock, output filter and others) start one process directly instead of up to ten through Git Bash. Measured with the real CLI and a local stand-in for the model, 18 calls each:

| ccx's added wait per shell command | Before | Now |
|---|---|---|
| Plain command | 119 ms | **19 ms** |
| Loop or heredoc | 322 ms | **75 ms** |
| Plain command beside a global `rtk` hook | 43 ms | **12 ms** |

Beside `rtk`, ccx also stops searches that `rtk` garbles on the way to `grep` and points Claude to its Grep tool. Of 37 such searches from past sessions that do have matches, none had come back right. How all this was measured: [`docs/findings/faster-2027-01-02.md`](docs/findings/faster-2027-01-02.md).

### Still open

- **Not measured:** the fast-mode speedup (this account has extra usage disabled), toast action buttons, and handoff against `/compact`.
- **Small gain:** terse replies (on by default since the 2026-12-09 blinded check) cut 18 % on single replies, but reply text is only about 4 % of a real turn's output, so the session-level gain is a few percent at most.
- **Not verified on real systems:** WSL sessions, self-update from a real release, and `AskUserQuestion` and usage-limit failures from real runs.

Full figures are in [`docs/findings/measurements.md`](docs/findings/measurements.md) and unfinished work is in [`docs/roadmap/`](docs/roadmap/README.md). ccx is released under the MIT license (see `LICENSE`).

## Legal

- **Not affiliated with Anthropic.** ccx is an independent, unofficial client. "Claude" and "Claude Code" are trademarks of Anthropic, PBC, "ChatGPT" and "Codex" are trademarks of OpenAI, and "Discord" is a trademark of Discord Inc. ccx is not affiliated with OpenAI either. All trademarks belong to their respective owners and are used only to describe compatibility.
- **No warranty.** The software is provided "as is", without warranty of any kind, express or implied, as stated in the MIT license. The authors are not liable for any claim, damages or other liability arising from its use.
- **Your accounts and usage.** ccx drives the `claude` CLI and can switch between accounts. You are responsible for following the terms of service and usage policies of Anthropic and any other service you use it with.
- **Your data.** ccx runs locally and stores sessions, settings and logs on your machine. It can run commands and edit files through Claude Code with the permissions you grant. Review what you approve and keep backups.
- **Third-party software.** ccx depends on open-source crates that carry their own licenses.
- **Emoji graphics.** [Twemoji](https://github.com/jdecked/twemoji), copyright Twitter and contributors, [CC-BY 4.0](https://creativecommons.org/licenses/by/4.0/), slightly modified ([details](crates/ccx-app/assets/fonts/README.md)).

## Documentation

Start at [`docs/README.md`](docs/README.md).

| | |
|---|---|
| [`docs/handoff.md`](docs/handoff.md) | Rules, build and test, targets, milestone status |
| [`docs/settings.md`](docs/settings.md) | Every setting, shortcut, flag and environment variable |
| [`docs/design/`](docs/design) | How the built features work |
| [`docs/findings/`](docs/findings) | Verified CLI behaviour and measurements |
| [`docs/roadmap/`](docs/roadmap/README.md) | Everything unfinished |
| `fixtures/`, `tools/`, `proto/` | Recorded output (scrubbed), mocks and scripts, the early GPUI prototype |
