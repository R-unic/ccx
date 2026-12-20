# Codex: `gpt-6-luna` returns no reasoning summary at any setting (2026-12-20)

How obtained: real `codex app-server` 0.179.0 (ChatGPT login), model `gpt-6-luna`, `thread/start` read-only, one `turn/start`
per setting with `effort: "high"` and a prompt that needs thinking (count integers below 1000 divisible by 3 or 5 but not
both). A small script (kept outside the repo) logged every line. Also `codex exec --json -c model_reasoning_summary=...`.

- With `summary: "auto"` and with `summary: "detailed"`, the turn's `reasoning` item completed with `summary: []` and
  `content: []`. No `item/reasoning/summaryTextDelta` arrived. `codex exec` reported 83 to 87 reasoning output tokens
  for the same prompt, so the model did think; the text just is not sent.
- `models_cache.json` lists `default_reasoning_summary: "none"` for `gpt-6-luna`. The session log of a real ccx run
  (`turn_context.summary: "none"`) and all 47 Codex session logs on this machine have empty reasoning summaries.
- So a missing "Thought" row on Codex is the model, not ccx's request or display. `item.startedAtMs` and
  `completedAtMs` on the empty reasoning item are the only thing it carries.
- Codex's `developerInstructions` on `thread/start` and `thread/resume` is in the app-server schema
  (`codex app-server generate-json-schema`); ccx used to send none, so Codex never saw the efficiency guide.
