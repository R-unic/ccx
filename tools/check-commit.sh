#!/bin/sh
# Conventional Commits check for one commit subject. Usage: check-commit.sh <message-file | ->   (- = stdin)
# Types: feat fix perf refactor docs test chore ci build style revert. Optional (scope) and ! for breaking changes.
# The release workflow builds changelogs and version bumps from these subjects (docs/09-releases.md).
msg=$(if [ "$1" = "-" ]; then cat; else cat "$1"; fi)
subject=$(printf '%s\n' "$msg" | head -n 1)
case "$subject" in
  "Merge "*|"Revert \""*|"fixup! "*|"squash! "*) exit 0 ;;
esac
if printf '%s\n' "$subject" | grep -Eq '^(feat|fix|perf|refactor|docs|test|chore|ci|build|style|revert)(\([a-z0-9._/-]+\))?!?: [^ ].*'; then
  exit 0
fi
cat >&2 <<MSG
Commit subject is not a conventional commit:
  $subject

Use  type(scope): description   with type one of
  feat fix perf refactor docs test chore ci build style revert
Examples:  feat: add branch view     fix(tray): keep icon after explorer restarts     feat!: change settings format
MSG
exit 1
