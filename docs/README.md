# ccx documentation

New to the project: read [handoff.md](handoff.md), then [architecture.md](architecture.md).

## Reference

| File | What is in it |
|---|---|
| [handoff.md](handoff.md) | The brief: hard rules, environment, build and test, targets, milestone status, working agreements |
| [architecture.md](architecture.md) | Crates, process model, data flow, where the first plan changed |
| [settings.md](settings.md) | Every file ccx writes, setting, shortcut, flag and environment variable |
| [releases.md](releases.md) | Versioning, automatic GitHub releases, self-update |
| [wiki/README.md](wiki/README.md) | Code map generated from `Cargo.toml` and `//!` docs; `cargo run -p wiki -- --check` fails on drift |

Preview screenshots: `powershell -File tools\screenshot.ps1 -Out shots\x.png -Scenario simple -Prompt "hi" [-Theme light] [-Keys "^,"] [-Size 1040x780] [-Build]`
runs ccx against the mock claude (no tokens, isolated settings with `-Theme`) and saves the window as a PNG. It builds
into `target-shot\` the first time. `shots\` is gitignored.

## Design (what is built)

| File | Covers |
|---|---|
| [design/token-saving.md](design/token-saving.md) | Output filter, token ledger, tips, efficiency guide |
| [design/telemetry.md](design/telemetry.md) | Plan: optional telemetry, off by default, asked once on first start (not built) |
| [design/interface.md](design/interface.md) | Layout, visual rules, rewind, brand mark |
| [design/terminal.md](design/terminal.md) | Side terminal and the Run button on shell code blocks (M8.0 to M8.2) |
| [design/sessions.md](design/sessions.md) | Several live sessions, idle exit, background efficiency, accounts, Remote Control, WSL |
| [design/automation.md](design/automation.md) | Queue, drafts, tray, workflows, retro loop (W1 to W6) |
| [design/agents.md](design/agents.md) | ChatGPT (Codex) beside Claude: what a ChatGPT session has, driver, saved conversations, logins, messages, guards, local models (M15) |
| [design/benchmark.md](design/benchmark.md) | Outcome benchmark: past commits redone and scored, one setup against another (M10.0) |
| [design/features.md](design/features.md) | Theme, prompts, git, search, usage, permissions, extensions, branches, routing (X0 to X10) |
| [design/agent-tools.md](design/agent-tools.md) | The flaky-test note after a failed run, and `ccx check` (A1, A2) |

## Findings (verified facts and measurements)

| File | Covers |
|---|---|
| [findings/cli-protocol.md](findings/cli-protocol.md) | `claude` and `cswap` behaviour observed from real runs |
| [findings/measurements.md](findings/measurements.md) | Performance, time breakdown, quality events, A/B results |
| [findings/usage-audit-2026-12-07.md](findings/usage-audit-2026-12-07.md) | Usage per prompt, ccx against plain Claude Code, from transcripts |
| [findings/usage-audit-2026-12-10.md](findings/usage-audit-2026-12-10.md) | Where usage cuts are still lacking, 12-08 to 12-10 |
| [findings/usage-audit-2026-12-13.md](findings/usage-audit-2026-12-13.md) | Interference unchanged, worktree sessions flagged less, where live turns go |
| [findings/improvement-measure-2026-12-11.md](findings/improvement-measure-2026-12-11.md) | Why the self-improvement before/after figure is unreliable |
| [findings/escaped-bugs-2026-12-27.md](findings/escaped-bugs-2026-12-27.md) | How many of this repository's fixes trace to a recent change and its session |
| [findings/answers-2026-12-27.md](findings/answers-2026-12-27.md) | What users answer when asked, and why repeated choices are not counted in code |
| [findings/codex-exec-retro-2026-12-18.md](findings/codex-exec-retro-2026-12-18.md) | `codex exec` as a retro runner: strict schema, model choice, output shape |
| [findings/m15-spikes-2026-12-18.md](findings/m15-spikes-2026-12-18.md) | Live Codex app-server run and Claude Code on Ollama (blocked by chat template) |
| [findings/codex-live-approvals-2026-12-18.md](findings/codex-live-approvals-2026-12-18.md) | Live Codex approvals, deny, interrupt and mode change |
| [findings/codex-live-patch-image-2026-12-19.md](findings/codex-live-patch-image-2026-12-19.md) | Live Codex file patch (`fileChange` approval carries no paths) and image turn |
| [findings/m15-chatgpt-2026-12-21.md](findings/m15-chatgpt-2026-12-21.md) | ChatGPT sessions live: rewind, plan mode, committing from the sandbox, worktrees, messages; second logins; Ollama through Codex |
| [findings/free-reset-signal-2026-12-23.md](findings/free-reset-signal-2026-12-23.md) | `/limit-reset` and `/usage-credits`: the CLI's `get_usage` reply has a reset slot (`cedar_ember`), null with none held |
| [findings/codex-commit-guard-2026-12-19.md](findings/codex-commit-guard-2026-12-19.md) | The commit guard on Codex's shell tool: fires, warns, costs about 4 ms per call |
| [findings/codex-async-question-2026-12-28.md](findings/codex-async-question-2026-12-28.md) | Codex's `request_user_input_async` does not wait: the turn goes on and the model picks for itself |
| [findings/big-reads-2026-12-10.md](findings/big-reads-2026-12-10.md) | What big whole-file reads cost (M10.5 replay) |
| [findings/test-wait-2026-12-12.md](findings/test-wait-2026-12-12.md) | Where the wait for `cargo test --workspace` goes |
| [findings/commit-mine-real-claude-2026-12-11.md](findings/commit-mine-real-claude-2026-12-11.md) | `ccx commit-mine` partial commits and shell-edit splits with a real `claude` |
| [findings/retro-review-2026-12-18.md](findings/retro-review-2026-12-18.md) | What retros produced, which rejections point at ccx, what is built |
| [findings/retro-audit-2026-12-24.md](findings/retro-audit-2026-12-24.md) | Retro outcomes 12-18 to 12-24, wrong bulk-output refusals, auto mode and rewriting hooks |
| [findings/retro-audit-2026-12-25.md](findings/retro-audit-2026-12-25.md) | What a retro is given and pays for: MCP schemas, compaction text as evidence, searches counted as failures |
| [findings/retro-audit-2026-12-26.md](findings/retro-audit-2026-12-26.md) | Successful turns taken as failed, merges given up, rules removed on loose matches |
| [findings/agent-tools-2026-12-26.md](findings/agent-tools-2026-12-26.md) | Commands an agent could call, tried live: flaky-test note, scoped tests, a check of what a commit claims, a helper that reads code |
| [findings/self-audit-2026-12-27.md](findings/self-audit-2026-12-27.md) | The weekly check of ccx's own records, replayed on past weeks |
| [findings/file-map-2026-12-28.md](findings/file-map-2026-12-28.md) | Naming a task's files from earlier sessions: replayed, not worth building |
| [findings/routines-2026-12-28.md](findings/routines-2026-12-28.md) | Runs of commands repeated across sessions, in four projects |
| [findings/earned-2026-12-28.md](findings/earned-2026-12-28.md) | Whether the bulk-output refusal, read-dedup and the output filter pay, on 30 days of sessions |
| [findings/failures-2026-12-28.md](findings/failures-2026-12-28.md) | Which failures of this repository come back often enough for a retro of their own |
| [findings/memory-prompt-2026-12-29.md](findings/memory-prompt-2026-12-29.md) | Why pinned sessions stopped on a prompt for every memory write, and how the CLI names memory folders |
| [findings/self-improvement-2026-12-29.md](findings/self-improvement-2026-12-29.md) | What accepted changes, checks and tasks have done so far, and what retros cost now |
| [findings/self-audit-2026-12-30.md](findings/self-audit-2026-12-30.md) | Both self-audits run and checked by hand: old findings, warnings that could not be followed, work never merged |
| [findings/installers-2026-12-31.md](findings/installers-2026-12-31.md) | **Install for me** run on a sandbox profile: the official `claude`, `uv` and `claude-swap` installers, hidden |
| [findings/tool-time-2027-01-01.md](findings/tool-time-2027-01-01.md) | Where two weeks of tool time went, and what made this repository's test run faster |
| [findings/faster-2027-01-02.md](findings/faster-2027-01-02.md) | What ccx's hooks, a cold start and searches through rtk cost, before and after |
| [findings/health-records-2027-01-02.md](findings/health-records-2027-01-02.md) | What the check of ccx's own records could not see, and what ccx now measures about itself |
| [findings/bulk-output-cat-2027-01-02.md](findings/bulk-output-cat-2027-01-02.md) | Why a big `cat` is no longer refused: what sessions fetched after each refusal |

## Roadmap (unfinished)

Everything not built, not verified or not measured is in [roadmap/](roadmap/README.md), and nowhere else.

## Keeping this tidy

- A design doc describes what exists. When something ships, move it from `roadmap/` to its design doc.
- A finding is a dated fact with how it was obtained. Plans do not go in findings.
- IDs (M milestones, X features, W automation, Q quality, V speed) are stable: code comments and commits cite them.
- The original design write-ups that were replaced by "as built" text are in git history (before December 2026's docs
  rework).
