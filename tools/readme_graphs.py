#!/usr/bin/env python3
"""Writes the graphs in README.md to docs/img/. Run: python tools/readme_graphs.py

The filter graph is computed from fixtures/filter (expected.txt is checked by the golden_fixtures test). The other
figures are copied from docs/findings/measurements.md: update them here when a newer measurement replaces one.
"""
from pathlib import Path
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "docs" / "img"

W = 720
SURFACE, BORDER, TEXT, DIM = "#1d1c1a", "#33302c", "#d8d3ca", "#8f8a80"
ACCENT, OTHER = "#e8884a", "#77726a"

FILTER_LABELS = {
    "cargo-build-error": "cargo build (errors)",
    "cargo-test-fail": "cargo test (failures)",
    "cargo-test-pass": "cargo test (all pass)",
    "dotnet-build": "dotnet build",
    "dotnet-test": "dotnet test",
    "dotnet-test-normal": "dotnet test (normal log)",
    "git-diff": "git diff",
    "git-log": "git log",
    "git-status": "git status",
    "jest-fail": "Jest (a failure)",
    "pytest-quiet": "pytest",
    "pytest-verbose": "pytest -v",
    "vitest-verbose": "Vitest (verbose)",
}


def text(x, y, s, size=14, fill=TEXT, weight=None, anchor=None):
    extra = (f' font-weight="{weight}"' if weight else "") + (f' text-anchor="{anchor}"' if anchor else "")
    return f'<text x="{x:g}" y="{y:g}" fill="{fill}" font-size="{size}"{extra}>{escape(s)}</text>'


def bar(x, y, width, fill, height=18):
    """A bar square at the baseline with a 4px rounded data end."""
    width = max(width, 2)
    r = min(4, width)
    return (f'<path fill="{fill}" d="M{x:g} {y:g}h{width - r:g}q{r:g} 0 {r:g} {r:g}v{height - 2 * r:g}'
            f'q0 {r:g} {-r:g} {r:g}h{r - width:g}z"/>')


def rule(y):
    return f'<line x1="24" x2="{W - 24}" y1="{y:g}" y2="{y:g}" stroke="{BORDER}"/>'


def legend(y, items):
    out, x = [], 24
    for label, fill in items:
        out += [f'<rect x="{x}" y="{y - 10}" width="12" height="12" rx="3" fill="{fill}"/>', text(x + 18, y, label, 13)]
        x += 40 + len(label) * 7
    return out


def save(name, title, height, body, notes):
    head = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {height}" width="{W}" height="{height}" '
            'font-family="Segoe UI,Helvetica,Arial,sans-serif">')
    parts = [head, f"<title>{escape(title)}</title>",
             f'<rect width="{W}" height="{height}" rx="14" fill="{SURFACE}" stroke="{BORDER}"/>',
             text(24, 34, title, 17, weight=600), *body]
    parts += [text(24, height - 16 - 18 * (len(notes) - 1 - i), n, 12, DIM) for i, n in enumerate(notes)]
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / name).write_text("\n".join(parts + ["</svg>", ""]), encoding="utf-8", newline="\n")


def size(path):
    return len(path.read_bytes().replace(b"\r\n", b"\n"))


def filter_savings():
    rows = []
    for case in sorted((ROOT / "fixtures" / "filter").iterdir()):
        raw, kept = size(case / "raw.txt"), size(case / "expected.txt")
        rows.append((FILTER_LABELS.get(case.name, case.name), raw, kept))
    rows.sort(key=lambda r: r[2] / r[1])
    body, y = [], 56
    for label, raw, kept in rows:
        share = 1 - kept / raw
        body += [text(24, y + 14, label), bar(210, y, 390 * share, ACCENT),
                 text(218 + max(390 * share, 2), y + 14, f"-{share:.0%}".replace("%", " %"))]
        y += 28
    raw, kept = sum(r[1] for r in rows), sum(r[2] for r in rows)
    body += [rule(y + 2), text(24, y + 26, f"All {len(rows)} fixtures", weight=600),
             bar(210, y + 12, 390 * (1 - kept / raw), TEXT), text(218 + 390 * (1 - kept / raw), y + 26,
                                                                   f"-{1 - kept / raw:.0%}".replace("%", " %"))]
    big = max(rows, key=lambda r: r[1])
    rest_raw, rest_kept = raw - big[1], kept - big[2]
    save("filter-savings.svg", "Bytes removed by the output filter (recorded real-output fixtures)", y + 92, body,
         [f"Total: {raw:,} to {kept:,} bytes. Without the large {big[0]} run: {rest_raw:,} to {rest_kept:,} "
          f"(-{1 - rest_kept / rest_raw:.0%}).".replace("%)", " %)"),
          "Samples, not a benchmark of your workload."])


