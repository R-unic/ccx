# M10: smaller contexts, checked results (M10.0 and M10.1 built, not measured)

**Gain:** the same work for noticeably fewer tokens, and more finished tasks that are right the first time.

## Why these parts

From past transcripts ([figures](../findings/measurements.md#where-tokens-go-by-context-size-m10-2026-12-06)):

- **Re-reading context is 71 % of cost**, output 12 %. Responses with over 200K of context are 49 % of responses and 70 %
  of cost. The main lever is how much context each response carries.
- **Sessions start large:** the median context at the first response is 61K tokens, and every later response carries it.
- **A "no test run" gate looks weak.** 85 % of code-edit turns already ran a check after the last edit, and the same
  file was edited again in the next turn about equally often with a check (25 %) and without (26 %).

The dropped Q-series counted tool mishaps (missed edits, repeat failures), which are rare. It did not measure whether
the finished work was right. M10.0 does.

## Parts

In build order. M10.0 and M10.1 start together, because the benchmark also answers whether a handoff matches `/compact`.

| Part | Change | Done when |
|---|---|---|
| M10.0 | **Outcome benchmark** (built: [how it works](../design/benchmark.md)). Left: run the plain baseline (needs your OK for the account, turns and run time), then drop tasks it shows cannot be passed | A plain baseline is in [../findings/measurements.md](../findings/measurements.md) |
| M10.1 | **Handoff at task boundaries** (built, not measured; [how it works](../design/features.md#x9-cache-and-context-savings)). Above about 200K of context, offer a fresh session when a task ends (commit made, task list done). The old session writes a short note: decisions, rejected approaches, the user's constraints, next step. It joins the facts in today's X9.4 seed | On multi-step tasks, total tokens fall, counting the note and re-read files, and the pass rate is no lower than with `/compact` or with carrying on |
| M10.2 | **Smaller starting context.** Built: a short skill list and a connectors switch ([how it works](../design/token-saving.md#2-starting-context)). Left: per-session switches for MCP servers and tools (X6, X9.5), suggested from what a project never uses | The first-response context falls in a real project, and nothing the project uses is suggested |
| M10.3 | **Fresh-eyes review.** After a substantial edit, offer a one-shot reviewer that sees only the request, the diff and the project rules, not the author's reasoning. The user picks which findings go back to Claude. A narrow form is built, the [commit check](../design/agent-tools.md#the-commit-check): only what was asked or claimed and is missing, no bugs or style | The pass rate rises, or it finds real bugs with few false alarms on a labelled sample |
| M10.4 | **Bulk reading in a sub-agent.** Send wide searches and long logs to a sub-agent that returns the answer with file and line references. Tried as a shell command: cheaper but slower (A4 in [agent-tools.md](agent-tools.md)) | Tokens fall, counting the sub-agent's own, and the pass rate holds |
| M10.5 | **Dropped: big-file read outline.** The replay of 2026-12-10 ([findings](../findings/big-reads-2026-12-10.md)) caps the saving at about 2 % of usage, and 80 % of those files are used afterwards; run again on 2026-12-31 for a retro's task, on another project, it capped it at 1.9 %. Original idea: whole-file reads of 20K+ characters are 21 % of Read characters in ccx sessions and almost never lead to an edit ([figures](../findings/measurements.md#where-read-characters-go-in-the-ccx-repository-2026-12-09)). Idea: for a first whole-file read of a big code file, give Claude a symbol outline with line numbers plus the head, and let it read ranges. Candidate mechanisms: a `PostToolUse` `updatedToolOutput`, or a `PreToolUse` `updatedInput` with `additionalContext` (no extra turn). Opt-in, never silent: the output says it is partial | Replay first: outline size against the characters the model later used. Then paired runs: tokens fall and the M10.0 quality scores (below) do not drop, counting any extra range reads |
| M10.6 | **Large pastes.** The paste filter (secret masking, escape codes and `\r` redraws, built: [settings](../settings.md)) only changes what is wrong. Left: (a) above a threshold (about 200 lines or 20K characters) show one `[pasted 1,240 lines]` chip in the message box instead of the text, expandable, sent in full; (b) an opt-in compression of that paste: collapse repeated lines to `line (x37)`, keep the head, the tail and lines matching `error`, `panic`, `fail`, `warn`, and say what was elided in the message, reusing the shell output filter in `ccx-filter/src/generic.rs`. Never silent, and the chip can send the original | Measure first: how many pasted prompts in past transcripts are over the threshold, and the token share of those pastes. Then paired runs on log-debugging tasks: tokens fall and the M10.0 scores hold, counting turns where Claude asks for the elided lines. If pastes are a small share of tokens, drop (b) and keep (a) as UI only |

## Quality is more than the tests passing

M10.0 scores each arm on more than the pass rate, because a change that reads or says less can make Claude lazier
without failing a test. Each score comes from the transcript and the diff, with a fixed rubric:

- **Laziness:** stubs, placeholders, "rest unchanged" elisions, TODOs left in new code, parts of the request not done,
  tests skipped or weakened, claims of "done" without the check having run.
- **Rule following:** the project's CLAUDE.md rules checked mechanically where possible (commit subject format, files
  staged by path, docs updated, the check run before the commit), counted per task.
- **Decision memory:** a later turn contradicts or redoes an earlier decision, constraint or rejected approach (the
  note or `/compact` summary in M10.1 is tested here); measured with planted constraints in turn one and a probe in
  a later turn.

Every part of M10 that reads or carries less (M10.1, M10.2, M10.4, M10.5) must hold these scores, not only the pass rate.

## Rules

- **Pass rate and the quality scores come first.** M10.1, M10.2, M10.4 and M10.5 are dropped or left opt-in if they save
  tokens but lower either.
- **Nothing happens silently.** A handoff, a disabled server or tool, and a review are each offered, never automatic.
  The original session stays.
- **Switch tools and servers at session start only**, unless it is shown that a change mid-session keeps the cache.
- **Benchmark runs spend real turns.** State the account, number of turns and expected run time, and wait for the
  owner's OK.
- Twenty tasks show only large effects. A close result needs more runs before it is called a gain.

## Open questions

- Does Sonnet or Opus still pick the 12 name-only skills? Only haiku was tried.

- Do plan limits weigh cache reads the way API prices do? The cost shares assume so. If not, the savings differ.
- Is 200K the right point to offer a handoff? Try more than one in M10.0.
- Single-commit tasks and the three two-commit chains never reach 200K. Measuring M10.1 needs longer chains
  (`ccx-bench add`).

## Not part of it

- A hook or chip that asks for a test run, for the reason above.
- More output filters and terse replies. They stay in [features.md](features.md#token-saving) and [speed.md](speed.md).
