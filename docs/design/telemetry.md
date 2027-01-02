# Optional telemetry (T-series): planned

Status: **plan, nothing built.** Owner decisions are listed at the end; the items in [Build order](#build-order) wait on
them.

## Why

The rule is "do not claim a gain from under 200 events or 30 sessions". Today every figure in [measurements.md](../findings/measurements.md) comes from
one owner's machine. Several shipped features have no field evidence: the output filter, read-dedup, terse output,
prewarm, "Run in background" ([V4.2](../roadmap/speed.md)). Telemetry exists to answer a few fixed questions about
those features across many installs, so we keep what pays and drop what does not. It is not for tracking people.

| Question | Signal (counts and sizes only) |
|---|---|
| Does the output filter save tokens, and does it cause re-runs? | Bytes before and after per command class (`git`, `cargo`), and how often the same command is run again within 3 turns |
| Does read-dedup help or annoy? | Refusals per 1,000 reads, and refusals followed by a forced re-read |
| Is "Run in background" used? | Offers shown, accepted, dismissed |
| Does prewarm cut first-reply time? | First-reply latency with and without a warm process |
| Are quality events rare everywhere, as measured here? | The `ccx quality-report` event kinds per 1,000 tool calls |
| Which features do people turn off? | Per-feature on/off flags (the Settings keys) |
| Where does ccx crash or stall? | Panic count by source location, startup time, UI frame stalls over 100 ms |

Anything that does not feed one of these questions is not collected.

## Rules

1. **Off by default, and off until answered.** No data leaves the machine, and none is collected, unless the stored
   choice is `on`.
2. **Asked once, on the first start.** A prompt with two equal buttons, "Share anonymous usage data" and "No thanks".
   Closing the window or pressing Esc counts as "No thanks". It never reappears unless the schema gains new fields
   (see [Consent versions](#consent-versions)).
3. **Counts, sizes, enums and booleans only.** No free text of any kind.
4. **Shown before it is sent.** Settings > Privacy has "View what would be sent" with the exact JSON of the next
   report. The documented schema in this file is the whole contract.
5. **Off means nothing computed.** Reports are derived from local files that already exist (`ledger.jsonl`, the event
   scanner, the settings flags, `logs\health.jsonl`) at send time. Telemetry adds no always-on counter of its own, so
   turning it off leaves no residue and costs nothing. (`health.jsonl` is the local
   [self-audit's](automation.md#w6-self-improvement-loop) and is written with telemetry off; its error texts and message
   names would never be sent.)
6. **Cannot hurt a session.** Background thread, at most one send per 24 h, 10 s timeout, failures dropped silently
   and logged once. A report is never retried the same day and never blocks startup, a turn or quitting.
7. **Overrides win.** `CCX_TELEMETRY=0` and `DO_NOT_TRACK=1` force it off and hide the prompt; `--mock` and tests never
   send.

## What is sent

One JSON report per day, `POST` over HTTPS. Schema version `1`.

| Field | Type | Notes |
|---|---|---|
| `schema` | int | Report format version |
| `id` | random 128-bit hex | Made on opt-in, never derived from the machine, account or path; "Reset id" in Settings > Privacy makes a new one |
| `ccx` | string | ccx version (`0.x.y`) |
| `os` | enum | `windows-10`, `windows-11`, other |
| `day` | `YYYY-MM-DD` UTC | Report date; no time of day |
| `flags` | map of bool | `output_filter`, `read_dedup`, `efficiency`, `terse_output`, `prewarm`, `bg_hint`, `auto_update`, `fast_chip`, `discord_rpc`. Fixed key list |
| `turns` | int | Real-session turns that day |
| `tokens` | map of int | Sums of `input`, `output`, `cache_read`, `cache_write`, rounded to 2 significant figures |
| `filter` | map | Per class: `calls`, `bytes_in`, `bytes_out`, `rerun_within_3_turns` |
| `dedup` | map | `reads`, `refused`, `refused_then_reread` |
| `bg_hint` | map | `offered`, `accepted`, `dismissed` |
| `latency_ms` | map | `startup`, `first_reply_cold`, `first_reply_warm`: median and p90, ints |
| `quality` | map | Event kind (fixed enum) to count, plus `tool_calls` |
| `panics` | list | Up to 5 of `{file, line}` from ccx's own source, no message text |

**Never collected:** prompts, replies, tool input or output, file names or contents, paths, folder or repo names,
commands, environment variables, error text, account names or emails, model names, IP address (the server must not
log it; see Server below), hostname, window titles, anything from `state.json`, `drafts.json` or the index.

A test holds this: the report type has no `String` field except the fixed ones above (`ccx`, `day`, `id`, the `os` and
event-kind enums, panic `file`), and a golden-file test fails when a field is added without a schema bump.

## Where the choice lives

`settings.json` gets two keys: `telemetry` (`"on"` | `"off"`, absent means not asked yet and is treated as off) and
`telemetry_schema` (the schema version the user agreed to, absent while off). The Settings page is Privacy:

- A toggle "Share anonymous usage data", off until chosen.
- "View what would be sent", "Reset id", and the link to this file.
- Turning it off deletes the id and any unsent report.

The `ccx telemetry` command: `status`, `on`, `off`, `show` (prints the next report). `docs/settings.md` and the README
statement "nothing is sent anywhere by ccx itself" change in the same commit as the code.

### The first-start prompt

Shown once as a modal over the main window after the first frame (so it never slows startup), when `telemetry` is
absent and neither override applies. Text, in order: what it is for (one sentence), the three most important things
never sent, a "See exactly what is sent" link that opens the preview, then the two buttons. Choosing writes
`settings.json` at once. Not shown with `--mock`, in tests, or when `settings.json` cannot be written (it would
reappear every start).

Existing installs have no key either, so they see the prompt once after upgrading. Their answer defaults to "No thanks".

### Consent versions

Consent covers one `telemetry_schema`. A release that adds a field bumps the schema, and users on `on` see the prompt
again with "What changed". Until they answer, the old schema's fields are all that is sent. A removed field needs no
new consent.

## Transport and server

- `curl.exe` as in `selfupdate.rs` (no new HTTP crate). Endpoint is a compile-time constant; empty means sending is
  disabled, so ccx can ship the prompt and preview before a server exists.
- The collector is a small open-source worker in `tools/telemetry-server/` that accepts only this schema, rejects
  anything else, stores no IP or user agent, and keeps daily aggregates plus raw reports for 90 days.
- No third-party analytics SDK. No cookies, no fingerprinting.

## How it is used

1. A monthly `docs/findings/field-data.md` entry with the aggregates behind each question above, written next to the
   local figures so differences show.
2. A feature changes only after at least 200 events from at least 30 installs. Below that the entry says "not enough
   data".
3. A feature that adds nothing in the field is made opt-in or removed, as the roadmap already says.
4. Raw reports stay on the server and are not published. Aggregates are.

## Build order

Each step is its own commit with tests, and none changes behaviour for users who have not opted in.

| Step | What | Test |
|---|---|---|
| T1 | `ccx-telemetry` crate: `Report` type, schema constant, builder over `ledger.jsonl` and the event scanner | Golden JSON file; a field-type allowlist test; no `String` outside the fixed set |
| T2 | `telemetry` and `telemetry_schema` settings keys, `CCX_TELEMETRY` and `DO_NOT_TRACK` overrides, `ccx telemetry` command | Absent key is off; override beats `on`; invalid values fall back to off |
| T3 | Privacy page: toggle, preview, reset id, delete on off | Off removes the id and queue; preview equals what the sender posts |
| T4 | First-start prompt | Shown once when absent; never with `--mock`, overrides or a read-only settings file; Esc stores `off` |
| T5 | Sender thread: daily, 10 s timeout, silent drop, no send before the 60 s startup delay | Fake server: one POST per day, none when off, none after a failure until the next day |
| T6 | The few counters reports need that the ledger lacks (dedup refusals, bg-hint outcomes, panics), recorded only while on | Counters absent while off |
| T7 | Server in `tools/telemetry-server/`, field-data doc, docs and README updated | Server rejects an unknown field and a wrong schema |

## Owner decisions needed

1. **Endpoint.** Who hosts the collector, and at what URL? Recommended: a small Cloudflare Worker on a domain the owner
   controls, with the code in this repo. Until decided, T1 to T4 can ship with the endpoint empty.
2. **Existing installs.** Ask them once after upgrading (recommended), or treat them as "No thanks" silently and show the
   prompt only on fresh installs.
3. **Retention.** 90 days of raw reports (recommended) or aggregates only.
4. **Panic reports.** Keep `{file, line}` (recommended, it is the only way to find crashes) or drop that field.

## Risks

- **Trust.** The project says nothing leaves the machine today. Mitigation: off by default, the preview, an open schema,
  and an open server.
- **Small samples.** Most installs may say no. The rule above (200 events, 30 installs) keeps us from over-reading it.
- **Scope creep.** Every new field needs a question in the table above and a schema bump with a new consent prompt.
