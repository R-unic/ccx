# Speed (V-series): finish tasks sooner

Goal: a noticeable cut in time from pressing Enter to a verified result.

Measured over 1,701 sessions: **model 52 %, tools 27 %, human wait 21 %** (details in
[../findings/measurements.md](../findings/measurements.md)). So generation and start-up come before human wait.

**Built:** `ccx speed-report` (V0.1, V0.2), the queue with Send now (V1.4), opt-in terse replies (V2.1), the effort
suggestion in the picker (V2.2), the fast-mode chip (V2.3), and a "batch independent calls" line in the efficiency
guide (V5.1), and "Run in background" on a shell call after 20 s (V4.2, Settings > Background button; not yet tried
against a real long command, so its time saved is unmeasured).

## Open, in priority order

### 1. Generation

- **V2.1 gate:** terse replies cut about 23 % on short post-edit replies but nothing on analysis turns. A fair test
  needs edit turns in a sandbox copy of the repo. Stays opt-in until then.
- **V2.4 Small-model routing:** titles, summaries, the Explore sub-agent and compaction on a smaller model, behind a
  setting.

### 2. Start-up and tools

- **V3.1 Pre-warmed process:** keep one idle `claude` ready for the chosen folder, counted in `max_live`. Measured
  saving 1.46 s per cold first prompt.
- **V4.1 Slow-command hints:** list the slowest recurring commands per project and offer a CLAUDE.md line naming the
  cheaper one.
- **V3.3 Cache discipline:** before sending, show that the cache is cold and what re-reading costs.
- **V3.2 MCP start cost:** show per-server start time and flag slow, unused servers.
- **V4.3 (this PC):** the PowerShell profile errors on `fnm` and adds about 0.4 s per call. Fix the profile; nothing to
  build.

### 3. Serial round trips

- **V5.1 check:** compare the serial-pair count (4,517 at baseline) now that the guide asks for batching.
- **V5.2 Prefetch:** append the likely follow-up excerpt to a result (a failing test's file and line).
- **V5.3 Fan-out:** run independent subtasks in separate worktrees with a conflict check. Spike first.

### 4. Human wait

- **V1.1 check:** louder alerts are built (taskbar flash and tray badge, Settings > Notifications); compare permission wait
  once V0.3 can measure it.
- **V1.2 Allow-rule suggestions** from calls approved 10 or more times with no denial. Always a click, never automatic,
  never with shell metacharacters.
- **V1.3 Batch review** of several permissions at once.
- **V1.5 Question stalls** count as blocked; answer from the notification if toasts allow (spike S-V3, needs an
  AppUserModelID and Start menu shortcut).

## Measurement gaps

- **V0.3 Live turn breakdown** (thinking, tool, waiting). Also the only way to get permission wait and time to first
  token, which transcripts lack.
- The speed report has no section on the Token history page.

Definition of done is in [README.md](README.md#done-for-every-item). Terse output is also gated on not raising the
user-correction rate.