def pair_panel(y, title, rows, unit_max):
    """One measure with its own scale: (label, value, shown value, colour) rows."""
    body = [text(24, y, title, 14, weight=600)]
    for i, (label, value, shown, fill) in enumerate(rows):
        top = y + 12 + i * 26
        width = 370 * value / unit_max
        body += [text(24, top + 14, label), bar(170, top, width, fill), text(178 + width, top + 14, shown)]
    return body


def against_official():
    body = pair_panel(66, "Launch to first visible window (seconds)",
                      [("ccx", 0.56, "0.56 s", ACCENT), ("Official app", 0.73, "0.73 s", OTHER)], 0.73)
    body += pair_panel(158, "Private working set, idle (MB)",
                       [("ccx", 37, "37 MB, 1 process", ACCENT), ("Official app", 717, "717 MB, 10 to 11 processes", OTHER)], 717)
    save("against-official-app.svg", "ccx against the official desktop app (same PC, lower is better)", 274, body,
         ["2026-12-12, medians of 8 interleaved launches. ccx: mock CLI, 2,000 rows. Official app 18.35363.2.",
          "Neither figure includes a claude CLI process."])


def starting_context():
    rows = [("Without ccx's switches", 32816, OTHER), ("Short skill list", 30209, ACCENT),
            ("+ connectors off", 27406, ACCENT)]
    body, y = [], 56
    for label, tokens, fill in rows:
        width = 370 * tokens / rows[0][1]
        saved = rows[0][1] - tokens
        body += [text(24, y + 14, label), bar(210, y, width, fill),
                 text(218 + width, y + 14, f"{tokens:,}" + (f"  (-{saved:,})" if saved else ""))]
        y += 28
    save("starting-context.svg", "Tokens in the first request of a new session", y + 52, body,
         ["haiku, CLI 2.1.339, input + cache tokens, built app, one turn each in a new folder (2026-12-08)."])


def prewarm():
    body = legend(58, [("Cold process", OTHER), ("Pre-warmed", ACCENT)])
    y = 82
    for label, cold, warm in [("First spike", 2.94, 1.48), ("Re-run", 1.62, 1.00)]:
        body.append(text(24, y + 25, label))
        for i, (value, fill) in enumerate([(cold, OTHER), (warm, ACCENT)]):
            width = 430 * value / 2.94
            body += [bar(130, y + i * 20, width, fill), text(138 + width, y + i * 20 + 14, f"{value:.2f} s")]
        y += 56
    save("prewarm.svg", "Enter to first token with a pre-warmed claude process", y + 52, body,
         ["Median of 3 runs each, haiku, empty temp folder (2026-12-06). Lower is better."])


def cost_by_context():
    rows = [("under 50K", 3.0, 1.1), ("50K to 100K", 16.3, 8.3), ("100K to 200K", 31.4, 20.6),
            ("200K to 400K", 28.9, 30.3), ("over 400K", 20.4, 39.6)]
    body = legend(58, [("Share of responses", OTHER), ("Share of cost", ACCENT)])
    y = 82
    for label, responses, cost in rows:
        body.append(text(24, y + 25, label))
        for i, (value, fill) in enumerate([(responses, OTHER), (cost, ACCENT)]):
            width = 470 * value / 40
            body += [bar(140, y + i * 20, width, fill), text(148 + width, y + i * 20 + 14, f"{value:.1f} %")]
        y += 50
    save("cost-by-context.svg", "Why context size matters: cost by context of the response", y + 70, body,
         ["94,289 recorded responses (2026-12-06). Cost is weighted by assumed API price ratios,",
          "not by how plan limits count tokens."])


if __name__ == "__main__":
    for graph in (filter_savings, against_official, starting_context, prewarm, cost_by_context):
        graph()
