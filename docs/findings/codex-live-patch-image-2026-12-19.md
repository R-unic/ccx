# Codex file patch and image turn, live (2026-12-19)

How obtained: `cargo test -p ccx-session --test real_codex real_codex_patch_existing_file_and_image -- --ignored --nocapture`
on the ChatGPT login, model `gpt-6-luna`, folder `D:/ccx-probe/m15-live2` holding `notes.txt`. Two turns, 25 s in all.

- **Patching an existing file gives a `fileChange` item.** Asked to use `apply_patch` on `notes.txt`, Codex produced an `Edit`
  card with an approval (the policy was the default, so it asked) and the file changed (`beta` became `BETA`). Creating a new
  file earlier went through the shell, so a `fileChange` shows up for edits made with `apply_patch`.
- **The approval request carries no changes.** `item/fileChange/requestApproval` has `itemId` but no `changes`, so the card
  first showed `file_path: ""`. The paths are in the earlier `item/started` of the same item; the translator now remembers
  them and fills the card (unit test `a_file_change_approval_takes_its_paths_from_the_started_item`).
- **Images work.** A 1x1 PNG sent as a data URL with `send_user_with_images` was accepted and the turn ended `success`.
  Whether the model read the pixel was not checked (the prompt only asked for "seen").

## The guard's `apply_patch` hooks (same day, 1 turn, `gpt-6-luna`)

`CCX_EXE=D:/ccx-target/debug/ccx.exe CCX_GUARD_APPDATA=D:\ccx-probe\m15-guard cargo test -p ccx-session --test real_codex real_codex_apply_patch_reaches_the_guard_ledger -- --ignored --nocapture`
(about 40 s with the build). The hook command set `$env:APPDATA` to the scratch folder first, so the real ledger was untouched.
Codex called `apply_patch` on `notes.txt` after one approval, and `ccx hook guard` recorded the edit: `edits.jsonl` held one
`"k":"e"` record for `d:/ccx-probe/m15-live3/notes.txt` under the Codex thread id. Both the pre and the async post hook ran from
the `-c hooks.*` overrides with the cached trust lookup. The warning to a second session was checked only in unit tests.
