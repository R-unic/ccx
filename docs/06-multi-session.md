# M4b: multi-session (several live `claude` processes), plan

Status: **P0-P3 built** (see `00-milestones.md`; P4 measurements open). Implementation note: instead of a `Vec<LiveSession>` with `cur()`, the visible session stays in `ChatView` and the others are parked and swapped in with `swap_live!`. Read `00-milestones.md` (hard rules) first. Delivers the deferred M4 item:
badges for other folders' running or permission-waiting sessions, plus switching away from a busy session without
killing it.

## 1. Why this is not a small change

`ChatView` (in `chat.rs`) is both the window and the one live session. Per-session state is spread across about 30
fields: `session`, `queue`, `transcript`, `list`, `snap`, `starts`, `resume`, `resume_at`, `checkpoints`, `turns`,
`open_edits`, `tracked`, `scan_from`, `turn_active`, `edited`, `user_anchors`, `turn_end`, `previews`, `attachments`,
`rewind`, `editing`, `deny_open`, `thinking_open`, `model`, `mode`, `cwd`. `new_session` resets them by hand and drops
the process, which is why a busy session dies when you switch.

## 2. Design

### 2.1 Extract `LiveSession`

Move every per-session field above into a `LiveSession` struct (new `live.rs`), with `ChatView` keeping only window
state (settings, sidebar, search, saved list, pins, popovers, composers). Methods that touch only session state move
with it: `busy`, `ensure_session`, `pump` (drain + splice), `sync_checkpoints`, `finalize_turn`, `track_edit`, rewind.
`ChatView` then holds `sessions: Vec<LiveSession>` and `active: usize`; every existing `self.x` for a moved field
becomes `self.cur().x`. Mechanical, but large: do it as a pure refactor first, with the existing tests unchanged and
green, before any behaviour changes (the `refactor-code-smells` rule: no performance regression).

### 2.2 Background sessions

- Each `LiveSession` has its own `EventQueue` and its own waker. A background session is still drained once per frame
  (events must not pile up), but it is not spliced into the visible list: only `transcript.apply` runs, and the
  `ListState` is rebuilt from `items` when it becomes active. Rebuild cost is the measured switch cost; target under
  100 ms for a 2,000-item transcript (reuse the `--load` benchmark).
- **Permissions in the background never auto-resolve.** A pending `can_use_tool` waits for an explicit click, as now.
  Switching away must not deny or allow it. Stop/interrupt applies only to the active session.
- Status per session, derived (no extra state): `Working` (busy), `NeedsPermission` (permissions non-empty), `Idle`
  (alive, quiet), `Stopped` (process exited by idle policy or crash; resumable), `Saved` (no live session).

### 2.3 Badges and the list

- Sidebar rows for live sessions are grouped under their folder; a dot shows the status colours already used
  (`warn` = needs permission, accent = working, ok = idle). A folder row in the picker gets the highest-priority badge
  of its sessions (permission > working > idle). A window-level count shows "N need permission".
- Opening a saved session that is already live **switches to it** instead of loading history again.
- "+ New session" and the folder picker create a new `LiveSession`; they no longer drop the current one.
- Closing a live session (x on its row) asks for confirmation if it is busy or has a pending permission, then drops it
  (Job Object kills the tree). Quitting the app closes all.

### 2.4 Resource policy (the real risk)

Each live `claude` costs memory and, while working, plan usage. Rules:

1. **Idle-exit stays per session** (already implemented, default 600 s): background idle sessions stop themselves and
   show `Stopped`; the next switch plus message resumes with `--resume`.
2. **Cap on live processes**, default 4, setting in the Settings modal. Creating a fifth asks to stop the
   least-recently-active idle one; it never stops a busy or permission-waiting one.
3. Report the numbers: private working set of ccx plus total of child processes with 1, 2 and 4 live sessions,
   against the budget in `00-milestones.md` section 5. A miss gets a documented proposal, not a silent change.

### 2.5 Things that must stay correct

- Checkpoints, rewind and edit-resend are per session; two sessions in the same folder may touch the same files.
  Show a warning chip when two live sessions share a folder (no locking; just visibility). Worktree sessions (X2c in
  `05-feature-plan.md`) are the real fix and come later.
- A late event from a replaced process must never reach another session's transcript (the per-process queue rule
  already in `ensure_session` carries over; one queue per process, owned by its `LiveSession`).
- Settings that restart a process (model, mode) restart only the active session.
- `state.json` stays small: names, pins and last folder only. Live sessions are not persisted; on restart they show as
  saved sessions.

## 3. Phases

| Phase | Deliverable | Done when |
|---|---|---|
| P0 | `LiveSession` extraction, one session only | all existing tests green, no behaviour or timing change |
| P1 | `sessions: Vec`, switch, new, close; background drain | mock test: start A (slow stream), switch to B, A keeps streaming and finishes |
| P2 | Status badges, folder badges, permission count | GPUI test: A waits for permission in background, badge shows, switching back shows the card untouched |
| P3 | Live cap, per-session idle, shared-folder warning | test: fifth session stops the oldest idle one, never a busy one |
| P4 | Measurements and docs | table of memory and switch time vs targets in `01-findings.md` |

Tests use `mock-claude` scenarios (`stream:N`, `perm_edit`, `simple`); nothing here needs real tokens or accounts.

## 4. Coordination and open questions

- **Conflict risk:** the "App redesign" session is rewriting the render functions in `chat.rs` right now. P0 touches
  almost every line of `chat.rs`, so it must start only after that session finishes and its changes are merged. Until
  then nothing in this plan should be built.
- Open question for the owner: should a background session that finishes a turn raise a Windows toast, or only a
  badge? Default proposed: badge only, toast as an opt-in setting.
- Open question: cap default of 4 live sessions, or lower given 16 GB of RAM and a 150 MB app budget? Measure in P4
  before fixing the default.
