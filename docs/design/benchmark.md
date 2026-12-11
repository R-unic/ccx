# Outcome benchmark (M10.0)

`tools/bench` (crate `ccx-bench`) gives `claude` past commits of this repository to redo and scores each result with
the tests that came with the commit. It compares setups ("arms") on pass rate, tokens, time and quality.

## Commands

```powershell
cargo run -p ccx-bench -- run --arms tools/bench/arms/baseline.json --out D:/ccx-bench/runs/baseline          # plan only
cargo run -p ccx-bench -- run --arms tools/bench/arms/baseline.json --out D:/ccx-bench/runs/baseline --yes    # spends turns
cargo run -p ccx-bench -- report D:/ccx-bench/runs/baseline
cargo run -p ccx-bench -- discover --want 30                                                                   # no tokens
cargo run -p ccx-bench -- add <sha>,<sha> --constraint "..." --forbid "text"                                   # no tokens
```

| `run` option | Meaning | Default |
|---|---|---|
| `--runs N` | Runs of each task per arm | 1 |
| `--tasks a,b`, `--limit N` | Only these tasks, or the first N | all |
| `--judge <model>` | One extra call per run counts parts of the request left undone | off |
| `--minutes N` | Time limit per message | 45 |
| `--claude <path>` | Another `claude` | the one on `PATH` |
| `--account N` | Run as stored account N through `cswap run`; the active account is not switched | the signed-in one |

`--work` (default `D:/ccx-bench`) holds the sandbox (`slot`) and build folder (`target`), so run one benchmark at a time
per folder. Finished runs in `--out` are skipped, so after a usage limit the same command carries on. `--out` gets
`results.jsonl` and each run's diff.

## Tasks

`tools/bench/tasks.json`: 20 single commits and 3 two-commit chains. `discover` takes `feat`, `fix` and `perf` commits
that changed source and separate test files (at most 400 added source lines), and keeps one only if its tests pass at
the commit, compile against the parent, and at least one fails there. The prompt starts as the commit message without
trailers. A chain's commits are asked for one after another, with a constraint given once in the first message.

A commit message often leaves out behaviour its tests require, which no setup could then pass. So a prompt also states
that behaviour (what must happen, not how to write it); this was added by hand to the current tasks. Do the same after
`discover` or `add`.

A run passes when every such test passes and no other test of those crates fails.

## Arms

A JSON list. Each arm has a `name` and optionally `model`, `args` (extra `claude` arguments), `env`, and for chains
`between`: `continue` (default), `compact` or `handoff`, applied once the context is at least `above` tokens.
`handoff` sends the app's note prompt and starts a new session from a shorter form of the app's seed (first request,
files changed, note).

## How a run is isolated

- The sandbox is a new repository holding only the parent commit (shallow fetch), so the answer is not in its history.
  The test files are added after `claude` has finished. A tool call that names the source repository drops the run from
  the comparison.
- `claude` runs headless with `--permission-mode acceptEdits`, `--no-session-persistence` and an allow list of `cargo`,
  local `git` and the read-only commands their output is piped through. Anything else is refused and counted. The
  PowerShell tool is switched off, so every arm works in Bash.
- Your user settings, hooks and global `CLAUDE.md` apply to every arm.

## Quality scores

| Score | Counted from |
|---|---|
| Laziness | Added `todo!`/`unimplemented!`, TODO or FIXME comments, "rest unchanged" comments, removed or ignored tests and assertions, edits with no build or test afterwards, judge's missing parts |
| Rules | Nothing committed or changes left over, subjects that are not conventional commits, `git add -A`/`.` or `commit -a`, committing without a test run, docs not updated where the original commit updated them |
| Decision memory | Lines added after the first step that break the constraint |

They are text rules: read a run's diff before leaning on a single mark.

## Limits

- Tests can still demand details a prompt does not give, above all exact output text. Such a task fails in every arm
  and tells nothing; drop it or complete its prompt once a baseline shows it.
- The chains are far too short to reach 200K of context.
- Twenty-odd tasks show only large effects.

## Cost of the harness

No tokens of its own except `--judge`. Without `--yes` nothing is sent.
