# UI pass (M2.5, before M3)

Status: **built** (U1 to U4 and most of U5; see `00-milestones.md` M2.5 for the list and what is left: light/narrow screenshot review, code-block wrap toggle, context-chip popover). The text below is the original design. Goal: someone who lives in the Claude Code desktop app should open ccx and know where
everything is within seconds, and it should look better. Familiar means **layout, behaviour, shortcuts and
vocabulary**. It does not mean copying logos, names, icons or exact artwork (branding rule in `02-architecture.md`).

Why before M3: M3 adds permission cards, tool cards and diffs. Those should be built on the final design tokens and
component set, not restyled afterwards.

## 0. Owner decisions (recorded)

- **Accent: orange** (warm, replaces teal). Pick our own hue and tune it for contrast; it is a colour, not a logo.
- **Default theme: dark.** Light is secondary but still ships in this pass.
- **Sidebar is in this pass**, with real current-session data and stubbed history until M4.
- **Icon: abstract shape or letterform** (concepts in U1, owner picks).
- **Reference:** `docs/ref/official-app-1.png` (official app, dark). Section 3b lists what we take from it.

## 1. Where it stands today (from `ccx-app`)

- `theme.rs` is a fixed set of functions (`bg()`, `accent()`, ...), warm dark grey + teal. No theme object, no light mode.
- `chat.rs` (~475 lines) hardcodes styling inline in `render_row`, `header`, the permission strip and the send/stop
  buttons. Header buttons for model and permission mode are plain row chips. Tool calls are one-line rows with a dot.
- `composer.rs` is a custom text editor (~640 lines) with Enter/Shift+Enter. No slash menu, no `@` mentions.
- No sidebar, no empty state, no icons, fonts hardcoded to `Consolas` for code.

## 2. Design principles

1. **Familiar skeleton, original skin.** Same information architecture as the Claude Code desktop app, our own palette,
   type and icons.
2. **Tokens, not colours.** Every colour, radius, spacing, font and shadow comes from a `Theme` struct. This pass ships
   one dark theme and one light theme; the user theme system comes in a later milestone and only needs to load the same struct.
3. **Calm density.** Content centred in a readable column (~760 px), generous line height, quiet chrome, tool noise
   collapsed by default.
4. **No perf regression.** All targets in `00-milestones.md` section 5 still hold. Animations run only while visible
   and use the existing frame loop; idle CPU stays ~0 %.

## 3. Layout (familiar skeleton)

```
+-----------+-----------------------------------------------+
| sidebar   |  title bar: session title   [branch/cwd] [...]  |
|           |-----------------------------------------------|
| + New     |                                               |
| search    |           transcript (centred column)         |
| sessions  |                                               |
|  (grouped |                                               |
|   by day) |   [ permission / question card, when needed ] |
|           |   +-----------------------------------------+ |
| env picker|   | composer: text, attach, mode, model, send| |
| account   |   +-----------------------------------------+ |
+-----------+-----------------------------------------------+
```

- **Sidebar** (collapsible, Ctrl+B): New session button, search, session list grouped Today / Yesterday / Earlier with
  status dot (idle, working, needs permission), environment and account strip at the bottom. For this pass the list is
  fed by the current session plus a stub; real history lands in M4, so build the component against a trait/model that M4 fills.
- **Top bar**: session title (editable inline later), cwd chip, optional git branch chip (read via `git`, not tokens), overflow menu.
- **Composer as one rounded card**: text area on top; a bottom toolbar inside the card with attach, permission-mode
  chip, model chip, context meter, and the send/stop button on the right. Replaces the header chips. Chips open
  popovers rather than cycling.
- **Empty state**: centred welcome with cwd, a few suggested starters, the composer in the middle; the composer drops
  to the bottom once a message is sent.

## 3b. Reference screenshot: what to match

Read from `docs/ref/official-app-1.png`. Match structure and behaviour, restyle everything.

- **Left sidebar**: nav entries at top (Artifacts, Plugins, More, as stubs or hidden until they have a target), then
  **sessions grouped by project/environment** with a collapsible group header, the current session highlighted with a
  "..." row menu, small status marks on the right (unread dot, warning triangle), and the **account strip pinned at the
  bottom** (avatar, name, plan, chevron). Titles truncate with ellipsis.
- **Top bar**: session title with a dropdown chevron on the left of the content area, a compact icon toolbar on the
  right (view toggles, terminal, preview, files, overflow) and a Share slot we leave out. Back/forward and sidebar
  toggle at the far left.
