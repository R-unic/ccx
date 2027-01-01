# Installing `claude` and `cswap` from ccx (2026-12-31)

How obtained: a debug `ccx.exe` started with a sandbox profile (`USERPROFILE`, `HOMEDRIVE`/`HOMEPATH`, `APPDATA`,
`LOCALAPPDATA` and `TEMP` redirected, no `claude`, `cswap`, `uv` or `codex` on `PATH`, `UV_NO_MODIFY_PATH=1` so the real
user PATH was left alone), then one click on **Install for me** on the first-run card. One run on one Windows 11 x64 PC.

- All three official installers ran hidden with stdin closed and exited 0 without asking anything.

| Step | Time | Result in `.local\bin` |
|---|---|---|
| `irm https://claude.ai/install.ps1 \| iex` | 60 s | `claude.exe` (313 MB) |
| `irm https://astral.sh/uv/install.ps1 \| iex` (uv 0.14.0) | 13 s | `uv.exe`, `uvx.exe`, `uvw.exe` |
| `uv tool install claude-swap` | 6 s | `cswap.exe`, `claude-swap.exe` |

- Without restarting, the card went to "Installed, not signed in" with **Sign in**, and the Accounts page showed
  cswap's (empty) account list.
- The user's registry `PATH` and the `claude-cli:` URL handler were the same afterwards.

Not tried: signing in after such an install, a PC with neither Git nor Python at all, ARM64, and `UV_NO_MODIFY_PATH`
unset (uv's installer then adds `.local\bin` to the user's PATH).
