# Changelog

All notable changes to ccx. Releases are cut automatically from the commit history (docs/releases.md).

## [0.4.0] - 2026-12-06

### Features

- ui: Scroll long diff lines sideways and expand long diffs (`0b3d641`)
- discord: Optionally show the current session in Rich Presence (`7ea5977`)
- retro: Suggest a retro when a session has enough friction (`01c1358`)
- ui: App notifications are toasts, rebuild is a question card, refused prompts are kept (`2f057cc`)
- theme: Add more accent presets, including hot pink (`e24f991`)

### Fixes

- accounts: Base the usage forecast on recent work and show both windows (`1bb927a`)
- settings: Stop tests from changing the real settings and checkpoint files (`f27d622`)
- retro: Remember reviewed sessions so a restart does not suggest them again (`ee52197`)
- retro: Import SessionSignals so the retro suggestion compiles (`e35e545`)
- chat: Trim whitespace around sent messages (`f514f18`)
- accounts: Locate mock-cswap by searching ancestor dirs of the test binary (`5c1ef90`)

## [0.3.0] - 2026-12-06

### Features

- Add prompt library, handoff, keep-warm, WSL support and transcript view (`9517734`)
- Suggest a lower or higher effort level in the effort picker from recent turns (`2568f3c`)
- Add S-V4 gate replaying real prompts with and without the terse append (`5c4c146`)
- Add terse-output spike measuring reply tokens with and without the V2.1 append (`521deb5`)
- Cancel the account sign-in wait and open the sign-in page in the browser (`081bd81`)
- Add speed-report time-breakdown scanner (V0.1, V0.2 CLI) (`9300de4`)
- Add quality-report scanner with hook audit and exact cargo summary lines (`4cf5f6a`)
- Finish X2, X3 and X7 (push, drafted commit messages, grouped search, branches page) (`81911f1`)
- Queue-fit forecast note and opt-in automatic retros on session end (`7d0e344`)
- Reject reasons for retro proposals and account reset/threshold notices (`4685ea5`)

### Fixes

- Undo CLI wrapper tags in every reader of user text, including the search index (`e52da22`)
- Show a slash command's saved session title as typed instead of its command-message tag (`30731f8`)
- Show a reloaded slash command as typed instead of the CLI's command-name tags (`f01a44e`)
- Keep background tasks alive across an account switch by restarting the session on the next message (`d148c75`)
- Count background tasks reported under a sub-agent so sessions don't show Idle (`b071924`)

### Other changes

- Stop the caret blinking after 5 s so an idle focused window stops redrawing (`564645e`)
- Stop the caret blink redrawing the window while it is minimised or unfocused (`66acae9`)

## [0.2.0] - 2026-12-06

First tagged release.