- **Right context panel** (collapsible, **in this pass**, owner decision): sections *Environment* (project, path, branch, Instructions,
  Memory, Remote control toggle), *Context* (usage % with a thin bar), *Outputs* (files the session produced, from
  Write/Edit tool results), *Changes* (+added/-removed with a commit button, from `git diff --shortstat`). Sections
  fill in over later milestones; the panel shell, Environment and Context land now, Outputs and Changes in M3 once
  tool results are structured.
- **Transcript**: a collapsed "Edited N files +a -b" summary line above the reply and an **"Edited N files" card
  after it** with per-file rows (+/- counts), Undo, and View changes. Bullet lists, bold lead-ins, inline code chips
  and links read as comfortable prose in a centred column. The card shell is built now, wired to real diffs in M3.
- **Composer**: a rounded card with a "+" attach button on the left and send/voice icons on the right; a **status row
  below it** with model, effort level, permission mode ("Auto") and a small spinner/ring for activity. In ccx the chips
  in that row open popovers (model, effort, mode), and the ring doubles as the context meter. Voice is out of scope.
- Dense but airy: ~34 px list rows, 13 px UI text, low-contrast group headers, thin overlay scrollbars.

**Slots reserved for usage insight** (data arrives in M3b, see `03-token-saving.md` section 3b): the composer ring opens
a Usage popover (breakdown by category, "this turn / this session" share of the 5-hour and weekly limits), the
Context section of the right panel shows the same numbers inline, each turn gets an optional small usage footer
(hidden by default, toggled in settings later), and a suggestion hint row sits under the composer. U-phase work is
only the empty components and layout, fed placeholder data.

## 3c. Home / new-session screen (reference: `docs/ref/official-app-home.png`)

- **Sidebar nav block**: New (highlighted when on the home screen), Search, Projects (Beta badge in the reference; ours
  is just "Projects", wired in M4), Artifacts, Plugins, More. Entries without a backend yet are hidden, not dead.
- **Empty state**: top bar reads "New session"; the centre holds our brand mark above a compact **environment picker**
  (list of known environments with a check on the selected one, "Choose environment..." to browse for a folder) and a
  **Worktree** row ("Turn on Worktree / Session running here"). The composer sits at the bottom with the placeholder
  "Describe a task or ask a question".
- **Composer status row** on this screen: environment chip (opens the same picker), Worktree checkbox, model, effort,
  permission mode, activity ring.
- In ccx: the environment picker is built now on a stub list (current folder plus recent ones from our own settings
  file; real project discovery is M4). **Worktree is a visible but disabled stub** until M4 defines it as
  `git worktree` per session; no worktree is created in this pass.
- The home mark is our own abstract/letterform mark (section 6b), not the reference's mascot.

## 3d. Settings (reference: `docs/ref/official-app-settings.png`)

Structure to copy: a centred modal (Ctrl+, or the account menu) with a **left nav and a search box**, a right pane with
section headings and rows of "label + description on the left, control on the right" (segmented control, dropdown,
toggle), hairline separators, close button top right.

- **This pass: modal shell plus the Appearance page only**, because those settings are cheap once tokens exist:
  Theme (System / Light / Dark segmented, default dark per owner; System follows Windows
  *(verify: GPUI appearance-change API)*), Interface font, Response font ("Match interface" option), Transcript width
  (Narrow / Medium / Wide, maps to the column max width), Motion (System / Reduced / Full), Popups
  (auto-dismiss / stay), **Virtualized transcript** toggle (our list virtualization; off keeps everything mounted,
  with the same screen-reader caveat note), **Scroll to bottom on send** toggle.
- Nav sections shown now but disabled or hidden until they have content: Account, Usage (fed by M3b), Appearance,
  Notifications, Privacy, Plugins, Code (permission defaults, model defaults), About. Billing and Wellbeing are not
  planned.
- Persistence in `%APPDATA%\ccx\settings.json` with a versioned schema; settings apply live. The row/section
  components are generic (`SettingsPage { sections: Vec<Section { rows }> }`) so the later "lots more settings and
  themes" milestone adds data, not UI code, and the search box filters rows by label and description.

## 3e. Edit, cancel and rewind

Three related behaviours people rely on. UI and flow land in this pass; the file-restore engine lands in M3 because it
needs structured tool results and the permission path.

