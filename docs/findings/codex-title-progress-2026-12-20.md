# Codex: no thread name, no reasoning summary, long silent gaps (2026-12-20)

How obtained: one real `codex app-server` 0.179.0 run (ChatGPT login, model `gpt-6-luna` from `model/list`), one turn
("list the files with a shell command, then reply in one sentence"), `thread/start` with `on-request` and `read-only`,
`turn/start` with `summary: "auto"`. Every line was logged with a timestamp (probe script kept outside the repo).

- **No `thread/name/updated` arrived.** Codex does not name a thread by itself over app-server. Only `thread/name/set`
  from the client does that. So the `thread/name/updated` mapping never fires for a plain session, and ccx's own title
  request is dropped on Codex sessions (`Session::write_line`). The title falls back to the first prompt.
- **No `reasoning` item arrived, even with `summary: "auto"`.** This model sent nothing for the thinking phase.
- **Visible stream of the turn:** user message at 1.5 s, commentary message streamed 2.1 to 2.7 s, then nothing for
  5.5 s until the `commandExecution` item started (8.2 s), output at 9.3 s, final answer streamed 10.4 to 10.6 s,
  `turn/completed` 10.7 s. The 5.5 s gap is Codex generating the tool call; no notification is sent during it, so ccx
  has nothing to show.
- Messages and tool items do stream as they happen (`item/agentMessage/delta`, `item/started`, `outputDelta`).
- The login's default model (`gpt-6.1-sol`) fails with `modelNotFound` on this plan; ccx already picks from `model/list`.
