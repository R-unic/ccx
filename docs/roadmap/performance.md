# Performance

Current numbers are in [../findings/measurements.md](../findings/measurements.md).

## Idle CPU (missed: 1.5 to 2 % of one core, target ~0)

The unfocused caret blink is fixed. What remains is on the main thread and is not window redraws when minimised; when
focused, the blink still redraws the whole window twice a second.

1. Cache the transcript view (`AnyView::cached`), or paint the caret as its own layer.
2. Re-sample with a per-thread profile on a quiet machine.

Measured 2026-12-09 ([../findings/measurements.md](../findings/measurements.md#cost-of-a-frame-on-a-real-profile-2026-12-09)):
idle is about 1.3%, but any live animation redraws the whole window at 21.4 frames/s. The Improvements card's cost per
frame is fixed; what is left:

3. **Live frames:** a pulsing sidebar dot, a spinner or the glow redraws everything. Lower the live rate (a status dot
   does not need 21 frames/s), or draw the animated parts as their own cached layer. Measure CPU per live frame
   before and after on the real profile.
4. ~~`processes_section` took 63 µs to 1.75 ms per frame~~: it walked every session's process tree each 3 s on the UI
   thread (20 to 100 ms with eight sessions), also folded. Fixed 2026-12-21: now on its own thread, and not at all
   while folded ([figures](../findings/measurements.md#window-cost-with-1-2-4-and-8-streaming-sessions-m90-2026-12-21)).
5. A streaming session uses about one core in ccx whatever the session count (render is 13 % of it); where the rest
   goes (paint, markdown, highlighter, readers) is not broken down.

## Not measured

- Session switch with 2,000 messages (target under 100 ms).
- Scroll smoothness and streaming fps by hand.
- Total memory with several real `claude` children under idle exit.

## Multi-session CPU and RAM

Goal: less cost with several live sessions, same output and speed. Already built: parked sessions apply without
splicing, background wakes are coalesced, no redraws while unfocused
([../design/sessions.md](../design/sessions.md#background-efficiency)). **None of it is measured**, so measure first.
Speed and responsiveness with several sessions are [M9](parallel-sessions.md); its measurements (M9.0) also gate the
cost items here. `CCX_BENCH_SESSIONS=N` with `tools/measure.ps1` already starts N sessions and reports memory.

1. **Poll threads:** make Discord, lazy loading, outbox and auto-switch polling event-driven, or slower while hidden.
2. **Share per-folder work:** one git and index refresh per folder per turn end.
3. **Memory per parked session:** drop thumbnails; consider a shorter idle exit for parked sessions.

Verify that the transcript is identical after switching back and that background permission prompts still surface.
