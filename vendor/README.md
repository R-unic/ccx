# Vendored crates

## gpui 0.2.2

A copy of `gpui` 0.2.2 from crates.io (Apache-2.0, `gpui/LICENSE-APACHE`), used through `[patch.crates-io]` in the
workspace `Cargo.toml`. `examples/`, `tests/`, `docs/` and their manifest sections are left out.

**Why:** ccx draws emoji with a bundled font. Stock GPUI on Windows looks for fallback fonts only among installed
system fonts, so a font added with `add_fonts` can never be a fallback and every emoji comes out as Segoe UI Emoji.

**The change** (`gpui/src/platform/windows/direct_write.rs`, marked `ccx:`): when a font named `Twemoji COLRv0` has
been added with `add_fonts`,

- every font falls back to it before the system's fallbacks (a character the text font has, such as a digit or ©,
  stays in the text font);
- keycap sequences (1️⃣) are set in it outright, since they start with a digit and no fallback would be asked.

**Upgrading gpui:** copy the new release the same way, then re-apply the `ccx:` blocks. Delete this copy once GPUI can
fall back to an added font by itself.
