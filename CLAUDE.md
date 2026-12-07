# ccx: rules for every session

Several sessions may share this checkout. Uncommitted work piles up and can be overwritten, so follow these rules.

## Hard rules
Read [docs/handoff.md](docs/handoff.md) before changing code; its "Hard rules" are never to be broken. Above all:
- Pure Rust + GPUI. No web engine or bundled Node.
- Never read, store or send OAuth tokens or credential files; never call Anthropic's API or implement login.
- Never run account-changing `cswap` commands without asking.
- Never pass `--dangerously-skip-permissions`.
- No console windows may flash on spawn.
- No owner name, email or account details in outside requests or committed docs.

## Commit as you go (mandatory)
- One logical change per commit (fix, feature step, refactor, doc update); split large diffs by file or hunk.
- After each finished change run `cargo test --workspace`; if it passes, commit at once without asking. Docs-only changes need no test run. Never commit failing work.
- In a fresh target dir, run `cargo build --workspace` first (app tests need the built mocks).
- Other sessions may be editing or staging. Never `git add -A`. Check `git diff <paths>` and `git diff --cached` first. If the files hold only your changes: `git add <paths>`, then `git commit -- <paths>`. To commit only some hunks (`git add -p` is interactive, so unusable): `git apply --cached <patch>`, then plain `git commit` once `git diff --cached` shows only your changes (`git commit -- <paths>` would take the whole file).
- Commit on the current branch. Never switch branches in the shared checkout.
- Before ending a turn run `git status --short`. Leave none of your files modified or untracked; name in your final message anything you can't commit (failing tests, unfinished work).
- Push once 5+ commits are unpushed (`git rev-list --count @{u}..HEAD`; with no upstream, count against `origin/<branch>`), with plain `git push`, never force. Below 5, only if the owner asks. Pull first with `git pull --no-rebase --no-edit`: the remote often has the release bot's `chore(release)` commits that local `master` lacks. If the pull refuses or conflicts, or the push is rejected, report it; don't rebase, stash or force.
- Before committing a fixture, replace emails (`<email>`), account names, user names in paths and tokens.
- New build artifacts (`__pycache__`, logs, `target/`) go in `.gitignore`, not into commits.

## Docs
When behavior, settings, UI or commands change, update the docs in the same turn (a separate `docs` commit if the code is already committed). Index: [docs/README.md](docs/README.md).
- `README.md`: user-facing overview.
- `docs/settings.md`: files ccx writes, settings, shortcuts, flags, env vars.
- `docs/design/`: what is built. `docs/roadmap/`: everything unbuilt, unverified or unmeasured, only there; move items to design when shipped.
- `docs/findings/`: dated, verified facts and measurements, with how they were obtained; no plans.
- `docs/architecture.md`, `docs/releases.md`: crates and data flow; versioning and releases.

## Conventional commits (mandatory)
- `type(scope): description`. Types: feat, fix, perf, refactor, docs, test, chore, ci, build, style, revert.
- Use `fix` only for real bugs. docs, test, chore, ci, build and style are hidden from the changelog; `revert` currently lands under Features (minor bump).
- The subject reads as a changelog entry: `tools/release.ps1` builds versions and `CHANGELOG.md` from subjects. The release workflow owns both; never edit them by hand.
- The `.githooks/commit-msg` hook rejects other subjects (enable: `git config core.hooksPath .githooks`). CI checks pull requests only, so direct pushes rely on the hook.

## Goal
ccx must give noticeable throughput, efficiency, quality or usage gains over plain Claude Code. Judge features by that: prefer removing whole wasted turns over shaving bytes, and never claim an unmeasured gain.

## Checking UI without tokens
- `powershell -File tools\screenshot.ps1 -Out shots\x.png -Scenario simple -Prompt "hi"` (more options in `docs/README.md`).
- `D:\ccx-target\release\ccx.exe --mock --scenario <name>`.

## Learned from retros

- Before anything that calls the real `claude` on a stored account (live trials, `cargo test -p ccx-session --test real_claude -- --ignored`, `tools/spike_claude.py`), state the account, number of turns and expected run time, then wait for the owner's OK.
- Don't chain several `cat`/`sed -n` ranges into one Bash call. Search for the symbol first, then Read only the ranges needed, keeping each result under about 10k characters.
- If `cargo test`/`--no-run` fails to link because a test exe is locked, another session is running it: don't debug or kill it. Retry later, or build into your own dir with `CARGO_TARGET_DIR=D:/ccx-target-<name>` and delete it when done. Keep builds on D: (C: is nearly full).
- Never put `rm` in the same Bash call as `git add`/`git commit` or other work. Delete in its own call, using literal paths (no shell variables), so a blocked removal doesn't block the rest.
- `grep` with no match exits 1 and marks the whole call as failed. In exploratory chains, end optional searches with `|| true`, and prefer the Grep tool for searches.
- In a worktree, spell file paths exactly as the session's working directory does, including letter case (`\dev\rust\ccx`, not `\Dev\...`), for Read and Edit. Otherwise Edit is refused as a shared-checkout path.
- In a worktree-isolated session, run `git` as its own plain Bash call, not chained with other commands. Change files with Edit/Write, not heredoc scripts; the isolation guard refuses commands it can't verify.
- In a worktree-isolated session, run git as plain single commands, with no `for` loops or `$(...)` around git; use `git for-each-ref` format fields (e.g. `%(upstream:track)`) for per-branch info.
- If the safety check blocks removing your `D:/ccx-target-<name>` dir, don't try to get around it; name the leftover dir in your final message so the owner can delete it.
