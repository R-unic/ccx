# ccx

Personal native-Rust (GPUI) front end for the `claude` CLI and `cswap`. Status: **Milestones 2, 3, 4 and 4b done** (streaming chat; permissions, tool cards, diffs, checkpoints, rewind; environments, session history, search, rename, idle-exit). M4b (several live sessions, badges, process cap) is built; both await owner review and a screenshot pass of the sidebar. The M2.5 UI pass is done except the final light/narrow screenshot review.

- `docs/00-milestones.md`: handoff guide and milestone status (read first)
- `docs/01-findings.md`: environment, verified CLI protocol, cswap, measurements (M1 and M2 notes)
- `docs/02-architecture.md`: plan, plus "As built in M2" deviations
- `docs/05-feature-plan.md`: planned post-M3 features (live Claude-editable settings, search, analytics, git, and more)
- `docs/07-automation-and-shell.md`: workflows (W5 core built) and the self-improvement loop (W6: manual retro → Improvements inbox built), message queue, drafts, tray, Task Manager grouping
- `fixtures/`: recorded real output (`claude/`, `cswap/`), emails scrubbed
- `crates/`, `tools/mock-claude`: the workspace
- `proto/`: M1 GPUI feasibility prototype (not part of the workspace)

## Run the app

C: is nearly full, so build output goes to D: (set in `.cargo/config.toml`).

```powershell
cargo build --release -p ccx-app -p mock-claude
D:\ccx-target\release\ccx.exe                                   # real claude CLI, current folder
D:\ccx-target\release\ccx.exe --mock --scenario stream:300      # mock, no tokens
cargo test --workspace
```

Logs go to `%APPDATA%\ccx\logs\ccx.log`. Raise detail with `--log debug` (or `CCX_LOG=debug`), see `docs/01-findings.md` (M5 notes).
`--mock` also uses `mock-cswap`, so the Accounts card works without touching a real account.

Measure memory while it runs (private working set, MB):

```powershell
(Get-Counter '\Process(ccx)\Working Set - Private').CounterSamples.CookedValue / 1MB
```

## Rebuild and relaunch (Claude edits ccx from inside ccx)

Run `ccx.exe --hot` from a release/debug build of this checkout and ask Claude to change the app. When a turn that edited the source ends, ccx builds in the background, then reopens itself on the same session and window. A failed build keeps the old window and sends the compiler errors back to Claude (up to 3 tries). `Ctrl+Shift+R` rebuilds on demand. Parked background sessions are not carried over; reopen them from the sidebar. Code: `crates/ccx-app/src/hot.rs`.
