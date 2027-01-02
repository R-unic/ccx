# Versioning, releases and auto-update

How a change becomes a numbered release, and how an installed ccx picks it up. Built: `tools/release.ps1`,
`.github/workflows/{release,ci}.yml`, `crates/ccx-app/src/{updates,selfupdate,rtk_update}.rs`.

## Versioning

- One version for the whole workspace: `[workspace.package] version` in `Cargo.toml` (SemVer, `0.x` while the app is young).
  `ccx.exe` reports it in Settings > About and the log line at start. Do not edit it by hand: the release workflow does.
- Releases are git tags `vX.Y.Z` on the branch, a GitHub release per tag, and a section in `CHANGELOG.md`.

## When a release happens

`release.yml` runs on every push to `main`/`master`, on a Monday schedule, and by hand (Actions > release > Run workflow:
bump, force, dry run). `tools/release.ps1` looks at the commits since the last `v*` tag and releases when

- at least **3 user-visible commits** are waiting, or
- any has been waiting longer than **14 days** (the Monday run picks up small backlogs), or
- it was forced from the Actions tab.

Change the numbers with `-Threshold` / `-MaxAgeDays` in the workflow, or run `pwsh tools/release.ps1 -DryRun` to see what
would go out now.

With no tag yet, the version already in `Cargo.toml` is released as is. Every later release is a bump.

## What the commit messages decide

Commits are **conventional commits**: `type(scope): description`, type one of `feat fix perf refactor docs test chore ci
build style revert`. Enforced by `tools/check-commit.sh`: a `commit-msg` hook (`.githooks`, enabled with
`git config core.hooksPath .githooks` once per clone) and a `commits` job in `ci.yml` for pull requests. The release
script still reads old free-form subjects (feature unless they start with "Fix"), which is how history before this rule
is classified.

| Subject | Changelog section | Version bump |
|---|---|---|
| `feat: ...` (free-form legacy subjects count as this) | Features | minor |
| `fix: ...` | Fixes | patch (when only fixes are pending) |
| `perf:`, `refactor:` | Other changes | minor |
| `docs:`, `readme:`, `test:`, `chore:`, `ci:`, `build:`, `style:` | hidden, not counted | none |
| `type!: ...`, or `BREAKING CHANGE` in the body | as above | major (minor while 0.x) |
| `[skip release]` anywhere in the message | hidden, not counted | none |

The first line of the commit is the changelog line, so write it for a reader of the release page. A scope
(`fix(tray): ...`) becomes a prefix. The newest `vX.Y.Z` tag reachable from the branch is the baseline.

## What the workflow does

1. `tools/release.ps1` decides; if due it bumps `Cargo.toml` and the workspace entries in `Cargo.lock`, writes the
   `CHANGELOG.md` section and `release-notes.md` (not committed).
2. `cargo build --release --locked -p ccx-app` on `windows-latest`.
3. `tools/install.ps1 -Zip` packs `ccx.exe` plus `src\` into `ccx-windows-x64.zip`, with a `.sha256` beside it.
4. Only now: commit `chore(release): vX.Y.Z [skip ci]`, tag, push both atomically, `gh release create` with the notes.

A failed build therefore leaves no tag and no commit; fixing it and pushing releases everything that was waiting. If
the branch moves while the build runs, the atomic push fails and the next run redoes it. `ci.yml` builds and tests every
push and pull request; a release only needs the build to pass, so look at CI before merging.

## Auto-update (installed copies)

The updater thread that keeps `claude`, `cswap` and [`rtk`](#rtk) current (Settings > About, `auto_update`, every 12 h,
Check now) also checks `https://api.github.com/repos/R-unic/ccx/releases/latest`. A newer version than the running one is
downloaded (`curl.exe`), checked against the `.sha256`, unpacked (`tar.exe`) and swapped in: the running exe is renamed
aside (Windows allows that), the new one copied in, `src\` replaced. A tray notification says "ccx updated a → b, restart to
use it"; the new version runs after a restart. Nothing restarts ccx for you.

- Only an **installed** copy (`ccx.exe` with `src\` beside it, from `tools/install.ps1`) updates itself. A checkout or
  `target\release` build never does, and `--mock` runs and tests have no updater.
- `src\` is replaced so hot reload does not rebuild old source over the new exe. Claude edits that source on request, so
  it is only replaced when **nothing was edited since the install** (`installed.json` next to the exe holds the version
  and install time; any `.rs` or `Cargo.toml` file newer than that blocks the update). Then Settings > About says
  "x is available, but the installed source was edited" and nothing is touched. To take the update, merge by hand, or
  reinstall from the release zip or a fresh checkout (`tools\install.ps1`) and re-apply your edits.
- An install made before `installed.json` existed has no stamp and is treated as edited: run `tools\install.ps1` once from
  an up-to-date checkout.
- The build cache `src\target` survives the swap, so the next hot reload stays incremental.
- Failures (offline, no release yet, bad checksum) show in About and the log; the next check retries.
- Turning `auto_update` off stops all four updaters.

### rtk

rtk has no update command, so ccx installs its releases (`https://api.github.com/repos/rtk-ai/rtk/releases/latest`) itself,
on the same schedule and switch. It must be on PATH when ccx starts.

- The download must have the SHA-256 that GitHub names for it, and must start and give the release's version, before it
  takes the old one's place.
- **The edition stays:** `rtk`, or `rtk-oss` without the pipeline engine and its other licence. A version from before 1.0
  becomes `rtk-oss`, which has the same content.
- **Left alone:** a copy that Cargo, Scoop, Chocolatey, WinGet, mise, Rokit or npm keeps, and Rust Type Kit, another program
  named `rtk`.
- The old program is moved aside and deleted once it no longer runs. If its folder takes no new files without
  administrator rights (`C:\Windows`), it is written over instead. That works only while rtk does not run, so ccx waits up to
  five minutes for such a moment and otherwise tries again at the next check.

## Repository setup

- The first release run, with no tag, released `v0.2.0`.
- Settings > Actions > General > Workflow permissions must let the default token write contents. If the branch is
  protected, allow the Actions bot to push.
- To rehearse: Actions > release > Run workflow with *dry run* ticked prints the plan and builds nothing.
- The updater's end-to-end check against a real release is still [open](roadmap/verification.md).
