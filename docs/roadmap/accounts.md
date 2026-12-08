# X8: sessions on different accounts at once (built; real-account check open)

**Gain:** a switch is global, and before X8 it restarted every live session. With per-session accounts, parallel
sessions draw from separate 5-hour and weekly limits, and moving one session leaves the others (and their prompt
caches) alone. Not yet measured.

Built: the spike (step 0, 2026-12-08, [findings](../findings/cli-protocol.md)), spawning through `cswap run` (step 1),
per-session account state (step 2) and the UI (step 3). The behaviour is described under X8 in
[../design/features.md](../design/features.md). Tested against `mock-cswap`/`mock-claude` only.

## Still open

**4. Measure on real accounts (owner's OK first: it spends tokens on two accounts).** Run two sessions at once, one
pinned to a non-active account, and check:

- each account's usage moves separately (`cswap list`, and the live figures in the account chip);
- a switch of the active account leaves the pinned session running with a warm cache (its next turn reads from cache);
- a switch **to** the pinned account stops it first and it resumes as plain `claude`;
- launch cost and resident memory in ccx, recorded in [measurements](../findings/measurements.md).

**Config the profile may not load** (the spike compared commands, agents, output styles and models, which matched):
`plugins/`, files imported by `CLAUDE.md` (here `@RTK.md`), and the local-scope MCP servers and folder trust kept in
`.claude.json`. Check them in a pinned session, and say in the UI what is missing if anything is.
