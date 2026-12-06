# ccx

Personal native-Rust (GPUI) front end for the `claude` CLI and `cswap`. Status (2026-12-05): **M2, M3, M4 and M4b done; M5 (accounts, auto-switch, usage-limit modal) built, first slice awaiting owner review; M6 in progress (measured baseline, install script); M7 (new sessions from a Remote Control prompt) built, awaiting a phone test.** Also built: output filter and token ledger (`03`), message queue, drafts, tray and the retro-to-inbox improvement loop (`07`), live `theme.json` theming. The M2.5 UI pass is done except the light/narrow screenshot review. Everything else in `docs/05-feature-plan.md` is still plan.

- `docs/00-milestones.md`: handoff guide and milestone status (read first)
- `docs/01-findings.md`: environment, verified CLI protocol, cswap, measurements (M1 and M2 notes)
- `docs/02-architecture.md`: plan, plus "As built" deviations
- `docs/03-token-saving.md`: output filter and token ledger (built), the rest of the token-saving plan
- `docs/04-ui-pass.md`: M2.5 UI pass design (built)
- `docs/05-feature-plan.md`: post-M3 feature plan X0 to X10, with a built/not-built table at the top
- `docs/06-multi-session.md`: M4b design (built)
- `docs/07-automation-and-shell.md`: message queue, drafts, tray, Task Manager (W1–W4 built), workflow runner (W5 built: runs are sessions, triggers, budget guard) and the self-improvement loop (W6: manual retro → Improvements inbox built)
- `fixtures/`: recorded real output (`claude/`, `cswap/`), emails scrubbed
- `crates/`, `tools/` (`mock-claude`, `mock-cswap`, `install.ps1`, `measure.ps1`): the workspace and its scripts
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

## Install

```powershell
cargo build --release -p ccx-app
powershell -File tools\install.ps1      # %LOCALAPPDATA%\Programs\ccx\ccx.exe + src\ + Start menu shortcut
```

The installer ships the pre-built `ccx.exe` (runs out of the box) and a copy of the source in `src\` beside it. Ask Claude inside ccx to change ccx ("add X, then hot reload ccx"): it edits `<install>\src`, ccx builds there with cargo and swaps the new exe in. Rebuilding needs Rust (rustup.rs); running does not. `-Zip out.zip` makes a portable bundle, `-Uninstall` removes it.

## Rebuild and relaunch (Claude edits ccx from inside ccx)

Run `ccx.exe --hot` from a release/debug build of this checkout and ask Claude to change the app. When a turn that edited the source ends, ccx builds in the background, then reopens itself on the same session and window. A failed build keeps the old window and sends the compiler errors back to Claude (up to 3 tries). `Ctrl+Shift+R` rebuilds on demand. Parked background sessions are not carried over; reopen them from the sidebar. Code: `crates/ccx-app/src/hot.rs`.
