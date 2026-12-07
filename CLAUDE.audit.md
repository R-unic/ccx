# CLAUDE.md audit (2026-12-07)

Checked against the working copy of `CLAUDE.md`, including its uncommitted lines 30 and 31. `L7` means line 7 of
`CLAUDE.md`. Nothing was built or tested for this audit, so statements about run-time behaviour come from reading code.

## 1. Stale or wrong

1. **L29, `CARGO_TARGET_DIR=target-<name>` puts builds on the nearly full disk.** `.cargo/config.toml:1-3` says C: is
   nearly full and build output always goes to `D:/ccx-target`; `docs/architecture.md:57` says to keep `target` on D:.
   A relative `target-<name>` lands in the checkout on C: (13 GB free, 99 % used at audit time). Nine `target-*`
   directories are in the repo root now (their sizes were not measured). It also makes
   `retro_session_with_mock_claude_fills_the_inbox` skip itself: `crates/ccx-workflow/src/improve.rs:130-134` reads the
   variable as a path, and a relative one resolves against the crate folder, not the root.
   Suggested: `CARGO_TARGET_DIR=D:/ccx-target-<name>`, and delete it when done.
2. **L20, "CI rejects other subjects" holds only for pull requests.** The `commits` job has
   `if: github.event_name == 'pull_request'` (`.github/workflows/ci.yml:23`). L10 and L12 have sessions commit and push
   directly, so the local hook is the only check. `tools/check-commit.sh:8` also lets `Merge `, `Revert "`, `fixup! `
   and `squash! ` subjects through. The hook itself is wired as described, and `core.hooksPath` is set in this clone.
3. **L18, the hidden list is incomplete.** `ci`, `build` and `style` are hidden too, as are `doc`, `readme` and `tests`
   (`tools/release.ps1:68`).
4. **L17, `revert` is accepted but is listed in the changelog as a feature.** `tools/release.ps1:81-88` has no case for
   it, so `revert: x` goes under Features with the prefix kept and counts as a minor bump. The table in
   `docs/releases.md:34-41` does not mention it either. This may be a script bug rather than a `CLAUDE.md` one.
5. **L11, "Fixtures stay scrubbed" is true for emails only.** Account emails are `<email>`, but
   `fixtures/claude/simple.jsonl`, `interrupt.jsonl`, `perm_allow.jsonl` and `perm_deny.jsonl` contain the owner's
   Windows user name in paths. `docs/handoff.md:33` says not to put the owner's name in outside requests or committed
   docs, and the repository has a public GitHub URL (`Cargo.toml:32`). Worth scrubbing, or stating that paths are
   exempt.

Checked and correct: `cargo test --workspace` (L7, same in CI), `docs/` and `README.md` (L13), `target/`,
`__pycache__` and logs ignored (L14), the type list (L17, matches `tools/check-commit.sh:10`), `tools/release.ps1` and
`CHANGELOG.md` (L19), `.githooks/commit-msg` (L20), `target-*/` ignored (L29), upstream `origin/master` (L12).

## 2. Vague, or cannot be acted on

1. **L6, `git add -p <paths>`** is interactive, and agent shells here do not support interactive git. Specific version:
   "To commit some hunks of a file, write them to a patch and run `git apply --cached <patch>`."
2. **L9, "Stage only the files you changed"** does not cover a file another session has also edited, or has already
   staged. Specific version: "Check `git diff <path>` before staging; commit with `git commit -- <paths>`; if a file
   holds changes you did not make, stage only your hunks."
3. **L11, "scrubbed (`<email>` placeholder)"** names one kind of data. Specific version: "Before committing a fixture,
   replace emails, account names, user names in paths and tokens."
4. **L13, "update the matching docs"** does not say which file matches. `docs/README.md:7-44` already does: settings,
   flags and environment variables in `docs/settings.md`; built behaviour in `docs/design/`; unfinished work only in
   `docs/roadmap/`; verified CLI facts and measurements in `docs/findings/`.
5. **L23, "noticeable ... gains"** gives no test. `docs/handoff.md:12-14` is more usable: prefer changes that remove
   whole wasted turns over ones that shave bytes, and never claim a gain that has not been measured.
6. **L27, "a live trial that spends real turns"** does not say what counts. Specific version: "Anything that calls the
   real `claude`, including `cargo test -p ccx-session --test real_claude -- --ignored` and
   `tools/spike_claude.py`."

## 3. Missing

1. **A pointer to `docs/handoff.md` and its hard rules.** `CLAUDE.md` never mentions it, while `handoff.md:35` points
   back to `CLAUDE.md`. Lines 16-33 hold rules a session can break without knowing: never read credential files, never
   run account-changing `cswap` commands without asking, never pass `--dangerously-skip-permissions`, no flashing
   console windows, pure Rust and GPUI. This is the most important gap.
2. **What to do when the push is rejected because of the release bot.** `.github/workflows/release.yml:9,98-102`
   commits `chore(release)` to `master` after pushes that make a release due (seven such commits on 2026-12-06 and
   2026-12-07). So rejection is routine, yet L12 only says to report it. The reflog shows `pull --rebase` and the log
   shows merge commits, so someone has been resolving it. The owner should decide whether sessions may
   `git pull --rebase` when the only incoming commits are `chore(release)`, given that the checkout is shared.
3. **Build the mocks before testing in a fresh target directory.** App tests panic with "build the mock first"
   (`crates/ccx-app/src/test_mock.rs:10`), and CI runs `cargo build --workspace` before testing (`ci.yml:42-43`). This
   matters for the L29 fallback: `cargo build --workspace`, then `cargo test --workspace`.
4. **Do not edit the version or `CHANGELOG.md` by hand.** The release workflow owns both (`docs/releases.md:9`,
   `tools/release.ps1:137-143`). L19 says how they are built but not to leave them alone.
5. **How to check UI changes without spending tokens.** `tools/screenshot.ps1` (described at `docs/README.md:14-16`)
   and `ccx.exe --mock --scenario <name>` (`docs/handoff.md:42`).
