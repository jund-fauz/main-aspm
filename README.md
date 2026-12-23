# ASPM — Apps Script Project Manager

Windows app to clone, push and run Google Apps Script projects with
[clasp](https://github.com/google/clasp), written in Rust (WinUI 3 via `windows-reactor`).

- **Pull** (formerly *Clone Ulang*): replaces the local files with the code on Google, keeping the
  files listed in **Settings** (default `.idea`, `.gitignore`, `global.d.ts`, `index.d.ts`,
  `tsconfig.json`). It fetches first, so a failed fetch leaves the folder untouched, and asks
  before overwriting local changes (*Stash & Pull* / *Discard & Pull*).
- **Diff**: local files vs Google, file by file, with git-like actions: **Merge** (3-way, conflicts
  marked with `<<<<<<< LOCAL` / `=======` / `>>>>>>> REMOTE`), **Stash**, **Stash Pop**,
  **Drop Stash**, **Discard**, plus Pull and Push. While a merge has conflicts: **Use Local** /
  **Use Google** per file (like `git checkout --ours/--theirs`) and **Abort Merge** (like
  `git merge --abort`); the WebStorm plugin opens conflicts in the IDE's 3-way merge tool.
- **Push** refuses to push files with unresolved conflict markers, and asks (*Merge* / *Force Push*)
  when Google has changes made since your last Pull/Push.
- **Add Project**: by script ID, editor URL, or title (title search covers standalone scripts only).
- Per project: **Pull**, **Diff**, **Del**, **Edit**, **Push** (`clasp push`), **Run** (runs a function in Chrome
  through the [ASPM Bridge extension](chrome-extension/README.md)), **Open on IDE** (OpenIDEA or WebStorm, whichever is installed).

Projects and settings live in `%USERPROFILE%\.clasp_automator_config.json` and
`%USERPROFILE%\.clasp_automator_settings.json`. The sync base (the files as of the last
Pull/Push/Merge) and stashes live in `%USERPROFILE%\.aspm\sync\<folder>-<hash>\`, outside the
project so clasp never pushes them. Tracked files are what `clasp status --json` lists.

Requires Node.js with clasp installed and logged in (`npm i -g @google/clasp`, `clasp login`).
On start ASPM checks for clasp; if it is missing, an onboarding dialog installs it (with npm, or bun when
npm is absent) and then runs `clasp login`. With neither Node.js nor Bun it offers to install one of them
with winget (or links to their download pages), then continues with clasp.

## Build

Same toolchain as Lirih: Rust GNU target plus MinGW's `dlltool`
(`winget install BrechtSanders.WinLibs.POSIX.UCRT`). `rust-toolchain.toml` selects the GNU toolchain.

```
cargo build --release
cargo test                                      # unit + bridge tests
cargo test live_clone -- --ignored --nocapture  # real clasp list/versions/pull + diff into a temp folder
```

`dlltool` must be on PATH (it lives in `%LOCALAPPDATA%\Microsoft\WinGet\Packages\BrechtSanders.WinLibs*\mingw64\bin`).

## MSIX

```
# Store upload (unsigned; the Store signs it) -> dist\ASPM_<version>_x64.msix
.\packaging\package.ps1

# Local test install (self-signed) -> dist\ASPM_<version>_x64_test.msix
.\packaging\package.ps1 -Sign
#   first time only, PowerShell as Administrator:
#   Import-Certificate -FilePath dist\ASPMTest.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople
```

Package identity defaults come from Partner Center (**Apps and games → ASPM → Product identity**):
`JundFauz.ASPM` / `CN=ED3365CF-85D9-4F71-B6D8-7B30D30F92F0` / `JundFauz`
(Store ID `9P116KDPH87J`, PFN `JundFauz.ASPM_xaz89ks5nhb3m`).

The script builds the release exe and downloads `Microsoft.Windows.SDK.BuildTools` (makeappx/makepri/signtool)
into `.tools\` on first run. Icons are regenerated with `packaging\make-icons.ps1`.
