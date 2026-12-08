# M10: smaller contexts, checked results (M10.1 built, not measured)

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
| M10.0 | **Outcome benchmark.** About 20 past commits that came with tests. Check out the parent in a throwaway worktree, give Claude the task without the tests, then run them. Record pass rate, tokens by kind and time, per arm | One command runs two arms and prints the comparison; a plain baseline is in [../findings/measurements.md](../findings/measurements.md) |
| M10.1 | **Handoff at task boundaries** (built, not measured; [how it works](../design/features.md#x9-cache-and-context-savings)). Above about 200K of context, offer a fresh session when a task ends (commit made, task list done). The old session writes a short note: decisions, rejected approaches, the user's constraints, next step. It joins the facts in today's X9.4 seed | On multi-step tasks, total tokens fall, counting the note and re-read files, and the pass rate is no lower than with `/compact` or with carrying on |
| M10.2 | **Smaller starting context.** Built: a short skill list and a connectors switch ([how it works](../design/token-saving.md#2-starting-context)). Left: per-session switches for MCP servers and tools (X6, X9.5), suggested from what a project never uses | The first-response context falls in a real project, and nothing the project uses is suggested |
| M10.3 | **Fresh-eyes review.** After a substantial edit, offer a one-shot reviewer that sees only the request, the diff and the project rules, not the author's reasoning. The user picks which findings go back to Claude | The pass rate rises, or it finds real bugs with few false alarms on a labelled sample |
| M10.4 | **Bulk reading in a sub-agent.** Send wide searches and long logs to a sub-agent that returns the answer with file and line references | Tokens fall, counting the sub-agent's own, and the pass rate holds |

## Rules

- **Pass rate comes first.** M10.1, M10.2 and M10.4 are dropped or left opt-in if they save tokens but lower it.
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
- Are there enough past commits whose tests fail on the parent and pass on the commit? Count them first.
- Single-commit tasks may never reach 200K. M10.1 probably needs several related commits run as one session.

## Not part of it

- A hook or chip that asks for a test run, for the reason above.
- More output filters and terse replies. They stay in [features.md](features.md#token-saving) and [speed.md](speed.md).
