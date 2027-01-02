# Speed (V-series): finish tasks sooner

Goal: a noticeable cut in time from pressing Enter to a verified result.

Measured over 1,701 sessions: **model 52 %, tools 27 %, human wait 21 %** (details in
[../findings/measurements.md](../findings/measurements.md)). So generation and start-up come before human wait.

**Built:** `ccx speed-report` (V0.1, V0.2), the live turn breakdown (V0.3, `turn_timing`: first token, thinking,
tools, approval and question waits, per turn, in `turns.jsonl`; costs one short append per turn), the queue with Send now (V1.4), opt-in terse replies (V2.1), the effort
suggestion in the picker (V2.2), the fast-mode chip (V2.3), and a "batch independent calls" line in the efficiency
guide (V5.1), and "Run in background" on an expanded shell call after 20 s (V4.2, Settings > Background button; not yet tried
against a real long command, so its time saved is unmeasured), and a pre-warmed `claude` for a new empty chat (V3.1,
`prewarm`, on by default; 0.6 to 1.5 s sooner to the first token in two spikes). Since 2027-01-02
([figures](../findings/faster-2027-01-02.md)): the same head start
[for separate copies and reopened sessions](../design/sessions.md#claude-starts-before-you-press-enter),
[one directly started hook process](../design/sessions.md#hooks-around-a-shell-call) before a shell call instead of up to
ten, and [no more searches that rtk garbles](../design/token-saving.md#searches-beside-rtk).

## Open, in priority order

### 1. Generation

- **V2.1 gate:** terse replies cut about 23 % on short post-edit replies but nothing on analysis turns; an
  analysis-answer rule was added to fix that and is unmeasured. Re-run the gate (needs the owner's OK for a real
  `claude` run) before making it default-on.
- **V2.4 Small-model routing:** titles, summaries, the Explore sub-agent and compaction on a smaller model, behind a
  setting.

### 2. Start-up and tools

- **Early start in real use:** from Enter to the first token by the state of the process, from `ccx.log`. Before: 5.7 s
  (median) for a separate copy and 2.7 s for a reopened session, against 1.3 s for a process started ahead
  ([figures](../findings/faster-2027-01-02.md#the-first-message)). Look again after a week of use.
- **Start of a hook:** `ccx.exe` takes 17 ms, a tiny program 7.5 ms. The likely reason is the window and graphics libraries
  it loads. Loading those only for the window could take up to 10 ms off every shell call and edit.
- **The rtk hook's own start (this PC):** it is installed in a form that goes through Git Bash. Started directly it would
  take about 60 ms off every shell call ([figures](../findings/faster-2027-01-02.md#every-shell-command)). It stands in the
  user's own `~/.claude/settings.json`, so ccx does not change it. First check that `rtk init` still recognises it.
- **V4.1 Slow-command hints:** list the slowest recurring commands per project and offer a CLAUDE.md line naming the
  cheaper one.
- **V3.3 Cache discipline:** before sending, show that the cache is cold and what re-reading costs.
- **V3.2 MCP start cost:** show per-server start time and flag slow, unused servers.
- **V4.3 (this PC):** the `fnm` error is fixed (guarded), but the profile still adds about 0.3 s per PowerShell start
  (467 ms vs 150 to 175 ms with `-NoProfile`). Next: time the Chocolatey module import and lazy-load it; nothing to build
  in ccx.
- **V4.4 Test waits (this repository):** `cargo nextest` is in use, the slowest tests are fixed or optimised and the
  run order no longer idles cores: a full run went from 99 s to 73 s median
  ([figures](../findings/tool-time-2027-01-01.md#this-repositorys-test-run)). Left: time it while another session
  builds, and the tests that fail under load. Running only affected crates saves less, since every change needs the
  app tests. For any project: the [test note and `ccx check`](../design/agent-tools.md).
- **Long foreground test runs** are the largest tool cost in any project
  ([figures](../findings/tool-time-2027-01-01.md#two-weeks-of-tool-calls)). The candidate for not waiting on them is
  [A2b `ccx check --behind`](agent-tools.md), cargo only; nothing covers other test runners.

### 3. Serial round trips

- **V5.1 check:** compare the serial-pair count (4,517 at baseline) now that the guide asks for batching.
- **V5.3 Fan-out:** run independent subtasks in separate worktrees with a conflict check. Spike first.

### 4. Human wait

- **Memory prompts in pinned sessions** are [fixed](../design/features.md#x8-account-aware-routing); open: one live
  pinned session writes its memory unasked, and `safetyCheck` prompts on memory stay at zero in later transcripts.
- **V1.1 check:** louder alerts are built (taskbar flash and tray badge, Settings > Notifications); compare permission wait
  with it on and off, from the live turn figures.
- **V1.2 (allow-rule suggestions) and V1.3 (batch review) were dropped:** approval waits are 0.1 % of live turn time
  over 549 turns ([audit](../findings/usage-audit-2026-12-13.md#where-live-turns-go)).
- **V1.5 Question stalls** (4 % of live turn time) count as blocked; answer from the notification if toasts allow (spike S-V3, needs an
  AppUserModelID and Start menu shortcut).

## Measurement gaps

- **UI stalls:** the log shows 10 stalls of 1.2 to 12.3 s with last step `pump` between 12-19 and 12-24
  ([audit](../findings/retro-audit-2026-12-24.md#seen-not-changed)). The stall line names the part of
  `pump` since 2026-12-26; read it in the next stalls, then fix the slow one.
- **Parity with the desktop app after the hook changes** (2026-12-07): re-run `tools/usage_audit/speed.py` once a few
  days of ccx transcripts exist; expect ccx's median `Read` back near the app's 84 ms.
- The breakdown is only in `ccx speed-report`, not in the window.
- The speed report has no section on the Token history page.

Definition of done is in [README.md](README.md#done-for-every-item). Terse output is also gated on not raising the
user-correction rate.
