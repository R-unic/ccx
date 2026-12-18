# `codex exec` as a retro runner (2026-12-18)

How obtained: two failed and one successful real turn of `codex exec` on the ChatGPT login, in an empty scratch folder,
read-only sandbox, `--ephemeral`, prompt on stdin. Recording: `fixtures/codex/exec_retro.jsonl`.

- **The configured default model can be unusable** (same as the app-server spike): the turn fails at once with
  `turn.failed` ("model not supported when using Codex with a ChatGPT account"). Pass `-m <model>` with one from
  `model/list` (`gpt-6-luna` worked).
- **`--output-schema` needs a strict schema.** The retro's Claude schema was rejected with HTTP 400
  (`'schema.additionalProperties' is required ... false when strict is true`). Every object needs
  `additionalProperties: false` and every property in `required`; optional keys become `["string","null"]`.
  `retro::CODEX_SCHEMA` is that form.
- **Output with `--json`:** JSONL events `thread.started`, `turn.started`, `item.completed` (the answer is the
  `agent_message` item's `text`, a JSON string), `turn.completed` with `usage` (token counts only, no cost).
- **Cost of the working run:** 12130 input and 65 output tokens, 5.5 s wall time, one turn.
