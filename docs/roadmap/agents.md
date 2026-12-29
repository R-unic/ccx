# M15: other agents: what is left

ChatGPT (through Codex) runs beside Claude with the same features where Codex allows it. What is built, and what a ChatGPT
session does not have, is in [design/agents.md](../design/agents.md); the live runs are in
[findings](../findings/m15-chatgpt-2026-12-21.md). Logins and messages have
[their own list](agent-accounts-and-messaging.md).

**Gain to prove:** none claimed; this is breadth. A feature that ships for Codex must still show its own measured gain, or
say that it has none.

## Unmeasured or unseen

1. **The output filter and the guards on Codex.** Both work live, but what they save there was never measured. New filter
   ledger entries and guard cost-log entries now carry the agent source, so Codex calls can be measured separately.
   Codex reads files through its shell, so Claude's numbers do not carry over.
2. **The usage meter after a long turn.** It is read at the start and after each turn, but it was not yet seen to move: it
   stayed at 14% through the short turns of 2026-12-21.
3. **The question card during a running turn, live.** Tested against the mock only. Not seen with a real `codex`: that
   the card comes up while Codex works, and whether Codex now ends its turn and waits instead of choosing.

## Local models through Ollama (built, blocked by the models' chat templates)

The model list, the spawn through Claude Code (route A) and the check that greys out a model Claude Code cannot run on are
built ([design](../design/agents.md), "Model list and local models"). No local model has completed a turn yet: the three
installed here cannot, through Claude Code
([findings](../findings/m15-spikes-2026-12-18.md)) or through Codex
([findings](../findings/m15-chatgpt-2026-12-21.md), section C). **Gain to prove:** none claimed; this is breadth and
offline use.

Open, and all waiting for a model that passes the check:

1. **First working turn.** Install a model with `tools` whose template accepts later system messages (a download, so ask
   the owner), run 2-3 short turns and record scrubbed fixtures under `fixtures/ollama/`.
2. **Labels.** Replies carry the model's name, not "Claude".
3. **Context gauge** from `serving_context_length` in `/api/show`; `model_info`'s maximum is not what Ollama loads.
4. **Route B in the UI** (Codex with `model_provider=ollama`), only if a model works there and not through Claude Code.
