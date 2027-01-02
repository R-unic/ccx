# Measurements

Recorded on the dev PC: Ryzen 5 5600X, RTX 3060 Ti, 16 GB, Windows 11 Home. Memory is **private working set** unless
said otherwise. Sections are dated; where two disagree the newer one holds. Targets are in
[../handoff.md](../handoff.md); misses and unmeasured items are in [../roadmap/performance.md](../roadmap/performance.md).

## Environment (2026-12-05)

| Item | Result |
|---|---|
| Rust | 1.98.0 stable, `x86_64-pc-windows-msvc` |
| MSVC | VS 18 BuildTools, MSVC 14.51 (links fine) |
| `claude` | 2.1.336, `C:\Users\Riley Peel\.local\bin\claude.exe` (a real `.exe`, not a `.cmd` shim) |
| `cswap` | 1.4.0, `C:\Users\Riley Peel\.local\bin\cswap.exe` (also a real `.exe`) |
| **Disk** | **C: has only ~3.9 GB free.** D: 313 GB, E: 65 GB. GPUI release build needs several GB, so build with `CARGO_TARGET_DIR=D:\ccx-target`. The cargo registry (1.3 GB) is on C:. |
| Windows SDK `fxc.exe` | Not found, but GPUI 0.2.2 builds and runs without it |
| Official app | Claude desktop is installed (Electron, `AnthropicClaude\app-18.35363.2`) and running |

Path hazard: `$env:TEMP` expands to the 8.3 short form (`C:\Users\RILEYP~1\...`). Claude Code then keys history by that
spelling, so the same folder appears as two project dirs (`C--Users-Riley-Peel-...` and `C--Users-RILEYP-1-...`).
The app must canonicalise paths (`dunce::canonicalize` / `GetLongPathNameW`) before using them as environment ids.

## ccx against the official app, repeated (2026-12-12, current)

`powershell -NoProfile -File tools\measure_apps.ps1 -Runs 8 -SettleSeconds 45 -IdleSeconds 30`. No prompt was sent. Each
run launches one app, times its first visible window from outside, waits 45 s, then reads private working set and CPU over
the whole process tree for 30 s. The three arms are interleaved. Official app 18.35363.2, launched from its `app-*` folder;
ccx release build of 2026-12-12 20:00 with `--mock`. System load at launch read 0 to 37 %.

| Median of 8 (min to max) | Official app | ccx, 2,000 rows | ccx, empty |
|---|---|---|---|
| First visible window | 0.73 s (0.61 to 1.47) | 0.56 s (0.54 to 0.60) | 0.59 s (0.55 to 4.73) |
| Private working set, idle | 717 MB (702 to 759) | 37 MB (37 to 39) | 35 MB (34 to 36) |
| Processes | 10 or 11 | 1 | 3 (with the pre-warmed mock `claude` and `conhost`) |
| Idle CPU, one core | 31 to 37 % in runs 1 to 4, 1.9 to 2.4 % in runs 5 to 8 | 0.52 % (0.21 to 1.25) | 3.0 % (0.9 to 3.8) |

- **The 2.45 s startup of 2026-12-06 was a single launch and does not repeat.** With a warm file cache the two apps show a
  window in about the same time. A window is not loaded content: when either app finished drawing was not measured here.
