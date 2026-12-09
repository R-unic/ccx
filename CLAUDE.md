# ccx: rules for every session

Sessions may share this checkout; uncommitted work piles up and gets overwritten.

## Goal
ccx must give noticeable throughput, efficiency, quality or usage gains over plain Claude Code. Judge features by that: prefer removing whole wasted turns over shaving bytes; never claim an unmeasured gain.

## Hard rules
Read [docs/handoff.md](docs/handoff.md) before changing code; never break its "Hard rules". Above all:
- Pure Rust + GPUI. No web engine or bundled Node.
- Never read, store or send OAuth tokens or credential files; never call Anthropic's API or implement login.
- Never run account-changing `cswap` commands without asking.
- Never pass `--dangerously-skip-permissions`.
- No console window may flash on spawn.
- No owner name, email or account details in outside requests or committed docs.

## Commits (mandatory)
- One logical change per commit (fix, feature step, refactor, doc update); split large diffs by file or hunk.
- After each finished change run `cargo test --workspace`; if it passes, commit at once without asking. Docs-only changes need no test run. Never commit failing work.
- Fresh target dir: `cargo build --workspace` first (app tests need the built mocks).
- Others may be editing or staging: never `git add -A`; check `git diff <paths>` and `git diff --cached` first.
  - Files hold only your changes: `git add <paths>`, `git commit -- <paths>`.
  - Only some hunks (`git add -p` is interactive, so unusable): `git apply --cached <patch>`, then plain `git commit` once `git diff --cached` shows only yours (`git commit -- <paths>` would take the whole file).
- Commit on the current branch; never switch branches in the shared checkout.
- When a worktree's work is complete, merge it back into `master` in the main checkout.
- Before ending a turn run `git status --short`. Leave none of your files modified or untracked; name in your final message anything you can't commit (failing tests, unfinished work).
- Push once 5+ commits are unpushed (`git rev-list --count @{u}..HEAD`; no upstream: count against `origin/<branch>`); below 5, only if the owner asks. First `git pull --no-rebase --no-edit` (the remote often has release-bot `chore(release)` commits local `master` lacks), then plain `git push`. If the pull refuses or conflicts, or the push is rejected, report it; never rebase, stash or force.
- Before committing a fixture, replace emails (`<email>`), account names, user names in paths and tokens.
- Gitignore new build artifacts (`__pycache__`, logs, `target/`); don't commit them.

## Commit subjects (mandatory)
- Conventional commits, `type(scope): description`. Types: feat, fix, perf, refactor, docs, test, chore, ci, build, style, revert.
- `fix` only for real bugs. The changelog hides docs, test, chore, ci, build, style; `revert` currently lands under Features (minor bump).
- Write subjects as changelog entries: `tools/release.ps1` builds versions and `CHANGELOG.md` from them. The release workflow owns both; never hand-edit.
- `.githooks/commit-msg` rejects other subjects (enable: `git config core.hooksPath .githooks`). CI checks only pull requests, so direct pushes rely on the hook.

## Docs
When behavior, settings, UI or commands change, update docs in the same turn (separate `docs` commit if the code is already committed). Index: [docs/README.md](docs/README.md).
- `README.md`: user-facing overview.
- `docs/settings.md`: files ccx writes, settings, shortcuts, flags, env vars.
- `docs/design/`: what is built.
- `docs/roadmap/`: the only place for unbuilt, unverified or unmeasured items; move to design when shipped.
- `docs/findings/`: dated, verified facts and measurements, with how obtained; no plans.
- `docs/architecture.md`: crates and data flow.
- `docs/releases.md`: versioning and releases.

## Checking UI without tokens
- `powershell -File tools\screenshot.ps1 -Out shots\x.png -Scenario simple -Prompt "hi"` (more options in `docs/README.md`).
- `D:\ccx-target\release\ccx.exe --mock --scenario <name>`.

## Learned from retros
- Before anything that calls the real `claude` on a stored account (live trials, `cargo test -p ccx-session --test real_claude -- --ignored`, `tools/spike_claude.py`), state the account, number of turns and expected run time, then wait for the owner's OK.
- Don't chain several `cat`/`sed -n` ranges in one Bash call. Search for the symbol, then Read only the needed ranges, each result under ~10k characters.
- `grep` with no match exits 1, failing the whole call: end optional searches in exploratory chains with `|| true`; prefer the Grep tool.
- Never put `rm` in the same Bash call as `git add`/`git commit` or other work. Delete in its own call with literal paths (no shell variables), so a blocked removal doesn't block the rest.
- Keep builds on D: (C: is nearly full). If `cargo test`/`--no-run` fails to link on a locked test exe, another session is running it: don't debug or kill it; retry later, or build with `CARGO_TARGET_DIR=D:/ccx-target-<name>` and delete that dir when done. If the safety check blocks the removal, don't work around it; name the leftover dir in your final message for the owner to delete.
- In a worktree, spell Read/Edit paths exactly as the session's working directory does, including case (`\dev\rust\ccx`, not `\Dev\...`), or Edit is refused as a shared-checkout path.
- In a worktree-isolated session the guard refuses commands it can't verify: run `git` as plain single Bash calls (no chaining, `for` loops or `$(...)`), using `git for-each-ref` format fields (e.g. `%(upstream:track)`) for per-branch info; change files with Edit/Write, not heredoc scripts.
- The safety check also blocks `rm -rf` on scratch probe dirs (e.g. `D:/ccx-probe`). Put probe state under a fresh, specific subdir such as `D:/ccx-probe/<task>`, and name any leftover dir in your final message instead of retrying the removal.
- `crates/ccx-app/src/build_lock.rs` and `guard_bash.rs` are each over 20k characters: Grep for the function or test you need, then Read it with offset/limit. Never Read either file whole.
- Before editing a file, Read it in this session first (even in a worktree); Edit fails with "File has not been read yet" otherwise.
