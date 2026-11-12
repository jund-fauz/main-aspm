# ASPM — Apps Script Project Manager

Windows app to clone, push and run Google Apps Script projects with
[clasp](https://github.com/google/clasp), written in Rust (egui).

- **Clone Ulang**: re-clones the checked projects, keeping the files listed in **Settings**
  (default `.idea`, `.gitignore`, `global.d.ts`, `index.d.ts`, `tsconfig.json`).
- **Add Project**: by script ID, editor URL, or title (title search covers standalone scripts only).
- Per project: **Del**, **Edit**, **Push** (`clasp push`), **Run** (runs a function in Chrome
  through the [ASPM Bridge extension](chrome-extension/README.md)), **WebStorm**.

Projects and settings live in `%USERPROFILE%\.clasp_automator_config.json` and
`%USERPROFILE%\.clasp_automator_settings.json`.

Requires Node.js with clasp installed and logged in (`npm i -g @google/clasp`, `clasp login`).

## Build

Same toolchain as Lirih: Rust GNU target plus MinGW's `dlltool`
(`winget install BrechtSanders.WinLibs.POSIX.UCRT`). `rust-toolchain.toml` selects the GNU toolchain.

```
cargo build --release
cargo test                                      # unit + bridge tests
cargo test live_clone -- --ignored --nocapture  # real clasp list/versions/clone into a temp folder
```

`dlltool` must be on PATH (it lives in `%LOCALAPPDATA%\Microsoft\WinGet\Packages\BrechtSanders.WinLibs*\mingw64\bin`).

## MSIX

```
.\packaging\package.ps1
#   first time only, PowerShell as Administrator:
#   Import-Certificate -FilePath dist\ASPMTest.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople
#   then double-click dist\ASPM_<version>_x64.msix
```

The script builds the release exe, downloads `Microsoft.Windows.SDK.BuildTools` (makeappx/makepri/signtool)
into `.tools\` on first run, and signs with a self-signed `CN=JundFauz` certificate.
Icons are regenerated with `packaging\make-icons.ps1`.