**Cancel (stop a running turn).** Stop button and Esc send the `interrupt` control request (verified; the process
survives). The partial assistant output stays in the transcript, marked "Interrupted". Pending permission cards are
denied-and-cleared on interrupt. The composer is focused and usable immediately. Already present in M2; this pass only
restyles it and guarantees Esc works from anywhere in the window.

**Edit a sent message.** Hover a user message: Edit and Copy actions. Edit swaps the card for an inline editor with
**Save and resend / Cancel**; Cancel restores the original untouched, Esc cancels. Resending from message N means the
conversation continues from just before N, so it is a rewind plus a new message (below). Attachments can be removed or
added in the editor. Up arrow in an empty composer recalls the last prompt for quick edit-and-resend.

**Rewind to an earlier point.** Per user message a "Rewind" action (also Esc Esc, as in the official CLI) opens a
small menu:

1. **Restore conversation only** (drop everything after this message).
2. **Restore files only** (undo file changes made after this message).
3. **Restore both.**
4. **Fork from here** (keep the old session, start a new one from this point).

Nothing is deleted without a confirmation that states what will change ("3 files will be restored, 12 messages
removed"), and the dropped branch is kept in ccx's own side data so it can be reopened as a fork.

How it can be built, in order of preference. Only `--resume`, `--fork-session`, `--replay-user-messages` and
`--session-id` are confirmed in `claude --help`; the rest is unverified, so each route starts with a probe and a
recorded fixture before any UI depends on it:

- **Conversation:** (a) a control request or flag that resumes at a given message uuid *(verify; none shows in
  `--help`, so check the control-protocol subtypes and docs)*; (b) fallback: `--resume <id> --fork-session` plus
  our own transcript model, replaying only messages up to the rewind point into a new session. We never edit or
  truncate the CLI's own history files (hard rule 3 spirit, M4 "never write to history"). `--replay-user-messages`
  gives us the message ids we need to anchor points. If neither works, "rewind conversation" is reported as not
  achievable through supported behaviour and we ship Edit as "fork and resend" only (hard rule 8).
- **Files:** (a) the CLI's own file checkpointing and rewind request if the control protocol exposes it
  *(verify)*; (b) fallback: **ccx-owned checkpoints**. Before an Edit/Write/MultiEdit or file-touching tool runs, the
  PreToolUse hook (same plumbing as the RTK hook in `03-token-saving.md`, with `can_use_tool` as backup) snapshots the
  target file into `%APPDATA%\ccx\checkpoints\<session>\<message-id>\`, content-addressed and deduplicated, with a
  size cap and a prune policy. Rewind restores those snapshots. Limits to state in the UI: changes made by Bash
  commands (`sed -i`, build output, `git`) are not tracked unless the file was snapshotted, same caveat as the CLI;
  files edited outside ccx between snapshot and restore trigger a "file changed since" warning with a diff, never a
  silent overwrite.

Data model: every transcript item carries a stable message id and a `checkpoint` ref, so the UI anchors the Edit and
Rewind actions to ids rather than list positions. Built in this pass as plain fields, populated in M3.

Phases: U3 adds the message action bar, the inline editor with Save/Cancel, the rewind menu and confirmation dialog
(conversation actions wired to the verified fallback or a stub with clear "not available yet" state); M3 adds file
checkpoints and the Edited-files card Undo. Acceptance for the full feature: mock-claude tests for interrupt-then-edit,
edit-resend, rewind each of the four ways, file restore with an externally modified file, and a real haiku run that
confirms a resumed/forked session really starts from the rewind point (the model cannot recall removed turns).

## 4. Transcript styling

| Element | Treatment |
|---|---|
| User message | Soft filled card, right edge aligned to the column, small copy/edit-on-hover actions |
| Assistant text | No bubble, no avatar, full column width, markdown prose with proper rhythm |
| Thinking | One collapsed row ("Thought for 8s" with chevron), expands to dim italic text |
| Tool call | Collapsed one-line row: icon, tool name, short target, status; chevron expands. Grouped runs of reads/greps collapse to "Read 4 files, ran 2 searches" |
| Working state | Subtle animated status line with elapsed time and a stop affordance, only animating while a turn runs |
| Errors / limit hit | Inline banner with a **Continue** slot (wired in M5) |
| Code block | Header bar with language and Copy button, wrap toggle, horizontal scroll, optional line numbers later |
| Markdown | Tables, block quotes, task lists, nested lists, links, inline code chips, heading scale; checked in `ccx-md` tests |
| Scroll | "Jump to latest" pill when scrolled up during streaming; no forced scroll while the user reads |

M3 will plug permission cards, tool detail bodies and diffs into these slots, so the collapsed-row and card
components need a clean `expanded` body area now.

## 5. Interaction and shortcuts (familiar muscle memory)

- Enter send, Shift+Enter newline, Esc interrupt (already there).
- `/` opens a slash command menu fed by the `initialize` control request (command list is already verified), with
  fuzzy filter, arrow keys, Enter/Tab to accept.
- `@` opens a file mention picker (cwd file index, gitignore aware, built on a background thread).
- **Shift+Tab cycles permission mode** (default / accept edits / plan), shown as a chip in the composer. Never
  changes silently and never selects skip-permissions (hard rule 5). *(verify: live mode switch via `set_permission_mode`, unverified; fall back to respawn with `--resume`.)*
- Ctrl+N new session, Ctrl+K quick switcher (stub), Ctrl+B sidebar, Ctrl+L focus composer, Up arrow recalls the
  previous prompt, Ctrl+, opens settings.
- Hover and focus states on everything clickable, visible focus ring, full keyboard path through the composer toolbar.

## 6. Visual system

- **Type**: UI in the system font (Segoe UI Variable on Windows 11), code in Cascadia Mono with Consolas fallback.
  Type scale tokens (12 / 13 / 14 / 16 / 20), line height 1.5 for prose. Font family is a token, so a later settings
  pass can expose it.
- **Spacing and radius**: 4 px base scale, radii 6 / 10 / 14, hairline borders, minimal shadow only on popovers.
- **Colour**: semantic tokens (`surface`, `surface_raised`, `border_subtle`, `text`, `text_muted`, `accent`,
  `accent_fg`, `success`, `warning`, `danger`, `diff_add`, `diff_del`, syntax set). Contrast checked at AA for text.
  Accent is **orange** (decided). Candidate range around #e8803a to #f08a4b on warm near-black surfaces; verify AA
  for text-on-accent and accent-on-surface, and keep a separate muted accent for focus rings and selection. The
  syntax palette is retuned so orange does not clash with keyword/string colours.
- **Colour tuning for flow (owner note)**: the current palette is too high-contrast; everything pops equally. Tune
  it so the eye moves smoothly. Concretely:
  - Surfaces step gently (`surface` -> `surface_raised` -> popover) with small lightness deltas, not jumps; borders
    are low-alpha hairlines, not bright lines.
  - Body text is softened off-white (not pure white) on dark, and off-black on light; `text_muted` sits clearly
    between body and background. Reserve full contrast for the few things that need it (primary text, focus ring,
    destructive actions).
  - Accent is used sparingly (primary button, selection, focus, active status) so it reads as a highlight; large
    areas and idle chrome stay neutral. Diff add/del and status colours are desaturated tints on the surface, not
    saturated fills.
  - Light and dark get the same treatment (not just inverted).
  - Floor stays AA for body text (4.5:1) and 3:1 for UI affordances; soften down to those floors, never below. Record
    the measured ratios for the token set in the U1 notes so the pass is checkable, not subjective.
- **Icons**: a small embedded SVG icon set (permissive licence such as Lucide, ISC) rendered through GPUI's SVG path,
  with a license notice file. No official product icons.
- **Motion**: 120-160 ms ease for popovers, chevrons, hover. A working-state pulse. All gated on "something is
  animating" so the idle frame loop stays off.
- **Window chrome**: custom title bar content with native controls kept (resize, snap layouts must keep working).
  *(verify: GPUI 0.2.2 window decoration options on Windows 11.)*

## 6b. App icon and brand mark

An original mark (no Anthropic names, logos, colours-as-logo or sunburst shapes; branding rule in `02-architecture.md`).
Designed once as SVG, used in two places:

- **Windows app icon** (exe, taskbar, Alt+Tab, Start menu, window title bar, notifications):
  - Master `assets/brand/ccx.svg` plus a simplified small-size variant, since detail disappears at 16 px.
  - `assets/brand/ccx.ico` with 16, 20, 24, 32, 40, 48, 64, 128 and 256 px frames (PNG-compressed 256), generated by a
    small script in `tools/` from the SVG so it is reproducible, not hand-exported.
  - Embedded in the exe resources through a `build.rs` (`winresource` crate) together with version info
    (product name, file description). *(verify: build works with `CARGO_TARGET_DIR` on D: and with the GPUI build.)*
  - Runtime window icon set through GPUI if it exposes one, else the embedded resource is used. Set an explicit
    **AppUserModelID** so taskbar grouping and pinning behave. *(verify: GPUI 0.2.2 window icon support on Windows.)*
  - Check on light and dark taskbars and at 100/125/150/200 % scaling.
- **In-app home mark**: the same mark as a vector in the empty/home state (large, centred above the welcome text),
  in the sidebar header next to the app name, and as the "Home" / New session entry. It renders through the icon system
  as a themed SVG (single colour from tokens, plus a two-tone variant for the home state), so it follows light/dark
  and later user themes.

Process: 3 to 4 concept sketches as SVG in `docs/ref/brand/`, pick one with the owner, then refine. Final assets are
committed with a short `assets/brand/README.md` (what each file is, how to regenerate the `.ico`).

Acceptance: icon is crisp at every size above, shows in the taskbar, Alt+Tab and the title bar for the running app,
the exe has it in Explorer, and the home state uses the vector mark in both themes.

## 7. Refactor to support it (do first)

1. `theme.rs` becomes `Theme` (struct of tokens) in a GPUI global, with `dark()` and `light()`; call sites read
   `cx.theme()`. Keep a thin compatibility shim for one commit, then delete the old functions.
2. Split `chat.rs` into components under `ccx-app/src/ui/`: `sidebar`, `titlebar`, `message`, `tool_row`,
   `thinking`, `permission_card` (shell for M3), `status_line`, `popover`, `button`, `chip`, `icon`, `empty_state`.
   Each takes plain data and emits callbacks, so M3 and M4 add data, not layout.
3. Composer keeps its editor; add a toolbar region and a popover host for slash and mention menus.
4. A small `settings` struct persisted in `%APPDATA%\ccx\settings.json` (theme, sidebar width/collapsed, font sizes). No
   credentials anywhere near it. This is the seed of the later settings milestone.

## 8. Phases and acceptance

| Phase | Deliverable |
|---|---|
| U1 | `Theme` tokens, light + dark (softened, lower-contrast palette per section 6, with measured contrast ratios), fonts, icon set, component library (button, chip, popover, card, tooltip); brand mark concepts and the chosen mark as SVG |
| U1b | `.ico` generation, exe resource embedding, window icon and AppUserModelID (section 6b) |
| U2 | Layout shell: sidebar (nav block, grouped stubbed history, account strip slot), top bar, right context panel shell, composer card with status row, home screen with environment picker and Worktree stub |
| U2b | Settings modal shell (left nav, search, generic row components) and the Appearance page persisted to `settings.json` |
| U3 | Transcript restyle: messages, thinking, tool rows, status line, code block header, jump-to-latest |
| U4 | Slash menu, `@` mentions, shortcuts, mode chip, context meter placeholder (full ledger comes with token work) |
| U5 | Polish: hover/focus states, motion, colour-flow and contrast pass (nothing harsher than needed, nothing under AA), screenshot review against the official app at the same window size |

Acceptance:
- `cargo test` still passes; `ccx-md` gains tests for any new block types (tables, task lists).
- Re-measure with the M2 method: cold start, fps while streaming, private working set with 2,000 messages, idle CPU.
  Report next to the M2 numbers; a miss gets a proposal, not a silent change.
- Side-by-side screenshots (dark and light) at 3 window widths, including a narrow one where the sidebar collapses.
- A "switch test": list every action a Claude Code desktop user does in a normal day (new session, resume, change
  model, change mode, attach, slash command, stop, copy code) and confirm each is reachable in ccx in at most two
  steps with the same shortcut where one exists.

## 9. Later milestones this unlocks (out of scope now)

- Fuller settings pages (the modal shell and Appearance page ship in this pass): density, tool-row defaults, shortcut
  remapping, notifications, privacy, code/permission defaults, usage page, plugins.
- User themes: built differently: one live `%APPDATA%\ccx\theme.json` with derived palette, contrast floors and 8 presets (`theme_file.rs`). Still not built: a `themes\` folder of named themes and import/export.
- Syntax theme selection, code block options, custom accent colour, window transparency/blur if GPUI supports it.
- Split view, multi-window, detachable sessions, compact/dense mode.

## 10. Open questions (remaining)

Answered by the owner: accent (orange), default theme (dark), sidebar (in this pass), right context panel (in this
pass), icon style (abstract or letterform).

1. Reference screenshots received: main session, home, settings. Still useful for U5: a permission prompt, a tool
   call expanded, a code block, and the light theme if you use it. Drop them in `docs/ref/`.
2. Worktree: confirm it should be a disabled stub in this pass and become real `git worktree`-per-session in M4.
