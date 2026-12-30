# Memory writes stalled pinned sessions on a permission prompt (2026-12-29)

## What happened

Sessions pinned to an account (`cswap run … --share-history`) asked before every write to Claude's own memory, in auto
mode too. From the transcripts in `~/.claude/projects` since 2026-12-01, counting tool results whose
`permissionDecision.source` is a person:

| | Prompts | Waited |
|---|---|---|
| All prompts answered (questions included) | 450 | 39.5 h |
| `Edit` / `Write` to memory under a `cswap` session folder (`safetyCheck`) | 17 | 11.3 h |

Two of the 17 waited 6.2 h and 4.7 h; the other 15 add up to about 0.4 h. No memory write of an unpinned session asked.
The live turn figures of `ccx speed-report` list only 15 minutes of `Write` and `Edit` approvals, so they do not show
these waits; why was not checked.

## Cause

Reproduced with CLI 2.1.358 against `tools/fake_api.py` (no account, no tokens):
`python tools/spike_memory_prompt.py <dir>`. A config folder whose `projects` is a junction into `<home>\.claude`
stands in for a pinned profile.

| Case | Asked |
|---|---|
| `projects` is a real folder | no |
| `projects` is a junction (modes `acceptEdits` and `default`) | yes: `safetyCheck`, `classifier_approvable: false` |
| junction, with `Edit` / `Write` allow rules for the folder | yes |
| junction, `autoMemoryDirectory` (the real path) in `--settings` at spawn | no, and the file is written |
| junction, the same setting sent with `apply_flag_settings` after `init` | yes: the model was already given the linked path |

## Which folder the CLI names

`python tools/spike_memory_prompt.py <dir> layouts` prints `init.memory_paths.auto`. The folder under `projects` is the
path below with every UTF-16 unit that is not an ASCII letter or digit turned into `-`:

| Session starts in | Path used |
|---|---|
| a repository, a subfolder, a worktree under `.claude\worktrees` or elsewhere | the main checkout |
| a submodule | the submodule |
| a folder outside git | that folder |
| a path whose name passes 200 characters | cut, with a hash added |

ccx names the folder from these rules ([how](../design/features.md#x8-account-aware-routing)) and sets nothing for a cut name.

## Looked at the same day and not built

Same transcripts, 2026-12-08 on unless said.

- **Re-running a build or test on unchanged files:** 26 of 1,860 runs, 1.0 h of 38.2 h. Too rare for a guard.
- **`Edit` looking slow** (median 2 to 4 s): the time is the model writing the calls after it in the same message. As
  the last call of its message it takes 0.2 to 0.5 s.
- **Hooks** (from 2026-12-27): median 130 ms for `rtk`, 74 to 92 ms for each ccx `PreToolUse` hook on Bash.
