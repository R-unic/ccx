# Roadmap: unfinished work

| File | Contains |
|---|---|
| [verification.md](verification.md) | Built, but not proven against the real thing |
| [performance.md](performance.md) | Missed or unmeasured targets, multi-session CPU and RAM |
| [speed.md](speed.md) | V-series: finish tasks sooner |
| [features.md](features.md) | Gaps in existing features |
| [terminal.md](terminal.md) | M8: side terminal, planned |
| [parallel-sessions.md](parallel-sessions.md) | M9: sessions that do not slow each other down; M9.1 built, rest planned |
| [accounts.md](accounts.md) | X8: sessions on different accounts at once, planned |
| [multi-session.md](multi-session.md) | Session messaging and shared checkouts, planned |
| [quality.md](quality.md) | Q-series: parked after measurement |
| [../design/telemetry.md](../design/telemetry.md) | T-series: optional, off-by-default telemetry with a first-start prompt, planned |

## Suggested order

1. **Verify what is already built** and cheap to check: Remote Control from a phone, a self-update from a real release.
2. **Speed**, the largest measured opportunity: model generation is 52 % of wall time and tools 27 %. Pre-warming (V3.1)
   has a measured 1.46 s saving; background-running long commands (V4.2) is proven feasible.
3. **Performance:** idle CPU, then the unmeasured switch and fps targets.
4. **Feature gaps** as they are wanted.
5. **Quality** only if a new measurement shows an event worth removing.

## Done for every item

Tests pass; it names what it improves and shows a before and after; it reports its own cost (tokens, latency,
processes); it has an off switch; nothing widens permissions without a click. Something that does not pay is removed or
left opt-in, and the figures are recorded in [../findings/measurements.md](../findings/measurements.md).