- Memory is the stable difference, about 19 to 1. It excludes `claude` CLI children, which neither app had running
  (ccx-empty's is the small mock).
- The official app's idle CPU fell into two groups and the cause is not known, so no CPU comparison is claimed.
- The 4.73 s run of empty ccx is one outlier in 8; not explained.

## ccx against the official app (M6, 2026-12-06)

| Metric | ccx | Official app (18.35363.2) | Target |
|---|---|---|---|
| Cold start to first frame / window | median 0.76 s (0.65 to 0.86), 8 runs | 2.45 s to main window (1 run) | < 1 s: met |
| Private working set, idle | 32.7 to 33.8 MB, 2,000 rows, 1 process | 762 MB, 10 processes (1,076 MB / 18 processes 12 s after launch) | < 150 MB: met |
| Idle CPU, settled | minimized 1.48%, visible 2.03% of one core (20 s, system CPU 10 to 19%) | 1.41% of one core (75 s after launch, system CPU 4%); 68% in the first 40 s | ~0%: **miss** (about the official app's level) |

- ccx idle CPU on a loaded machine (system 27 to 100%) read 1.0 to 2.6%; only the quiet-machine pair above is comparable. The `--stats` counter shows 0 to 2 draws/s while CPU stays above 1%, so what is left is not window redraws; per-thread sampling puts it on one thread (main). Proposal unchanged: cache the transcript view so the caret blink does not redraw the list, then re-sample with a per-thread profile.
- Live sessions (mock `claude`, ccx's own cost): 1 session 39.7 MB, 2 sessions 36.7 MB, 4 sessions 43.4 MB.
- Real `claude` children, observed on the running ccx: 154 to 200 MB private each (a debug-build ccx parent at 338 MB). Four live sessions are about 0.7 GB plus ccx, against 0.76 GB for the official app with no session running. The cap of 4 plus idle-exit stays the guard.
- **Not measured:** session switch time with 2,000 messages, scroll and streaming fps (needs interactive input; the mock stream is too short, 48 draws/s during a one-second burst). The official-app numbers are one launch; the app was closed afterwards and nothing of it was left running.

## Re-run of `tools/measure.ps1` (2026-12-09)

`powershell -NoProfile -File tools\measure.ps1` with defaults (2,000 rows, 8 runs, 15 s idle), release build from
00:39 (one commit older than `master`), `--mock`, so no tokens and no real account. The machine was busy: the CPU load
counter read 100 % just before the run, and another ccx was running. Treat it as a rough check, not a replacement for
the quiet-machine numbers above.

| Metric | Result | Earlier (2026-12-06) |
|---|---|---|
| Cold start to first frame, 8 runs | median 1.01 s (0.65 to 1.23) | median 0.76 s (0.65 to 0.86) |
| Private working set, idle, 2,000 rows | 36.0 MB | 32.7 to 33.8 MB |
| Idle CPU, 2,000 rows, 15 s | 0.21 % of one core | 1.04 % (minimised), 2.03 % (visible) |
| ccx private working set, 1 / 2 / 4 mock sessions | 53.1 / 41.8 / 48.2 MB | 39.7 / 36.7 / 43.4 MB |

- Cold start slowed to a median just over the 1 s target. The best run (0.65 s) equals the earlier best and the
  first runs were the slowest, so a busy machine or the AV scan is the likely cause, but it was not isolated. Repeat on a
  quiet machine before calling it a regression.
- Idle CPU read far below the earlier 1 to 2 %. This script's idle window may not be the same state (focus, minimised)
  as the earlier samples and the load made it noisy, so it is **not** evidence that the idle-CPU miss is fixed.
- Memory stays far under 150 MB. The 1-session figure (53.1 MB) is above the 2-session one, which points to noise in a
  single sample, not a per-session cost.
- Still not measured: session switch with 2,000 messages, scroll and streaming fps, total memory with real `claude`
  children (the last two need interactive input or tokens).

## Idle CPU bisect (2026-12-06)

`--stats` at idle showed 2 to 2.5 full-window draws per second with nothing happening: the composer's caret blink
(530 ms phase) called `cx.notify()` even when the window was minimised or unfocused, and a draw with 2,000 rows costs
about 8 ms. Fix: the blink task skips the notify while `ui::window_active()` is false. Idle CPU (2,000 rows, minimised,
15 s): 1.88% (same machine, same day, before) to 1.04% of one core. Cold start 0.53 to 0.56 s, private working set 32 MB.

## Cost of a frame on a real profile (2026-12-09)

Question: why did ccx read 25 to 50% of a core during a turn? How obtained: a release build with a throwaway timer in
`render()` (not committed), run with `--mock --stats` on the owner's real profile, window focused, 2 s averages.

- **Truly idle is fine.** After startup the window drew 0 to 3 frames/s and the process used 1.3% of one core.
- **Anything live redraws the whole window at 21.4 frames/s**: a spinner, the activity glow, or the pulsing dot on a
  working session in the sidebar (any session, also another ccx window's). 21.4 is the 33 ms ticker rounded up to three
  Windows timer ticks (3 × 15.6 ms). On the real profile with a stale `ccx.exe`, one such window read 52.7% of a core
  (24 ms per frame); an empty profile read 6.4% at the same rate.
- **`render()` itself took 14 to 17 ms per call on the real profile, 2 ms on an empty one.** Per section (µs, real
  profile): sidebar 60 to 420, the other context-panel cards each under 250 except processes (240 to 1,750), and
  **the Improvements card 11,100 to 11,600**. It matched 25 proposals against the open folder with `project_of`, which
  reads `<folder>\.git` and canonicalises the path, three passes per frame.
- **Fix** (`perf(improve)`): the counts are kept until the inbox or the folder changes (30 s at most). With it
  `render()` averaged 0.8 ms in the first 2 s (170 frames) and 2.5 ms in a later 2 s window; the card took 13 to 27 µs.
- **Not measured:** the whole-process CPU of a live turn on the real profile after the fix (a mock turn there would
  write into the owner's history index). On an empty profile with the panel open, process CPU of old and fixed builds
  overlapped (1.8 to 11% over 12 s windows, 21.4 frames/s both) and cannot tell them apart. The saving per live frame is
  about 16 ms (measured as above); times 21 frames/s that is about a third of a core, but that product was not measured
  end to end.
- **Still open:** `processes_section` (up to 1.75 ms), and the 21 frames/s itself: a pulsing dot redraws the whole
  window for a few pixels (see [../roadmap/performance.md](../roadmap/performance.md)).

## Several live sessions (M4b P4, 2026-12-05)

`tools/measure.ps1` section 3, release build, `--mock` (so the child `claude` is the tiny mock: ccx's own cost per
session, not the real CLI's). `CCX_BENCH_SESSIONS=N` with `--auto-prompt` starts N sessions. 2,000 rows loaded.

| Live sessions | ccx private working set | child processes (incl. mock-cswap) |
|---|---|---|
| 1 | 37.8 MB | 2 |
| 2 | 37.5 MB | 3 |
| 4 | 39.4 MB | 5 |

ccx itself costs about 0.5 MB per extra session, so the app budget (< 150 MB) is not what limits the cap of 4. The real
limit is the `claude` processes (each is a Node-sized process, hundreds of MB in a busy session), which this mock run
does not show; the cap of 4 and idle-exit stay the guard. Not measured: session-switch time (the switch is a field swap,
no I/O, but unmeasured) and total memory with real `claude` children. The idle CPU of this run (5%) was taken while
another build was running and must not be compared with the 1.46% above; repeat on a quiet machine.

## Window cost with 1, 2, 4 and 8 streaming sessions (M9.0, 2026-12-21)

Question: do parked sessions slow the window? How obtained: `tools\measure_sessions.ps1` (new), release build, `--mock
--scenario stream:4000 --delay-ms 5`, `CCX_BENCH_SESSIONS=N` with the window open (focus not controlled) on a machine
that other sessions were also building on. Each session streams about 200 text deltas a second for 20 s; the first is on screen, the rest are
parked. Numbers come from `--stats` windows of 2 s (new: median and longest of `render`, `pump` and `pump_parked`, and
UI wakes a second); the startup window and the idle tail are dropped. CPU is the whole process over 12 s of streaming.
`pump` runs inside `render`. Two runs before the fix, one after (ms, p50 / longest):

| Sessions | Redraws/s | Render, before (2 runs) | Render, after | Pump, after | Parked, after | CPU of one core |
|---|---|---|---|---|---|---|
| 1 | 121 to 147 | 0.9 / 19, 0.9 / 18 | 1.1 / 24 | 0.05 / 12 | 0 | 102 to 105 % |
| 2 | 125 to 148 | 0.9 / 28, 0.9 / 27 | 0.9 / 22 | 0.06 / 9 | 0.01 / 7 | 102 to 107 % |
| 4 | 120 to 147 | 1.0 / 56, 0.9 / 37 | 0.9 / 15 | 0.07 / 10 | 0.02 / 7 | 106 to 107 % |
| 8 | 106 to 126 | 1.1 / 84, 1.0 / 62 | 1.4 / 24 | 0.15 / 12 | 0.06 / 11 | 109 to 111 % |

- **Parked sessions cost almost nothing per frame.** Draining all seven parked sessions takes 0.06 ms at the median
  (11 ms at worst, one session's heavy event). Redraws and wakes a second do not rise with the session count: they
  follow the visible session's stream. The window uses about one core while a session streams 200 deltas a second,
  at any count, so the cost is the visible stream (render is about 13 % of a core; the rest is not broken down).
- **M9.3 would not help here** (it would cut redraws caused by parked sessions, and there are none to cut), and it is
  dropped unless a profile with real, slower sessions shows otherwise. M9.4 and M9.5 were **not exercised**: this
  scenario edits no files and the mock reads its input at once.
- **Found: the Processes card froze the window for 20 to 100 ms every 3 s.** The longest frame grew with the session
  count (19 to 84 ms) and sat outside `pump`. A probe in `render` (not committed) put it in `context_panel`, and in
  `processes_section`: it walked every session's process tree on the UI thread each 3 s, **also while the card was
  folded** (it is by default). Fix (`perf(panel)`): a folded card walks nothing, and an open one refreshes on its own
  thread. Longest frame with 4 and 8 sessions fell to 15 and 24 ms. Not measured: the card unfolded (the card
  stays folded in this run), so the thread path is covered by a unit test and by reading the code only.
- **Found, not fixed: starting a session blocks the UI thread.** The startup window of the 8-session run had a
  `pump` of 1.1 to 1.6 s: `CCX_BENCH_SESSIONS` spawns seven sessions inside one pump, about 0.15 to 0.2 s each with
  the mock. Not measured with a real `claude`, nor for one session started by hand.
- **Not measured:** session switch latency and input delay (both need input), and any of this with real `claude`
  children.

## ccx against the desktop app: Claude's speed (2026-12-07)

Both apps drive the same `claude` CLI (ccx: `~/.local/bin/claude.exe` 2.1.337; the app bundles 2.1.335), so
generation speed is the server's. The question was whether ccx's spawn flags, hooks or event path slow Claude down.

**Transcripts** (`python -I tools/usage_audit/speed.py 2026-11-29`): main-thread responses, grouped by `entrypoint`
(`claude-desktop` vs `sdk-cli`, sessions with 2+ typed prompts), only on days both groups have data (2026-12-05 and
12-06), Sonnet 5.5. Observational: the work differs.

| Median | Desktop app | ccx |
|---|---|---|
| Output tokens/s (responses of 200+ tokens, incl. time to first token) | 116 (n=2,251) | 113 (n=1,442) |
| Typed prompt to first content block | 2.56 s (n=177) | 2.59 s (n=170) |
| `Read` call (tool_use to tool_result) | 0.084 s (n=221) | **0.162 s** (n=293) |
| `Grep` call | 0.204 s | 0.147 s |
| `Bash` call | 1.144 s | 1.086 s |

Generation and first-block time are the same within noise. The one measurable ccx cost was `Read`: about 80 ms more,
from the read-dedup `PreToolUse` hook.

**Hook cost, direct** (no tokens; .NET `Process` start with piped stdin, 15 runs, release build):
`ccx.exe hook new-session` median 24.8 ms, `ccx.exe hook read-dedup` 23.5 ms, `findstr.exe` 28.5 ms, Git
`bash.exe -c true` 68.6 ms. Through Git Bash as the CLI runs them: 88 to 92 ms each. So the binary is not the cost
(it starts as fast as a system tool); the CLI's shell wrapper is, and a hook can only be made cheaper by not running.

**ccx's event path**: stdout is read on its own thread in 64 KB reads, one wake per burst, drained on the next frame;
nothing the CLI waits on (permission answers) is delayed by the 150 ms background-wake limit, since every answer is the
user's click.

**Changes made:** read-dedup off by default (it cost ~80 ms per Read to save 0.6% of Read tokens), and the
new-session hook (~90 ms before every prompt) only in sessions with Remote Control on. Not re-measured after the
change: needs a few days of ccx transcripts, then re-run the script.

## Where session time goes (V0.2, 2026-12-06)

Produced by `ccx speed-report`; raw output in `speed-report-2026-12-06.txt`.

| Bucket | Time | Share |
|---|---|---|
| Model (first block + generation) | 339 h | 52% |
| Tools (incl. permission waits) | 175 h | 27% |
| Human wait between turns | 137 h | 21% |

The scan takes 7 s (release build; acceptance was under 60 s). **The plan's prior is not confirmed: human wait is the smallest bucket, generation is the largest.** About 14 h of the tool bucket is `AskUserQuestion` (310 calls, median 1.3 min) and `ExitPlanMode` (47 calls), which are also human waits, so human time is about 151 h (23%) and real tool time about 161 h (25%). Bash is 136 h of the tool time: `python` 34 h (p95 1.8 min), `gradlew` 9 h, `dotnet test` 5.8 h, `cargo test` 3.6 h (p95 2.9 min). 4,517 adjacent single read-only calls could have been one turn; 13,200 of 77,694 tool turns were already parallel. Not recoverable from transcripts: permission wait (no request record), time to first token (the model bucket includes it). Both need a live recorder (V0.3).

## Claude's speed with overlapping sessions (M9, 2026-12-06)

A one-off scan of every transcript in `~/.claude/projects` (about 94,000 responses, 116,000 tool calls), mostly from the
official desktop app. "Overlap" is the number of transcripts, subagents included, busy at the middle of the response or
call. It is observational: the work differs between the groups.

| Median | 1 | 2 | 3 | 4-5 |
|---|---|---|---|---|
| Output tokens/s, Sonnet 5.5 (responses of 200+ tokens) | 120 | 121 | 121 | 119 |
| Output tokens/s, Opus 5.5 | 96 | 98 | 96 | 98 |
| API errors per 100 responses | 0.06 | 0.07 | 0.03 | 0.17 |
| `Read` seconds | 0.02 | 0.04 | 0.06 | 0.02 |
| `Grep` seconds | 0.10 | 0.12 | 0.14 | 0.13 |

- `Edit` and `Write` in auto mode (main session): median 0.11 s alone, 0.80 s overlapping (p75 2.15 and 2.86 s). In
  bypass mode: 0.02 and 0.03 s. So it is not disk or CPU contention; the cause is not known.
- The `Bash` PreToolUse hook (`rtk`): median 80 ms alone, 110 ms overlapping (p90 123 and 314 ms).

**Priority**, a CPU-bound Python loop, five runs each, with the machine already busy (load 100 % after the run), so
treat it as rough:

| Priority | Median | Best |
|---|---|---|
| Normal | 5.65 s | 5.21 s |
| Below normal | 6.99 s | 5.48 s |
| Below normal and EcoQoS (a parked session) | 7.45 s | 6.24 s |

## What other sessions' work costs (conflict guard baseline, 2026-12-08)

`python -I tools/usage_audit/interference.py [SINCE]` over the main transcripts in `~/.claude/projects` (`%TEMP%` folders
left out). A response is flagged when a sentence of its text, thinking or a tool description names another (or a
parallel, concurrent, different) session, a different Claude instance, or someone else's edits. Its category comes from
words in that sentence. An episode is a prompt's run from its first flagged response to its last. The bounds: flagged
responses only (lower), the whole run (upper; it can include real work in between). Weighted tokens are as in the
[usage audit](usage-audit-2026-12-07.md). A 2026-12-08 read of 8 sample sentences per category found them on topic,
apart from a few loose "other mention" ones. The scan is a regex, so treat the counts as rough.

| | All history | Since 2026-12-06 (ccx) |
|---|---|---|
| Transcripts / responses | 1,868 / 92,344 | 282 / 6,180 |
| Episodes (transcripts with one) | 995 (519) | 203 (143) |
| Flagged: commit or staging / same files / broken build / lock or port / other | 791 / 570 / 121 / 65 / 396 | 296 / 146 / 24 / 43 / 85 |
| Responses per episode, flagged / whole run (mean) | 2.0 / 5.7 | 2.9 / 6.7 |
| Weighted tokens per episode, flagged / whole run (mean) | 55K / 181K | 57K / 136K |
| Wall time per episode, median / mean | 7 s / 256 s | 24 s / 229 s |
| Share of all weighted tokens, flagged / whole run | 1.6 % / 5.2 % | **10.4 % / 24.8 %** |

Collisions seen in tool results since 2026-12-06: 13 `cargo` "Blocking waiting for file lock", 11 files in use (os
error 32 or 5), 7 edits refused because the file had changed.

Since ccx became the daily driver, with many sessions in one checkout, about half of all transcripts have an
episode, and between a tenth and a quarter of the weighted tokens go to them. Each episode costs at least about 57K
weighted tokens, roughly two responses at that context. A guard that removes one episode pays for many hook runs, which
cost process time but no tokens unless they fire. Re-run the same command after two weeks with the guard on and compare.

**Ports and servers (2026-12-10).** The same scan since 2026-12-06 (414 transcripts) now splits "lock or port": of 75
flagged responses, 2 matched a port or server word, and both were about porting code. No tool result showed a port
already in use. So the group is build locks and other contention, and dev server sharing (multi-session step 8) has no
episode to remove.

### The guard after 17 days (2026-12-25)

`interference.py` by period (all projects, same method) and `guard_report.py 2026-12-08`. The task mix differs between
periods and worktree sessions, separate copies for a busy folder and the guard all changed, so no single cause is
claimed.

| Period | Transcripts | Flagged share (whole runs) | Commit/staging share of responses | Broken-build responses |
|---|---|---|---|---|
| 12-08 to 12-10 | 156 | 9.7 % (40.2 %) | 3.9 % | 11 |
| 12-11 to 12-13 | 148 | 12.4 % (33.5 %) | 6.0 % | 11 |
| 12-14 to 12-17 | 79 | 5.5 % (10.2 %) | 2.3 % | 2 |
| 12-18 to 12-21 | 160 | 2.8 % (20.3 %) | 1.0 % | 13 |
| 12-22 to 12-25 | 62 | 4.3 % (21.3 %) | 2.1 % | 4 |

- **Guard log, 12-08 to 12-25:** 556 sessions; 73 commits refused and 89 warned; 43 edit warnings; 78 builds waited, 77
  were advised and 91 redirected (142.7 min of lock waits in all). Since 12-22: 3 commit warnings, 1 edit warning and
  no lock wait in 56 sessions.
- **`ccx commit-mine`:** 49 runs: 34 committed, 5 partial, 10 refused (20 %, against 31 % before partial commits). After
  12-11: 4 committed, 1 partial, none refused.
- **Redirected builds** all ran: 58 results after a redirect note, 45 clean and 13 with ordinary compile errors, none
  refused by auto mode. (Corrected 2027-01-02: 4 of them ran in the shared output after all, because the rtk hook's
  command replaced ccx's; [finding](faster-2027-01-02.md#two-hooks-that-rewrite-one-call).)
- **Worktree branches:** no session among 56 worktree transcripts since 12-18 switched to or committed on `master` in
  the main checkout; merging `master` into the worktree branch is what they do.
- **A plain `git commit` of a shared file** (warned only as it runs): 3 warnings since 12-22, so refusing it once is not
  worth building.
- **What recent mentions are about** (12-22 to 12-25, sample sentences): mostly leaving another session's files alone.
  A recurring one is an uncommitted `CLAUDE.md` change, which is what accepting a retro line left behind: 29 responses
  in 15 of 222 transcripts since 12-18 name it with another session or an edit (0.4 % of weighted tokens), and 32
  transcripts saw it modified in `git status`.
- **Hook processes:** the build lock had one entry per build rule (12, on four events). For a command the CLI cannot
  parse all of them start: since 12-22, 26,441 lock hook runs against 3,185 shell calls, and 1,472 seconds in which one
  session started exactly 12.

### One build hook per call (2026-12-25)

`ccx hook build-lock` (release, `APPDATA` redirected) on a command that is no build, 30 runs each, started through Git
Bash as the CLI starts a hook, on this PC with other sessions open:

| Hooks started at once | Median | p90 |
|---|---|---|
| 1 | 50 ms | 56 ms |
| 12 | 143 ms | 208 ms |

Started directly, without the shell: 20 ms and 70 ms. With one unfiltered entry per tool and `async` releases, a
command the CLI cannot parse waits for one hook (50 ms) where it waited for twelve before the call and twelve after
(about 290 ms), and a plain command gains one hook before the call, which runs beside the user's other `PreToolUse`
hooks, and none that it waits for after. Since 12-22 there were about 8 lock hook runs per shell call; there are now 2.
The CLI's own scheduling was not timed.

### A build output per separate copy (2026-12-25)

`cargo nextest run -p ccx-git -p ccx-workflow -p ccx-app` into an empty `CARGO_TARGET_DIR`, debug, while other sessions
built: **5 min 48 s** to the end of compilation (folder creation to cargo's last write) and **3.3 GB**. D: had 41 GB
free before and 37 GB after. A whole-workspace build would cost more.

### Cost of the guard and build lock (2026-12-08)

`python -I tools/guard_bench.py <release ccx.exe> 30`: 30 runs per path on this PC, a throwaway repo, `APPDATA`
redirected. Times include ccx's process start and exit, but not the CLI's own cost of starting a hook through its
shell. That part is the same for every hook: the `rtk` hook measured 80 ms median in all, above.

| Path | Median | p90 | Says |
|---|---|---|---|
| Process start only | 30 ms | 35 ms | |
| Edit, record (after) | 31 ms | 35 ms | |
| Edit, check, nobody else (before) | 30 ms | 34 ms | |
| Edit, check, another session's edit (2 git calls) | 152 ms | 188 ms | context, about 60 tokens |
| `git commit` of own files, other sessions in the ledger | 85 ms | 94 ms | |
| `git commit` taking another's file | 223 ms | 273 ms | refusal, once |
| Build lock, take uncontended / release | 39 / 36 ms | 51 / 43 ms | |
| Shell edit ledger, open window (before, async) | 35 ms | 55 ms | |
| Shell edit ledger, `git status` and record one file (after, async) | 112 ms | 154 ms | |

The shell edit rows were added the same day (same command, same PC, a different release build). Both hooks are
`async`, so they run beside the call instead of before or after it. They run on every Bash and PowerShell call:
4,416 pairs over the same transcripts. The 730 builds stop without git, so that is roughly 10 min of background
process time, and no tokens. In that
bench, 24 of 30 closing runs recorded their file. The other 6 came within a second of another session's shell call
in the same checkout closing, and were left out as ambiguous, as designed.

`ccx commit-mine` rows, same command and PC, after the stored-form change (`e17038a`):

| Path | Median | p90 |
|---|---|---|
| Process start only | 25 ms | 28 ms |
| Edit, copy the file aside (before), 30 KB | 25 ms | 26 ms |
| Edit, record its content (after), 30 KB | 28 ms | 30 ms |
| `commit-mine`, one shared 30 KB file | 1.6 s (first run) to 3.6 s (median of 30) | 4.3 s |

Keeping the content therefore adds at most about 3 ms per edit. `commit-mine` runs once per commit, not per edit. In
the bench, each run adds one more of the other session's edits, and none of them get committed. The report on what
stayed uncommitted merges all of them, so later runs are slower: 1.6 s with 1 pending, 2.2 s median over 10, 3.6 s
over 30. Where that time goes was not broken down.

How often the hooks would have run in the 282 ccx transcripts since 2026-12-06: 1,939 edits (two hooks each), 284
`git add`/`git commit` calls and 730 builds, out of 4,416 Bash calls. The other 3,400 Bash calls start no hook
(`if` filters). That is 5,622 hook runs, about 3.3 min of ccx time at the medians above. With the CLI's own hook
start (the `rtk` figure less ccx's 30 ms, so about 50 ms more per run), it is about 8 min in all. The episodes in the same transcripts took 12.9 h of wall time.

Tokens are spent only when a hook speaks. A warning adds about 60 tokens, written once and then re-read on each later
call, which is roughly 400 weighted tokens over 50 calls. About 140 warnings or refusals cost as much as one episode
at its 57K lower bound. A lock wait is not counted as a cost: the build it waits for would otherwise collide with it.

While writing the bench, the guard was found to drop an edit made in the same second as the file's last commit,
because git commit times are whole seconds. It now counts such an edit.

Not measured yet: the real firing rate and the episodes avoided. Both come from `tools/usage_audit/guard_report.py`
and a re-run of `interference.py` after two weeks of use.

## Starting context: skill list and connectors (2026-12-08)

**What ccx's own savings had been.** Its ledger held 501 turns but only 4 output-filter runs and 5 read-dedup refusals
(from test folders): the filter leaves Bash to a global `rtk` hook, and read dedup is off.

**What a session starts with.** 302 recorded ccx sessions: the skill list is the largest removable part (19.6K
characters). Skills were invoked 13 times, all the project's own except one `claude-api`; claude.ai connectors loaded in
301 sessions and none of their tools was ever called.

Measured on haiku, CLI 2.1.339, input plus cache tokens of the first request:

| Variant (this repository, `claude -p`) | Tokens | Saved |
|---|---|---|
| Default | 30,084 | |
| All skills name-only | 23,826 | 6,258 |
| Descriptions capped at 250 / 400 characters | 26,049 / 27,155 | 4,035 / 2,929 |
| 12 chosen skills name-only (built) | 27,477 | 2,607 |
| No claude.ai connectors (with `MCP_CONNECTION_NONBLOCKING=false`) | | 1,801 here, 2,803 in a new folder |

Checked with the built app, one haiku turn each, new folder: 32,816 with the switch off, 30,209 with the short list,
27,406 with connectors off too.

**Does Claude still pick the skill?** One prompt per skill that should invoke it, counted over `claude -p` runs:

- All skills name-only: 8 of 24 against 17 of 24 with descriptions. Rejected.
- Name-only loses `learn`, `run`, `plugin-authoring`, `claude-api` and `dataviz` completely (3 of 3 to 0 of 3).
- Caps: at 250 characters `update-config` went to 0 of 3; at 400, with 12 skills also name-only, it was 3 of 12 against
  12 of 12. Rejected.
- The built list: `xlsx` 3/3 and 2/3 (two rounds), `docx` 2/3, `pptx` 3/3, against 3/3, 3/3 and 2/3 with descriptions;
  `schedule`, `fewer-permission-prompts`, `keybindings-help`, `google-workspace`, `claude-approvals` 3/3 both ways;
  `simplify` 1/3 both ways. `update-config`, not on the list, 11/12 with it and 9/12 without.

**What it is worth.** Over 6,982 requests in those sessions (mean context 90.6K; weighted usage 48 % cache read, 33 %
cache write, 18 % output), 2,607 tokens per request is about 2.6 % of weighted usage, and 5,400 about 5 %. This is an
estimate from those two numbers, not a before-and-after measurement.

**Not a lever.** At most 284 of those requests (4 %) were single read-only calls that could have been batched with the
one before, an upper bound that counts dependent calls too.

## Where tokens go by context size (M10, 2026-12-06)

A one-off scan of every transcript in `~/.claude/projects` (2,104 files, sub-agents included, 94,289 responses), counting
each API response once. Cost is weighted by assumed API price ratios to plain input: cache read 0.1, 5-minute cache
write 1.25, 1-hour cache write 2, output 5. How plan limits weigh tokens is not known.

| Kind | Share of cost |
|---|---|
| Cache read | 71.0% |
| Cache write (1 hour, 5 minutes) | 16.1%, 1.0% |
| Output | 11.9% |
| Uncached input | 0.0% |

| Context of the response | Responses | Cost | Of which cache reads |
|---|---|---|---|
| under 50K | 3.0% | 1.1% | 0.3% |
| 50K to 100K | 16.3% | 8.3% | 3.3% |
| 100K to 200K | 31.4% | 20.6% | 12.3% |
| 200K to 400K | 28.9% | 30.3% | 22.1% |
| over 400K | 20.4% | 39.6% | 33.1% |

- **Estimate, not a measurement:** had every response over 200K carried 200K instead, cost would be roughly 30% lower
  (55% of cost is cache reads above 200K; the same responses at 200K would be about 26%). Handoff notes and re-read
  files would take some of that back.
- The median context at a main session's first response is 61K tokens. Forked or resumed files may raise it.
- Sub-agents are 4.4% of cost. `Read` is 43.7% and `Bash` 42.9% of tool result characters.
- **Checks after edits:** of 1,822 main-session turns that edited code, 1,552 (85%) ran something that looks like a test,
  build, lint or script after the last edit. The next turn edited one of the same files in 300 of 1,205 checked turns (25%) and
  51 of 200 unchecked ones (26%). Both are rough: the check is a match on the command's words, and a repeat edit can be
  planned work rather than a fix.

## Speed spikes (2026-12-06)

- **S-V2 (Enter to first token), 3 runs each, haiku, empty temp folder:** cold process (spawn then send at once) median 2.94 s; pre-warmed (initialized and idle) median 1.48 s. **Saving 1.46 s, far above the 300 ms bar, so V3.1 stays.** Spawn to `initialize` reply is 1.7 s. The temp folder has no project MCP servers or memory files, so a real project's saving is larger, not smaller.
- **S-V3 (toast action buttons): not measured.** Needs a registered AUMID and a Start menu shortcut (see `../design/automation.md`, W3); no code path to test yet.
- **S-V4 (terse prompt replay on 20 prompts): partly run, output length only.** `python tools/spike_claude.py terse 2` (haiku, no tools, 4 post-edit style prompts x 2 runs, with and without `efficiency::TERSE`): mean output 787 -> 609 tokens (-23%), median 862 -> 649. Small and noisy (n=8 per arm, one terse run 882), but the direction supports V2.1 since generation is 52% of time. **Gate run on real prompts (`python tools/s_v4_gate.py 2`, haiku, read-only tools in this repo, 10 real prompts from this project's transcripts, not 20: only 12 self-contained read-only questions exist, 2 dropped):** terse did not cut output on tool-using answers (mean 2560 off vs 2778 terse tokens, median 2196 vs 1762; 14 and 15 of 20 runs finished, the rest hit errors/turn cap), and a blind sonnet pairwise judge split 6 terse / 7 off / 0 tie over 13 pairs. So: no measurable saving on analysis-style turns and no quality signal either way. `user_correction` cannot be replayed (it needs the user's next message), so the judge stands in for it. **Gate not passed: V2.1 stays opt-in.** The earlier -23% holds only for short post-edit replies without tools; a fair test needs edit turns, which means a sandbox copy of the repo.

## V3.1 pre-warmed process, built (2026-12-06)

`prewarm` (default on) starts and initializes an idle `claude` for a new empty chat. Re-run of `python tools/spike_claude.py ttft 3` (haiku, empty temp folder): spawn to `initialize` reply 0.59 s; Enter to first token 1.62 s cold, 1.00 s pre-warmed, **saving 613 ms** (above the 300 ms bar; the earlier 1.46 s run was on a slower start). Token cost: a spawned and initialized process left idle for 30 s emitted one event, the `control_response`, and no `assistant` or `result` event, so no model call and no usage. Both runs were on the active account (6 haiku turns for the timing, none for the idle check).

## Fast mode (V2.3)

The chip is built (toggle through `apply_flag_settings {fastMode}`, no restart, applies from the next request). Measured output speed is about 90 to 250 tokens/s depending on model and effort (haiku ~250, opus low effort ~95). **The fast speedup itself could not be measured: this account answers `fast_mode_state: off`, `fast_mode_disabled_reason: extra_usage_disabled` for every run with `fastMode: true`.** The chip shows "Fast unavailable · extra usage disabled" in that case instead of claiming a gain. Measure the gain after enabling extra usage (one `python tools/spike_claude.py fast 3` with `SPIKE_MODEL=claude-opus-5-5`).

## Shell start cost (V4.3)

Git Bash `-c true` 35 to 42 ms. PowerShell 5.1 `-NoProfile` 150 to 175 ms (the floor for powershell.exe). **PowerShell with the user profile 500 to 620 ms (first run 1.1 s), and the profile errors on every start (`fnm` not found at line 1 of `Documents\WindowsPowerShell\Microsoft.PowerShell_profile.ps1`).** If the CLI's PowerShell tool loads the profile, that is about 0.4 s per call plus noise in output; fix is to remove or guard the `fnm` line. The Bash tool is unaffected (35 ms).

**Update (2026-12-09):** the `fnm` line is now guarded with `if (Get-Command fnm -ErrorAction SilentlyContinue)`, so the error is gone. `fnm` is not installed on this PC. Re-measured with `powershell -NoLogo -Command exit`, 5 runs: 464 to 485 ms. The profile still costs about 300 ms over `-NoProfile`, so the guard fixed the noise but not the time. The remainder is probably the Chocolatey profile module import (not isolated yet).

## Output quality events (2026-12-06, CLI 2.1.337)

Scanner: `ccx quality-report [dir]` (`ccx-history/src/quality.rs`, defaults to `~/.claude/projects`; about 1 minute on a
debug build). Over **1,679 recorded sessions, 98,201 tool calls**:

| Event | Count | Per 1,000 calls | Est. tokens | Note |
|---|---|---|---|---|
| `wasted_read` (identical output, in context, unedited) | 128 | 1.30 | 111K | Agrees with the read-dedup replay (102 refusable, ~115K tokens) |
| `edit_miss` ("String to replace not found") | 204 | 2.08 | 54K | 138 of 204 recovered; median 1 call to a successful Edit of the file; 19 needed a Read first |
| `edit_stale`, `edit_unread` | 43, 53 | 0.44, 0.54 | 33K, 31K | The CLI already blocks these itself |
| `repeat_fail` | 11 | 0.11 | 5.6K | Too rare to justify a hook |
| `unverified_claim` (approximate) | 164 | 1.67 | n/a | Words, not tool results |
| `user_correction` (approximate), `post_compact_violation` | 19, 0 | 0.19, 0 | n/a | Too few to justify pins |

Everything the plan listed is small: the largest avoidable cost is about 0.1 % of the sessions' tokens. Quality events are
rare, so none of them is a headline; the measure is useful mostly as a regression guard and for judging claims.

**Measurement pitfall (fixed):** transcripts contain `api-request-blob` / `api-request-shape` / `attachment` lines that
replay earlier tool calls and results. A scanner that reads every line double-counts: the first run reported 5,513
"wasted reads" and 119K calls. Only `user` / `assistant` / `system` lines are conversation.

**Built:** the scanner and `quality-report` (Q0.1, Q0.2) with a hook audit section: for each blocking hook found by its
marker (`[ccx read-dedup]`) it counts fires, whether the model changed course, retried unchanged, dropped the read, and
whether the follow-up succeeded. First live reading: 5 blocks, 0 changed course, 2 retried unchanged, 3 moved on without
re-reading, 2 follow-ups succeeded. Far too few for a verdict ("not enough data" per the plan's 200-event rule).
`cargo build|check|clippy|test` output now starts with an exact `ccx: ...` summary line (Q2.1): counts of errors and
warnings with the first error's location, and `N passed, M failed (names)`. It appears only when there is an error, a
failed test, or warnings in output over 40 lines; a green run gets no extra line. Checked against independent counts
from the raw fixtures (1 error, 1 warning, first at `src\lib.rs:1:43`; 2 passed, 1 failed).

## Prefetch after a failed build or test: replay (V5.2, 2026-12-08)

Question: if a build or test result names a source location (`--> src/a.rs:12:5`, `panicked at`, Python `File "x",
line N`, `File.cs(12,5): error`, `in X.cs:line 12`, `path.ext:12:`), how often is the next step a Read of that
place, so that appending an excerpt to the result would remove that turn? `python -I tools/usage_audit/prefetch.py`
went over every recorded local session, main chain only, with Bash and PowerShell build or test calls only.

- 10,743 build or test results. 1,260 (12 %) name a location in the project, 2,156 locations in all.
- The next batch of calls after those (1,227) was mostly Bash (902 calls, 318 of them re-running a build or test),
  then Edit (145), Read (69), Grep (37) and Write (23). The Edits need no excerpt: the file was already read and the
  compiler output already shows the line.
- 51 batches (4 %) Read a named file. 32 of those Reads span the named line within 60 lines. 11 fit a −6/+10 line
  excerpt, and in 11 batches every call was such a Read. **That is 11 turns saved, 0.9 % of the results that name a
  location, or 0.1 % of all build results.**
- Cost of the excerpt on every located result: about 1,000 characters each, 1.3M characters (around 300k tokens)
  over those 1,260 results. That is roughly 30k tokens of added context per turn saved, before counting how each
  excerpt is carried through the rest of its session.

Conclusion: not worth building as specified; V5.2 was dropped from the roadmap. As with the Edit-miss guard (see
[cli-protocol.md](cli-protocol.md#hooks-do-not-fire-on-failed-edit-validation-cli-21337)), the model's next step after
a located failure is to re-run or edit, not to look. The location rules are written for this replay only, so formats
they miss (jest stack frames, vitest arrows) are undercounted. But only 69 Read calls of any kind came in those 1,227
batches, which caps the gain even with perfect parsing.

## Read-dedup: live A/B and replay (X9.1)

- Outcome comparison (2026-12-06). Live A/B, same task (find and fix a bug, with a deliberate second read of the same
  file) on `claude -p --model haiku`, two runs per arm: all four passed the check; with the hook one read was refused in
  each run and cost was within noise (a 4 KB file is too small to matter). Offline over every recorded local session
  (1,632 sessions, 17,301 unique reads, duplicate transcript records removed): only 88 reads (0.5%) repeat an unchanged,
  same-range read with no edit or compact between, about 109k of 19.4M read tokens (0.6%); the other repeats are a
  different range (2,351), after an edit (2,294), changed content (81), after a compact (79) or small (330). Every one of
  the 88 was within 240,000 characters of the first read. `cargo test replay_recorded_sessions -- --ignored` (env
  `CCX_REPLAY_DIR`) replays transcripts through the real `decide`. Conclusion: safe, but worth about 0.6% of Read tokens
  in this usage, so it is not a headline saving; keep it on (no regressions seen) but do not expect X9.1 to move the
  numbers. (Superseded 2026-12-07: its hook adds about 80 ms per Read, so it is now off by default; see "ccx against the
  desktop app" above.) Edit-then-reread (2,294) and ranged re-reads are the bigger pattern and are not served by this hook.

## Handoff against /compact (X9.4)

- **Handoff vs `/compact`, 46 real compactions** (45 auto, 1 manual, from `~/.claude/projects` transcripts; the seed was
  rebuilt from each pre-compact segment with the same fields): the context being compacted was a median ~365K tokens
  (mean ~499K). `/compact` has to read all of it and write a summary of a median ~3.3K tokens (mean ~4.1K); a handoff
  seed is a median ~0.7K tokens, about 0.16x the summary, and needs no read of the old context. Where `durationMs`
  was recorded, a compaction took about 49 s on average. So the transition is far cheaper by handoff, and the new
  session also starts about 2.6K tokens smaller. **Outcome is not measured:** the seed carries no decisions or reasoning,
  which the `/compact` summary does, and the new session must re-read files it needs. Judging that takes paired runs
  of the same task, which spend tokens. Until then handoff stays labelled experimental and is offered beside, not
  instead of, "Compact now".

## M2 baseline (2026-12-05)

Release build, same PC. Memory = private working set (`Get-Counter '\Process(ccx)\Working Set - Private'`).

| Metric | Result | Target |
|---|---|---|
| Cold start to first frame (warm exe, 8 runs) | 0.62 to 1.35 s, median ~0.8 s; first run of a fresh exe 2.6 to 4.6 s (AV scan) | < 1 s: borderline |
| Private working set, 2,000 rows, highlighting on, idle | 22 to 24 MB | < 150 MB |
| Private working set, streaming into that session | 26 MB | < 150 MB |
| Renders while streaming (2,000 rows, 4,000 deltas) | steady ~240/s | 60 fps |
| Idle CPU (2,000 rows, no stats flags) | ~0.8% of one core | ~0 %: near, not zero |
| Loading 2,000 rows into the transcript | ~11 to 13 ms | n/a |
| Session switch < 100 ms | not measured (M4: no session switching yet) | < 100 ms |
| `claude` child RAM | not reduced yet (idle-exit is M4/M6) | report |

- **Highlighter choice (measured):** 308 KB of mixed Rust/Python/JS/JSON/bash. tree-sitter: 1.5 MB, 0.17 s. syntect
  (default-fancy): 46 MB, 1.39 s. tree-sitter chosen.
- **Per-message list rows missed 60 fps** for long replies (22 KB: ~27 renders/s late in the stream); fixed by one row
  per markdown block (see architecture notes).
- **`--resume` verified** with a real haiku run: same `session_id`, earlier context remembered
  (`fixtures/claude/resume.jsonl`), and via `ccx-session`'s opt-in real test across a process restart.
- Killing `ccx.exe` with `Stop-Process -Force` while a session runs leaves no `mock-claude` (Job Object).
- Not measured: scroll smoothness by hand (needs an interactive run), 120+ Hz display effects on the render counter,
  first-frame cost breakdown (the ~0.8 s is mostly GPUI/window creation, as in the M1 prototype).

## GPUI feasibility prototype (M1, `proto/`)

2,000 markdown messages (heading, paragraph, bold and inline code, list, code block), virtualized with GPUI's
`list` element (variable height, `ListAlignment::Bottom`, 800 px overdraw), plus a live streaming message appended
and re-parsed every 16 ms tick from a 500 Hz producer. Release build, Windows 11.

| Metric | Result | Target |
|---|---|---|
| Parse and build 2,000 messages | 12–27 ms | — |
| Window ready (warm exe) | **~0.66 s** (two runs); first run of a fresh exe was 2.4 s (AV scan) | < 1 s |
| Private working set, streaming at 35 fps | **32–37 MB** | < 150 MB |
| CPU while streaming | 1–4 % of total CPU | — |
| `render()` rate | 34–38/s | 60 fps |

Notes:
- The 35/s render rate is **my prototype's timer**, not GPUI. The 16 ms `Timer` on Windows has about 15.6 ms
  granularity, so it fires about every 31 ms. M2 will drive batching from the frame callback (`window.on_next_frame` /
  `request_animation_frame`) instead, and re-measure.
- This prototype has no syntax highlighting, images or tool cards. Highlighting will add memory (syntect grammars are
  several MB). It is the main risk to the 150 MB target and is measured in M2.
- Scroll smoothness was not measured; that needs an interactive run, which is planned for M2.
- **Verdict: GPUI is viable. No need to compare Slint or Iced yet.** I will revisit it if M2 shows a real problem.
- `gpui` 0.2.2 from crates.io builds with stable Rust 1.98 on this PC. A clean release build takes ~3m20s.

## Official desktop app, first rough look (M1)

16 `claude.exe` processes: Electron pieces plus 5 spawned Claude Code CLI children
(`AppData\Roaming\Claude\claude-code\2.1.335\…`).
- Sum of private working set across all 16: **~1.7 GB**, with a Claude session open and busy.
- 5 CLI children at 210–270 MB working set each (~1.2 GB). This supports the plan to exit idle `claude` processes.
- This is **not** a like-for-like benchmark. The proper side-by-side, with an identical 2,000-message session, cold start
  and scroll tests, is done in M6, above.

## Settings > Permissions and Extensions on open (2026-12-07)

Release build, `--mock`, with a copy of a real `index.db` (57,282 tool calls, 19 MB of arguments, in 30 days) and a
project with 38 rules. Timed by logging the gap between settings renders, with the page preselected by a temporary patch.

- Permissions, before: one **6.0 s** gap, from matching every rule against every call on the UI thread (repeated every
  minute while the page stayed open).
- Permissions, after moving the matching to a worker thread: no stall. The process still used about 6.5 CPU seconds in
  the 12 s after opening, so the "unused" markers arrive a few seconds late.
- Extensions: no stall, in the project folder or the home folder.

## Where Bash output goes, and what the filter can still reach (2026-12-09)

Scan of the local session history (1,969 transcript files): every Bash `tool_use` paired with its `tool_result`, after
stripping a leading `cd <dir> &&`. Character counts, not tokens.

- Calls with a pipe, redirection, `$`, backtick or newline (the filter never wraps these) are the bulk: `grep |` 7,214
  calls / 13.8 M chars, `sed |` 3,467 / 12.6 M, `cat |` 3,248 / 10.4 M. Their last stage (`head`, `tail`, `grep`) already
  caps or selects the output, so wrapping the first command would save little. Pipeline support is a weak lever.
- Of 5,741 `git status` calls (13.2 M chars), 1,266 were unpiped (2.2 M chars). `--short` is the form used in 3,655 of
  the 5,151 calls scanned. Folding a short-format list by directory (lossless) would save about 8 % of those 2.2 M chars.
- Unpiped `git diff`: 449 calls, 1.66 M chars, 70 % of them context lines (the default 3 per side). `.cs` files are 21 % of
  it. No filter touches context today. Cutting it changes what the model sees, so it needs a quality check first.
- `git add`: CRLF warnings are 53 k chars over 192 calls (about 275 chars a call). Small.
- The owner's global `rtk` hook rewrites most Bash calls here (`rtk proxy` appears in 1,100 calls), and with `rtk`
  installed ccx leaves Bash to it unless `filter_over_rtk` is on. So the ccx filter's reach on this machine is limited
  by that setting, not only by the filter list.
- Diff context trim (built 2026-12-09): the filter's output for each of the last 59 commits of this repo (`git diff A B`)
  matched `git diff -U1 A B` hunk for hunk, ignoring the function name after `@@`. Commits whose diff the generic
  head and tail cap or repeat folding also changed were left out of the comparison. Together the 59 diffs shrank from
  840,187 to 623,938 characters (26 %). That figure includes new-file diffs, which have no context to cut; the 70 %
  context share above suggests more on the diffs that matter, but that is not measured on filtered output.
- Short `git status` folding and the `git add` notice filter (built 2026-12-09) are not measured on filtered output. The
  estimates above (about 8 % of unpiped status characters when folding two or more files, which is a little more than the
  three-or-more rule built; about 275 characters per `git add` call) are from a simulation over recorded output.

## ccx filter against rtk 0.42.4 (2026-12-09)

Method: each command run in this repo, output bytes counted for raw, `rtk <cmd>` and the ccx filter
(`cargo run -p ccx-filter --example filt -- <cmd>`, which filters exactly as `ccx filter` does). One run each, so
treat differences of a few percent as noise; the tree changed between runs.

| Command | raw | rtk | ccx |
|---|---|---|---|
| `git status` (long) | 713 | 255 | 256 |
| `git log -n 20` | 5,461 | 3,249 | 2,117 |
| `git diff HEAD~1 HEAD` | 9,178 | 8,494 | 8,127 |
| `git diff` (worktree) | 16,280 | 13,013 | 11,812 |
| `git show HEAD~3` | 4,877 | 4,240 | 4,018 |
| `cargo test -p ccx-filter` (green) | 1,979 | 40 | 32 |
| `cargo check` (clean) | 211 | 100 | 72 |
| `git diff HEAD~10 HEAD` | 46,234 | 23,139 | 33,079 |

- The last row is rtk smaller because it **drops changed lines**: it prints `... (226 lines truncated)` and
  `... (more changes truncated)` with no pointer to the full text, so Claude has to re-run through `rtk proxy` (1,100
  such calls in the local history). ccx keeps every changed line.
- rtk's `ls -la` drops sizes and dates, `find` ends in `+141 more`, `grep` cuts lines to 80 characters. ccx has no
  filter for these: they are Git Bash tools, and wrapping them would change their arguments (see section 3 of
  [token-saving](../design/token-saving.md)). So ccx is not a superset of rtk's rewrites.
- Small git commands (same method, 2026-12-09): `git show --stat HEAD~3` 560 raw, 560 rtk, 556 ccx; `git branch -a`
  140, 122, 140; `git diff --stat HEAD~10 HEAD` 2,060, 2,059, 2,060; `git remote -v` and an empty `git stash list`
  unchanged by both. No gap worth a filter: the only difference is `git branch -a`, 18 bytes.
- `rtk read` with its default level returns the file unchanged (37,314 bytes in and out), so the 30.8 M "tokens saved"
  `rtk gain` credits it is not a saving this scan can reproduce.

## `| tail` pipeline filter on real calls (2026-12-09, CLI 2.1.340)

Method: a throwaway crate with 40 passing tests; `claude -p` with Haiku, `--setting-sources project` (no user hooks), project
allow rules `Bash(cargo test:*)`, `Bash(tail:*)`, `Bash(head:*)`, and for the second run `--settings` with ccx's
`hook pre-tool`. Prompt: run `cargo test 2>&1 | tail -20` and report the pass count. One run each, so anecdotal.

- With the hook: the Bash call was rewritten and allowed with no prompt, and the result was `ccx: 40 passed (1 suite,
  0.02s)` (31 characters). The same command unfiltered gives 476 characters, mostly `test t::case_N ... ok` lines.
  Claude answered correctly in 3 turns. This shows the rewrite is accepted and the output shrinks; it is a toy suite,
  so the 94 % is not a typical saving.
- Without the hook: both runs tried the **PowerShell** tool first (it refused `2>&1 | tail` as needing approval), and the
  hook-less run stopped there. The hook run recovered by retrying in Bash. The hook only sees Bash calls, so any
  pipeline Claude sends through PowerShell is not filtered, and on this setup Claude picks PowerShell first.
- Reach in the recorded history (all `~/.claude/projects` transcripts, 2026-12-09; a regex scan, so approximate): 56,033
  Bash and 2,056 PowerShell calls. PowerShell is 3.5 % of the two, and only 183 PowerShell calls pipe a
  git, cargo or dotnet command to `head`, `tail` or `Select-Object -First/-Last` (190 k result characters). So a
  PowerShell-side filter would reach little. Single-line Bash calls of the exact shape the filter takes (a filterable
  command, `2>&1`, then `| head|tail <count>`, last in its chain): 2,217 calls in 265 sessions, 3.8 M result
  characters, about 1.7 k per call. By command: `dotnet test` 972, `dotnet build` 926, `cargo build` 116, `cargo
  test` 114, `cargo check` 50, git 31. Most are .NET, so what the filter saves there depends on the dotnet filter, not
  measured on these calls. The scan does not check allow rules, so fewer would be rewritten: `head` / `tail` and
  often `cd` need a rule.
- Replay of those 2,178 recorded results through the filter (`cargo run -p ccx-filter --example replay -- <dir>`, one
  file per result): `dotnet build` 926 calls, 1,392 k to 679 k characters (51 %); `dotnet test` 972 calls, 1,966 k to
  891 k (55 %), 165 of them lossy (passing tests dropped); `cargo build/check` 166 calls, 164 k to 147 k (11 %);
  `cargo test` 114 calls, 248 k to 196 k (21 %). No distinct `: error ` line of any result was lost. **This is not the
  saving of the feature.** The recorded text is what `tail -N` already printed, and the feature filters first and
  then lets `tail` take N lines, so a long output still returns about N lines: the characters shrink only where
  the output was shorter than N lines or the noise lines were short, and the gain is mostly that the N lines hold more
  useful content (fewer reruns). That second part is not measured. (A first replay showed 92-94 % because the dump
  wrote `\r\r\n`, which the filter turns into blank lines; not a filter fault for real output.)
- Rerun scan, the only turn-saving evidence the history can give (the full output behind a `tail` was never recorded,
  so the replay above cannot be redone on it): of 2,214 such `cargo` and `dotnet` calls, the next tool call was an Edit
  or Write in 438, the session ended in 51, and in **62 (2.8 %)** the next call re-ran the same command in another form
  with no edit between (`| grep "\[FAIL\]"`, `| tail -40` after `| tail -60`, a `grep -A 4` on `Failed`). That is the
  most turns a head and tail pipeline filter could remove, and it would remove only those where the filtered
  N lines already held the answer. So the filter gives a small turn saving here; its value is the cut characters above,
  which are an upper bound. A before-and-after trial on real calls would be needed to claim more.
- Not yet checked: that `head` / `tail` are refused without the allow rules (the rule requirement was kept on purpose).

## Where Read characters go in the ccx repository (2026-12-09)

`python -I tools/usage_audit/read_waste.py C--Users-Riley-Peel-dev-rust-ccx`: main-chain transcripts of this repository,
each tool call counted once by `tool_use_id` (resumed sessions repeat earlier lines). ccx = `sdk-cli` sessions from
2026-12-06 (242 sessions), Claude Code = 2026-11-22 to 12-05 (45 sessions). Characters, not tokens.

| | Claude Code | ccx |
|---|---|---|
| Reads / mean characters per Read | 146 / 7.3K | 1,544 / 6.1K |
| Whole-file reads (no offset or limit), share of Read characters | 38 % | 51 % |
| Whole-file reads of 20K+ characters, share of Read characters | 15 % (6 reads) | 21 % (66 reads) |
| Re-read after an edit of the same file, share of Read characters | 1 % | 1 % |
| Re-read with no edit between, share of Read characters | 32 % | 9 % |

- The growth in Read volume per prompt (11.0K to 20.3K, usage audit) is mostly more work per prompt (1.83 edits against
  0.75), not larger Reads: the mean Read got smaller.
- **Edit-then-reread is not a lever** here (1 % of Read characters), and exact re-reads are 0.6 % (X9.1 above). The
  2,294 edit-then-reread figure there counts any later read of an edited file across all projects.
- **The lever is whole-file reads of big files.** The 64 such reads in ccx sessions (20K+ characters each, the same
  files again and again: `session.py`, `view.rs`, `settings_view.rs`, `ui.rs`, `guard.rs`, `build_lock.rs`) total 1.97 M
  characters, and only 3 were followed by an edit of that file within seven calls. They are reads to understand, not
  reads to edit. The efficiency prompt has told Claude to read ranges of large files since the baseline commit, so
  wording alone does not stop it.
- **Not measured:** how much of each big file Claude needed. Without that, no saving is claimed; see M10.5 in
  [../roadmap/context-and-quality.md](../roadmap/context-and-quality.md).
- Hook facts (from the hooks documentation, not yet tried on this CLI): a `PreToolUse` hook can return `updatedInput`
  and `additionalContext`; a `PostToolUse` hook can return `updatedToolOutput` for built-in tools too. The Read output
  shape is not documented there and must be recorded from a real run.

## A fresh worktree of ccx: what it lacks and what a cold build costs (M12.0, 2026-12-09)

`git worktree add` of this repository, then `cargo build --workspace` and `cargo test --workspace --no-run` in it with an
empty `CARGO_TARGET_DIR` on D:. One run, on a PC that may have had other sessions working; test execution not included.

| What | Figure |
|---|---|
| `cargo build --workspace`, cold | 187 s |
| `cargo test --workspace --no-run` after it | 83 s |
| Build folder afterwards | 4.0 GB (`cargo clean` reported 4.4 GiB, 12,802 files) |
| The worktree's own files | 5.9 MB |

A worktree holds committed files only. Ignored in this checkout, so absent there: `.claude/` (with any
`settings.local.json` permission rules), build folders, `shots/`, `__pycache__`.

`.cargo/config.toml` points every checkout of ccx at `D:/ccx-target`, so a check in a worktree reuses that folder unless
`CARGO_TARGET_DIR` says otherwise: warm, but tasks running at once would share locks and overwrite each other's
binaries.

## Terse replies: blinded quality check (2026-12-09)

`python tools/spike_terse_quality.py 3` (current account; generation on haiku at medium effort, no tools; judge on sonnet at medium effort). 8 prompts (4 code fixes, 4 analysis answers) x 3 runs x with and without `efficiency::TERSE`. Each reply was graded by a separate judge call against 3 yes/no rubric questions, blinded (the judge never saw the arm; replies shuffled). Rule fixed before the run: terse may default on only if its pass rate is no lower than off overall and no prompt loses more than one run.

| Arm | Replies fully correct | Mean output tokens |
|---|---|---|
| off | 21/24 | 941 |
| terse | 21/24 | 770 (-18 %) |

Per-prompt passes were identical in both arms. The rule passed, so `terse_output` now defaults to on. Limits: 3 runs per prompt, one generation model, LLM-judged rubrics (replies and verdicts are saved by the script for hand review), so a small regression could be missed. An earlier regex-based check was dropped: it passed partly wrong replies.

## Listing a folder's saved sessions (2026-12-10)

Release build, a temporary probe on the real history (about 2,000 session files, 4 GB, 84 project directories), listing a
folder with 378 sessions, 3 runs with a warm file cache. Scanning everything and filtering took 0.68 to 1.03 s;
`recent_sessions` took 14 to 19 ms and returned the same newest 30. Time to repaint the sidebar was not measured.

## Past commits usable as benchmark tasks (M10.0, 2026-12-10)

`ccx-bench discover` found 60 `feat`, `fix` and `perf` commits that changed source and separate test files (at most 400
added source lines). It tried the newest 28 to get 20 tasks. All 8 rejected had new tests that do not compile against
the parent. 32 candidates are untried. Each test run was made once, so flaky tests have not been looked for.

## Benchmark trial: three tasks, one arm (M10.0, 2026-12-10)

`ccx-bench run` with `arms/baseline.json`, Sonnet 5.5 on a non-active account through `cswap run`, one run per task.
Not a baseline.

| Task | Passed | Seconds | Turns | Cache read | Cache write | Output | Calls refused | USD at list price |
|---|---|---|---|---|---|---|---|---|
| 2900a65 | no (1 of 2 tests) | 523 | 23 | 621K | 33K | 4.7K | 4 | 0.24 |
| 963ff66 | no (3 of 4, and 1 other test broke) | 646 | 46 | 1,488K | 63K | 12.5K | 10 | 0.53 |
| cff9090 | yes | 631 | 25 | 855K | 43K | 8.3K | 3 | 0.34 |

- No quality or rule mark was counted in any run.
- The account's 5-hour window read 6 % before and 13 % after.
- 2900a65 is not a fair task: its request says only "lose only the damaged line of a torn ledger", the diff does that,
  and the failed run is the missing second test about figures that overflow, which the request never mentions.
- What the 17 refused calls were was not recorded (records name them since).
- Afterwards all 20 single-commit prompts were read against their target tests. 17 left out behaviour the tests require
  and were completed (the three chains share those prompts). So these three results used older prompts than a baseline
  will.

## Benchmark baseline, first batch: spoiled by refusals (M10.0, 2026-12-10)

The first 8 tasks with the completed prompts, same setup as the trial. 6 passed (not `f4ef09c`, 10 of 11 tests, nor
`bae87b0`, 4 of 6). Median 354 s, 54 turns, 1.64M cache read; 6.43 USD at list price in all. The account's 5-hour
window read 45 % afterwards.

53 calls were refused, mostly `cargo test` piped through a filter as the project's `CLAUDE.md` asks, so turns, time,
tokens and the "committed untested" marks are not those of a normal session. The allow list was changed afterwards and
these figures are not a baseline.

## Terse replies: what the ledger shows (2026-12-11)

Read from `%APPDATA%\ccx\ledger.jsonl` (72 terse turns with reply text from 2026-12-10, 768 earlier turns). The final reply text of a terse turn had a median of 487 bytes (about 120 tokens) and a 90th percentile of about 1,800 bytes, against a median of 2,886 output tokens for the whole turn (mean 6,411; 8,722 for earlier turns). Reply text was about 4 % of a turn's output at the median, so further trimming of the reply prose can save only a few percent of output. The turn averages are not comparable across the two periods (different work), so they say nothing about the 18 % measured above.

## Terse replies: audit after a week on by default (2026-12-18)

Read from `%APPDATA%\ccx\ledger.jsonl` and the saved session transcripts (219 sessions tagged `terse`, 743 terse turns, 2026-12-10 to 2026-12-18).

- Final reply text: median 550 bytes, 10th percentile 111, 90th percentile 1,842, maximum 3,718; 60 replies under 100 bytes. Reply tokens (bytes / 4) were a median of 4.3 % of the output of the same turn (505 turns paired by session order).
- Output per turn: median 2,857 in terse sessions against 3,778 in other sessions. Different work and different periods, so this is not an effect of the rule. Cost per turn was higher in terse sessions (1.03 against 0.85 USD), for the same reason.
- Quality signal: short user messages that ask for clarification (why, explain, expand, what do you mean, and similar words) were 4 of 408 in terse sessions and 7 of 671 in others (1.0 % each, by keyword match; most hits were not follow-ups on a reply). No sign that terse replies cause more re-asking. Not a quality measure, since a user who gets a thin answer may simply stop.
- Conclusion: the rule is not hurting, and it cannot gain much. Reply prose is about 4 % of a turn's output; the rest is tool calls and thinking, which the rule does not touch. No change to the rule text was made: it is already 1.5 KB, and the only way to cut more is to trim what the 4 % holds.
