# M9: sessions that do not slow each other down (planned)

**Gain:** with several sessions in flight, each works as fast as it would alone, and the window stays as responsive as
with one.

This is about ccx itself: its UI thread, its redraws and how it runs the `claude` processes. Contention between the
projects the sessions work on (build locks, ports, shared files) is not part of it; see
[multi-session.md](multi-session.md). Neither are the account's usage and rate limits ([accounts.md](accounts.md)).

## What happens today

Read from the code on 2026-12-06. **None of it is timed**, so M9.0 comes first.

| Where | What it does | Likely effect |
|---|---|---|
| `LiveSession::set_background`, `ccx_proc::tree::set_background` | A session you leave has its process tree put at below-normal priority with EcoQoS | Background turns and their tool calls run slower, even on an idle machine |
| `Waker`, the `observe` on `ChatView` | Any wake notifies the whole view, transcript included. Parked sessions are limited to one wake per 150 ms | Up to about 7 redraws a second that mostly show nothing new |
| `blank_live`, `Highlighter::spawn` | A highlighter wakes with `wake`, not `wake_for` | A parked session streaming code blocks gets past the 150 ms limit |
| `pump`, called from `render` | Drains every parked session before the frame is drawn | Frame time grows with the number of busy sessions |
| `sync_checkpoints`, `finalize_turn` | Snapshots, reads and diffs edited files on the UI thread, for parked sessions too | A large edit in one session stalls typing and scrolling in another |
| `Session::write_line` | Writes to the child's stdin on the UI thread | A child that is slow to read a large message could freeze the window |

## Parts

In order. M9.1 and M9.2 are small and do not wait for the timings; M9.3 to M9.5 are built only if M9.0 shows a cost.

| Part | Change | Done when |
|---|---|---|
| M9.0 | **Measure.** A mock scenario that streams text, code blocks and file edits for long enough, run at 1, 2, 4 and 8 sessions: longest and median frame, pump time per parked session, wakes and redraws a second, switch latency, input delay | Figures are in [../findings/measurements.md](../findings/measurements.md) and say which parts below are worth building |
| M9.1 | **No throttling.** Drop EcoQoS. Every session runs at below-normal priority from launch, whether visible or not, so they share the CPU equally and the ccx window stays ahead of them. Switching no longer changes priorities | A fixed CPU-bound command takes the same time in a parked session as in the visible one |
| M9.2 | **Highlighter wakes** go through `wake_for` with their session's id | Test: a parked session's highlight results do not wake faster than the limit |
| M9.3 | **Redraw only for visible changes.** Drain parked sessions in the wake task, not in `render`, and notify only when something on screen changes: status, unread dot, title, usage figures, a notice | With parked sessions streaming and the visible one idle, redraws stay at the one-session rate |
| M9.4 | **Checkpoint work off the UI thread**, on one ordered worker per session. The "before" snapshot must still be taken before the tool writes, and Undo and Rewind must wait for pending work | A turn editing large files adds no long frame; the checkpoint tests pass unchanged |
| M9.5 | **Stdin writes off the UI thread**, on one writer per session that keeps message order and reports failures | A mock child that stops reading does not block the window |

Switching must still show the same transcript, and a background permission request must still appear at once or within
the 150 ms limit.

M9.1 changes how much of the machine background sessions take. If M9.0 or later use shows the window suffering, the
answer is a lower `max_live`, not throttling the sessions again.
