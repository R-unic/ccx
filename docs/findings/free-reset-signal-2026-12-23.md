# Free resets (`/limit-reset`) and usage credits: what the CLI exposes (2026-12-23)

Question: can ccx show a "use free reset" button only when the account holds a reset, without reading tokens or calling
Anthropic's API itself?

Obtained with claude 2.1.357, one haiku turn (`claude -p "say ok"`, stream-json, owner's OK, no reset spent) and one
process driven over stream-json input that was sent two `get_usage` control requests and no prompt (no model call). The
CLI binary was searched for strings only. No credentials file was opened.

## Commands

- `/limit-reset` is the free reset: "Reset your 5-hour limit now and keep working; once a week, still counts toward your
  weekly limit". The CLI text also talks about kept resets with an expiry date and "Which reset do you want to use?".
- `/usage-credits` is the old `/extra-usage` ("Renamed to /usage-credits"). It configures usage credits or asks an admin
  for them.
- `/letter` does not exist in the binary.
- `system/init` lists `usage`, `usage-credits` and `extra-usage` in `slash_commands`, but not `limit-reset` on this
  account (no reset held). `terminal_slash_commands` is `doctor, color, focus, reload-plugins`.

## Where "do I hold a reset" would come from

- Not in `rate_limit_event`: it has `status`, `resetsAt`, `rateLimitType`, `overage*`, `unifiedWindows`, `usageScopes`.
- Not in `system/init` (keys listed in `cli-protocol.md`; none about resets).
- `get_usage` control request (init capability `get_usage_detached_v1`) answers `control_response/success` with
  `response.response.rate_limits` and `rate_limits_available`. The CLI fetches it from claude.ai itself. It holds
  `five_hour`, `seven_day`, `limits[]`, `extra_usage` (`is_enabled`, `credits_can_pay`, `spend_limit_reached`, ...) and
  `spend`, plus about 25 slots with codenames that are `null` here.
- One of those slots is the reset: **`rate_limits.cedar_ember`**. The CLI's reset strings sit next to the flag
  `tengu_cedar_ember_give_back`. It is `null` on this account, which holds no reset. That fits but is only one data point.

## Not verified

- The shape of `cedar_ember` when a reset is held. The CLI's analytics property names suggest `resets_total`,
  `resets_left_total`, `usable_now`, `use_requires_limit`, `cooldown_until`, `next_grant_id`, but nothing here shows they
  are the response keys. A button built on them would be a guess.
- Whether `/limit-reset` works from stream-json input (it looks interactive: a "Use a reset?" confirmation), and what it
  prints. Running it spends a reset, so it was not run.

## Consequence

ccx gets a signal only through a `get_usage` request, and only a held reset shows what that signal looks like. The
button is not built. See the entry in [verification.md](../roadmap/verification.md).
