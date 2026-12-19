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
