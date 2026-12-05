# ccx brand assets

Original mark, no Anthropic names, logos or shapes: a filled and an outlined rounded square, offset.
Chosen from the concepts in `docs/ref/brand/` (concept 1).

| File | Use |
|---|---|
| `ccx.svg` | Master, 256 px, dark tile with border. |
| `ccx-small.svg` | Simplified variant used for the 16-32 px icon frames. |
| `ccx-mono.svg` | One colour (`currentColor`), for themed UI use. |
| `../ccx.ico` | 16, 24, 32, 48, 64, 128, 256 px frames, embedded in the exe by `crates/ccx-app/build.rs`. |
| `../ccx.png` | 256 px preview of the icon. |

Regenerate the icon and preview: `powershell -File tools/make-icon.ps1` (draws the same geometry as the SVGs).
In the app the home and sidebar marks are drawn with GPUI shapes from the theme colours (`chat.rs`, `brand_mark`).
