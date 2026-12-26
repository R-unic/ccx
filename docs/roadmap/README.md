# Roadmap: unfinished work

| File | Contains |
|---|---|
| [verification.md](verification.md) | Built, but not proven against the real thing |
| [performance.md](performance.md) | Missed or unmeasured targets, multi-session CPU and RAM |
| [speed.md](speed.md) | V-series: finish tasks sooner |
| [features.md](features.md) | Gaps in existing features |
| [terminal.md](terminal.md) | M8: what is left to verify (M8.0 to M8.3 built): M8.3 through the ccx window, the tool definitions' token cost, idle CPU with the panel open |
| [parallel-sessions.md](parallel-sessions.md) | M9: sessions that do not slow each other down; M9.0 to M9.2 built, M9.3 dropped, M9.4 and M9.5 wait for a measurement with file edits |
| [context-and-quality.md](context-and-quality.md) | M10: smaller contexts, checked results; M10.0 and M10.1 built, not measured; rest planned |
| [crews.md](crews.md) | M11: a group chat of agents with their own roles and models, planned |
| [backlog.md](backlog.md) | M12: tasks worked through while you are away, merged on a passing check and reviewed in a batch; M12.0 built, rest planned |
| [staged-plans.md](staged-plans.md) | M13: an approved plan run as stages, each in a fresh session, planned |
| [agents.md](agents.md) | M15: ChatGPT beside Claude is built; what is left: a working local model, a measured gain, a few checks |
| [agent-accounts-and-messaging.md](agent-accounts-and-messaging.md) | M15: what is left for ChatGPT logins (moving a conversation, auto-switch) and for messages between sessions |
| [plain-language.md](plain-language.md) | M14: permissions, tool cards, start screen and errors rewritten in plain words for non-developers, no toggle, planned |
| [self-improvement.md](self-improvement.md) | S-series: what the self-improvement loop still cannot do, planned |
| [agent-tools.md](agent-tools.md) | A-series: tools for any agent at any effort level. The test note and `ccx check` are [built](../design/agent-tools.md), not measured; `ccx check --behind`, `ccx claims` and `ccx ask` planned |
| [accounts.md](accounts.md) | X8: sessions on different accounts at once, built; real two-account check open |
| [multi-session.md](multi-session.md) | Shared checkouts: messaging, conflict guard, build lock, separate copies, committing only your changes, waiting for another session and a build lock for PowerShell built and measured (some not yet run with a real `claude`); across accounts and a server registry planned |
| [../design/telemetry.md](../design/telemetry.md) | T-series: optional, off-by-default telemetry with a first-start prompt, planned |

## Suggested order

1. **Verify what is already built** and cheap to check: Remote Control from a phone, a self-update from a real release.
2. **Speed:** live turns are 73 % tools and 23 % model, and approval waits 0.1 %
   ([audit](../findings/usage-audit-2026-12-13.md)). Other sessions' work is down from 12 % of weighted tokens to
   3-5 % ([figures](../findings/measurements.md#the-guard-after-17-days-2026-12-25)).
3. **Context size and outcome quality** (M10): 70 % of token cost is in responses with over 200K of context. Run the outcome
   benchmark's (M10.0) baseline, then measure handoff at task boundaries (M10.1).
4. **Performance:** idle CPU, then the unmeasured switch and fps targets.
5. **Feature gaps** as they are wanted.

The output quality series (Q) was dropped after measurement: every event it targeted was 2 per 1,000 tool calls or less
([figures](../findings/measurements.md)). `ccx quality-report` stays.
M10 measures finished work instead.

## Done for every item

Tests pass; it names what it improves and shows a before and after; it reports its own cost (tokens, latency,
processes); it has an off switch; nothing widens permissions without a click. Something that does not pay is removed or
left opt-in, and the figures are recorded in [../findings/measurements.md](../findings/measurements.md).
