# Codex's question that does not wait (2026-12-28)

codex-cli 0.179.0, model `gpt-6-luna`. How obtained: the saved session file (`CODEX_HOME/sessions/.../rollout-*.jsonl`) of a
real ChatGPT session in ccx where a question was answered by Codex itself. No turns were run for this.

- The tool is `request_user_input_async` with `{questions: [{title, options}]}`. Its result is `{"accepted":true}` at
  once, and the app-server sends the `agentMessage` item with `delivery: "async"`. **The turn goes on.** (A first call with a
  `content` field was rejected: only `title` and `options` are known.)
- The model then kept reading code, slept twice (`clock.sleep`, 20 s and 10 s) and, **about three minutes after asking**,
  wrote "No clarification came back, so I'm taking A2b" and chose.
- A message typed after that joined the same turn, and the model changed to what it said.

So a host has to show the question while the turn runs; one shown at `turn/completed` is too late. The blocking
`item/tool/requestUserInput` is a different tool (plan mode, or the unfinished `default_mode_request_user_input` feature).
