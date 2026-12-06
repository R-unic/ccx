# ccx: rules for every session

Several sessions may share this checkout. Uncommitted work piles up and can be overwritten, so follow these rules.

## Commit as you go (mandatory)
- After each finished change, run `cargo test --workspace`. If it passes, commit it right away. Don't ask first and don't leave it for later.
- Before ending a turn, run `git status --short`. Your own files must not be left modified or untracked. Anything you can't commit (failing tests, unfinished work) must be named in your final message.
- Stage only the files you changed (`git add <paths>`, never `git add -A` on the whole repo). Other sessions may be editing at the same time.
- Commit on the current branch. Never switch branches in the shared checkout.
- Never commit failing work. Fixtures stay scrubbed (`<email>` placeholder).
- Pushing needs the owner's explicit OK.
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
