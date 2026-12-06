# Performance

Current numbers are in [../findings/measurements.md](../findings/measurements.md).

## Idle CPU (missed: 1.5 to 2 % of one core, target ~0)

The unfocused caret blink is fixed. What remains is on the main thread and is not window redraws when minimised; when
focused, the blink still redraws the whole window twice a second.

1. Cache the transcript view (`AnyView::cached`), or paint the caret as its own layer.
2. Re-sample with a per-thread profile on a quiet machine.

## Not measured

- Session switch with 2,000 messages (target under 100 ms).
- Scroll smoothness and streaming fps by hand.
- Total memory with several real `claude` children under idle exit.

## Multi-session CPU and RAM

Goal: less cost with several live sessions, same output and speed. Already built: parked sessions apply without
splicing, background wakes are coalesced, no redraws while unfocused
([../design/sessions.md](../design/sessions.md#background-efficiency)). **None of it is measured**, so measure first.

1. **Measure** (gate for the rest): `CCX_BENCH_SESSIONS=N` with `tools/measure.ps1` at 1, 2 and 4 sessions: CPU, frame
   time, wakes per second, pump time per parked session, memory, switch latency.
2. **Poll threads:** make Discord, lazy loading, outbox and auto-switch polling event-driven, or slower while hidden.
3. **Share per-folder work:** one git and index refresh per folder per turn end.
4. **Memory per parked session:** drop thumbnails; consider a shorter idle exit for parked sessions.

Verify that the transcript is identical after switching back and that background permission prompts still surface.
