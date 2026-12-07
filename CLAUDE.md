# ccx: rules for every session

Several sessions may share this checkout. Uncommitted work piles up and can be overwritten, so follow these rules.

## Commit as you go (mandatory)
- Commit small and atomic: one logical change per commit (one fix, one feature step, one refactor, one doc update). Split a large diff into several commits by file or hunk (`git add -p <paths>`) instead of one big commit.
- After each finished change, run `cargo test --workspace`. If it passes, commit it right away. Don't ask first and don't leave it for later. Docs-only changes need no test run.
- Before ending a turn, run `git status --short`. Your own files must not be left modified or untracked. Anything you can't commit (failing tests, unfinished work) must be named in your final message. Leaving your work uncommitted is the failure this section exists to prevent.
- Stage only the files you changed (`git add <paths>`, never `git add -A` on the whole repo). Other sessions may be editing at the same time.
- Commit on the current branch. Never switch branches in the shared checkout.
- Never commit failing work. Fixtures stay scrubbed (`<email>` placeholder).
- Push automatically once 5 or more commits are sitting unpushed (check with `git rev-list --count @{u}..HEAD`; if no upstream is set, count against `origin/<branch>`). Push the current branch with a plain `git push`, never force. Below 5 unpushed commits, don't push unless the owner asks. If the push is rejected, report it instead of rebasing or forcing.
- Don't let docs drift from code. When a change alters behavior, settings, UI or commands, update the matching docs (`docs/`, `README.md`) in the same turn, as its own `docs` commit if the code commit is already made.
- New build artifacts (`__pycache__`, logs, `target/`) go in `.gitignore`, not into commits.

## Conventional commits (mandatory)
- Subject format: `type(scope): description`. Types: feat, fix, perf, refactor, docs, test, chore, ci, build, style, revert.
- Use `fix` only for real bugs. docs, test and chore are hidden from the changelog.
- The first line reads as a changelog entry. `tools/release.ps1` builds versions and `CHANGELOG.md` from subjects.
- The `.githooks/commit-msg` hook and CI reject other subjects. Enable the hook with `git config core.hooksPath .githooks`.

## Goal
ccx must give noticeable throughput, efficiency, quality or usage gains over plain Claude Code. Judge features by that.

## Learned from retros

- Before a live trial that spends real turns on a stored account, state the account, the number of turns and the expected run time, then wait for the owner's OK.
- Don't chain several `cat`/`sed -n` ranges into one Bash call. Search for the symbol first, then Read only the ranges needed, keeping each result under about 10k characters.
- If `cargo test`/`--no-run` fails to link because a test exe is locked, another session is running it: don't debug or kill it. Build into your own dir with `CARGO_TARGET_DIR=target-<name>` (gitignored) or retry later.
- Never put `rm` in the same Bash call as `git add`/`git commit` or other work. Delete in its own call, using literal paths (no shell variables), so a blocked removal doesn't block the rest.
- `grep` with no match exits 1 and marks the whole call as failed. In exploratory chains, end optional searches with `|| true`, and prefer the Grep tool for searches.
