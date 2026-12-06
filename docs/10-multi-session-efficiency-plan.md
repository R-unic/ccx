# Multi-session efficiency plan

Status: **Steps 2, 3 and 4 built 2026-12-06, the rest not.** Goal: less CPU and RAM when several `claude` sessions are live, with the same output quality and speed. Read `00-milestones.md` (hard rules) and `06-multi-session.md` first. Nothing here has been profiled yet, so step 1 is measurement and the later steps are gated on what it shows.

## 1. Already in place (do not redo)

- Parked sessions run in the background priority class (`chat/live.rs` `park` / `set_background`, `ccx_proc::tree::set_background`).
- Per-session idle-exit, default 600 s (`main.rs`, `chat/live.rs` `idle_check`), and the live-process cap `max_live` (`settings.rs`).
- Output filtering and read dedup (`ccx-filter`, `03-token-saving.md`).

## 1b. Built 2026-12-06

- **Step 2, parked sessions apply only.** `pump_parked` calls `pump_apply` (events into the transcript, status, unread, restart rules) and skips `splice_list` (markdown refresh, row measuring, `ListState::splice`). The transcript keeps its dirty mark, and `after_switch` runs `splice_list`, so the first frame after a switch pays the deferred work once. Test: `parked_stream_is_spliced_on_switch_back`.
- **Step 3, background wakes.** `Waker::wake_for(uid)`: wakes from a session that is not the visible one go through at most every 150 ms (`BG_WAKE_GAP`), with one deferred wake so nothing waits longer than that. The visible session still wakes at once, and any pump of the visible session drains parked queues earlier. A permission request from a parked session can therefore show up to 150 ms late.
- **Step 4, idle frames.** The animation ticker no longer redraws while the window is unfocused or minimised (it polls every 500 ms, and `render` records the window state in `ui::set_window_active`). Before, a live spinner kept it redrawing at the frame rate in the background.
- Not measured yet: step 1 is still the gate for claiming any CPU figure. Run `CCX_BENCH_SESSIONS=4` with `tools/measure.ps1` before and after.

## 2. Suspected hot spots

Read from the code, not measured.

- `chat/session_ctl.rs` `pump_parked`: every wake, each parked session is swapped in with `swap_live!` (about 40 field swaps) and runs the full `pump_session`, the same code as the visible session, including the list splice. `06-multi-session.md` 2.2 intended parked sessions to run only `transcript.apply`, with no splice.
- `chat.rs` wake task: each reader-thread wake leads to `cx.notify()` and a full pump. N streaming sessions means N times the wakes and re-renders, with no batching or rate limit.
- `chat.rs` animation ticker and `ui::take_live()`: frames keep chaining while any animation is live. Check that it stops when the window is unfocused or occluded.
- Poll threads: `discord.rs` (POLL), `lazy.rs`, `chat/outbox.rs`, the accounts auto-switch timer.
- Per-folder duplicates: `git_refresh`, `index_update` and `ccx-index` run at each turn end, possibly once per session.

## 3. Steps

1. **Measure (gate for everything else).** Use `CCX_BENCH_SESSIONS=N` and `tools/measure.ps1`. Record per-frame ms, wakes per second, `pump_session` time per parked session, ccx working set and child-process totals at N = 1, 2, 4. Add cheap counters in `pump` / `pump_parked` behind the existing `stats` option. Record the results in `01-findings.md`.
2. **Parked sessions: apply only, no splice.** Add a parked mode of `pump_session` that does `transcript.apply` plus status and unread, and skips list splice, highlighter requests and markdown work. Rebuild the `ListState` on switch (target under 100 ms for 2,000 items, via `--load`). Test that a parked session's transcript matches the visible path after switching back.
3. **Rate-limit background wakes.** For wakes that come only from parked sessions, coalesce to about 100-250 ms and skip `cx.notify()` unless the status changed (working, needs permission, idle, unread). The visible session stays at frame rate. Never delay a permission request.
4. **Idle-frame discipline.** When the window is hidden, unfocused or occluded, drop the ticker to about 5 fps and stop spinner chains. Check that `take_live` does not re-arm for off-screen elements.
5. **Poll threads.** Make them event-driven or stretch their intervals while the window is hidden (discord POLL, accounts auto-check). No change when focused.
6. **Share per-folder work.** One git/index refresh per folder per turn end, debounced while any session in that folder is streaming. Key `git_refresh` and `index_update` by cwd.
7. **Memory per parked session.** After steps 2 and 3, measure working set. If still high, drop preview and attachment thumbnails for parked sessions, and consider a shorter idle-exit for parked sessions (for example 180 s against 600 s for the visible one). `--resume` keeps this cheap.
8. **Token side (only if wanted after the above).** Audit `ccx-filter` coverage (test runs, build logs, big diffs). Route subagents and titles to a small model through a setting. Keep the system prompt, MCP tool list and memory stable between turns so the prompt cache is not invalidated.

## 4. Critical files

`chat/session_ctl.rs` (pump, pump_parked, pump_session), `chat.rs` (wake task, ticker, `swap_live!`), `chat/live.rs` (park, idle_tick), `ui.rs` (`frame_interval`, `take_live`), `discord.rs`, `lazy.rs`, `chat/outbox.rs`, `ccx-proc` tree priority.

## 5. Verification

- `cargo test` for ccx-app (existing mock-claude tests, `MOCK_CLAUDE_SCENARIO=stream:200`), plus new tests for parked apply-only parity and wake coalescing.
- Before and after table from `tools/measure.ps1` at 1, 2 and 4 sessions: CPU %, frame ms, ccx working set, switch latency. Success means a visibly smoother UI at 4 sessions with unchanged transcript output and turn latency.
- Manual: 4 streaming sessions, switch between them, confirm background permission prompts still surface immediately and unread dots still appear.
