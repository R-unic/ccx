# Fonts

## twemoji-colrv0.ttf

The emoji ccx draws. Built by [reupen/colour-fonts](https://github.com/reupen/colour-fonts) (release `twemoji@2.2.0`,
file `twemoji-colrv0.ttf`, from Twemoji 17.0.3), then **modified** by `tools/patch_emoji_font.py`:

- sequences that contain U+FE0F (heart on fire, the rainbow flag) also match without it, which DirectWrite needs;
- the near-black text symbols (✔ ✖ ➕ ➖ ➗ ➰ ➿ 〰 💱 💲) are grey, so they show on a dark theme.

To update it, download the new release and run the script on it.

Graphics: Twemoji, copyright Twitter and contributors, maintained at
[jdecked/twemoji](https://github.com/jdecked/twemoji), licensed under
[CC-BY 4.0](https://creativecommons.org/licenses/by/4.0/).

GPUI on Windows draws only COLR version 0 colour fonts, and finds this one by its family name, `Twemoji COLRv0`
(`vendor/README.md`).
