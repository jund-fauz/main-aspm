# AGENTS.md — Panduan untuk AI Coding Agent

> File ini dibaca otomatis oleh coding agent (Claude Code, Codex, Cursor, dsb.).
> Bahasa: Indonesia; istilah teknis dan nama file/perintah tetap dalam bahasa Inggris.

## Ringkasan Project

**ASPM — Apps Script Project Manager** adalah aplikasi desktop Windows (GUI) untuk
clone, push, dan run project Google Apps Script menggunakan
[clasp](https://github.com/google/clasp).

- **Tech stack**: Rust (edition 2024) + native WinUI 3 via
  [`windows-reactor`](https://crates.io/crates/windows-reactor), single-instance native Windows.
- **UI**: deklaratif murni Rust/WinUI 3 (`windows-reactor`), tidak ada HTML/webview atau XAML di sisi app.
- **Integrasi Chrome**: fitur **Run** berjalan lewat
  [ASPM Bridge extension](chrome-extension/README.md) (WebSocket `tungstenite`).

Fitur utama per project:
- **Pull** (dulu *Clone Ulang*; tombol per baris project) — fetch remote ke folder temp, lalu
  kosongkan folder project kecuali file di **Settings** (default `.idea`, `.gitignore`,
  `global.d.ts`, `index.d.ts`, `tsconfig.json`) dan tulis file remote. Kalau ada perubahan lokal
  sejak sync terakhir, tanya dulu: *Stash & Pull* / *Discard & Pull* / *Cancel*.
- **Diff** — dialog lokal vs remote (Google) per file, dengan aksi ala git: **Merge** (3-way,
  marker konflik), **Stash**, **Stash Pop**, **Drop Stash**, **Discard**, plus Pull/Push. Selama
  merge masih konflik: **Use Local** / **Use Google** per file dan **Abort Merge**; status merge
  disimpan di `merge.json` (lihat `sync::MergeState`), plugin membuka merge tool 3 panel IntelliJ.
- **Push** — ditolak kalau masih ada marker konflik; kalau remote berubah sejak sync terakhir,
  tanya *Merge* / *Force Push* / *Cancel*. Kalau `appsscript.json` berbeda, prompt-nya menampilkan
  setelan yang beda + diff-nya (`sync::manifest_diff`): *Push & Overwrite* / *Use Google's & Push* /
  *Skip Push*.
- **Add Project** — by script ID, editor URL, atau judul (pencarian judul hanya
  untuk standalone scripts).
- Per project: **Pull**, **Diff**, **Del**, **Edit**, **Push** (`clasp push`), **Run**, **Stop**, **Open on IDE** (menu OpenIDEA / WebStorm yang ter-install).

## Struktur Source

- `src/main.rs` — entry point + setup `windows-reactor`.
- `src/app.rs` — UI utama (komponen `windows-reactor`) dan state aplikasi.
- `src/clasp.rs` — wrapper pemanggilan CLI `clasp`.
- `src/config.rs` — baca/tulis config & settings.
- `src/clean.rs` — pembersihan folder saat Pull (mempertahankan file settings).
- `src/recycle.rs` — opsi *Also delete folder on disk* saat Del: cek pengaman + pindah ke Recycle Bin.
- `src/sync.rs` — model ala git: base (snapshot remote saat Pull/Push/Merge terakhir, di
  `%USERPROFILE%\.aspm\sync\`), baca file lokal (`clasp status --json`), fetch remote ke folder
  temp (`clasp clone ... -P .`), diff (Myers), merge 3-way, stash/discard, status merge
  (`merge.json`: isi file sebelum merge untuk Abort + 3 sisi tiap file konflik).
- `src/bridge.rs` — server WebSocket untuk ASPM Bridge extension.
- `src/single_instance.rs` — pencegahan instance ganda.
- `src/util.rs` — util umum.
- `chrome-extension/` — ekstensi Chrome (manifest, popup, background).
- `packaging/` — script & asset MSIX (`package.ps1`, `make-icons.ps1`,
  `AppxManifest.template.xml`, `Assets/`).

## Build & Test

```
cargo build --release
cargo test                                      # unit + bridge tests
cargo test live_clone -- --ignored --nocapture  # real clasp list/versions/clone
```

> Perhatikan: test integrasi `live_clone` di-ignore dan hanya dijalankan manual
> karena butuh `clasp` yang sudah login dan akses jaringan.

## Toolchain (PENTING — tidak standar)

- **Rust GNU target** (bukan MSVC default). `rust-toolchain.toml` sudah memilih
  GNU toolchain — **jangan ubah ke MSVC** tanpa alasan jelas.
- Butuh MinGW `dlltool` di PATH. Toolchain sama dengan project "Lirih":
  `winget install BrechtSanders.WinLibs.POSIX.UCRT`.
  `dlltool` ada di `%LOCALAPPDATA%\Microsoft\WinGet\Packages\BrechtSanders.WinLibs*\mingw64\bin`.

## Runtime Dependencies (bukan bagian dari build)

- Node.js dengan clasp ter-install global dan sudah login:
  ```
  npm i -g @google/clasp
  clasp login
  ```
  Saat start, ASPM mengecek clasp (`clasp::check_setup`). Kalau belum ada, dialog onboarding
  menawarkan install (`npm install -g @google/clasp`, atau `bun add -g` kalau npm tidak ada) lalu
  `clasp login`. Kalau Node.js dan Bun dua-duanya tidak ada, dialog menawarkan install salah satunya lewat
  winget (`clasp::Runtime`). PATH dibaca ulang dari registry, jadi runtime yang baru dipasang terdeteksi
  tanpa restart. clasp lewat Bun jalan (shim Bun memakai Bun kalau Node.js tidak ada), tapi resminya clasp
  hanya mendukung Node.js >= 20.
- Fitur **Run** butuh ASPM Bridge extension terpasang di Chrome.

## Config & State

Data project dan settings disimpan di (bukan di dalam repo):
- `%USERPROFILE%\.clasp_automator_config.json`
- `%USERPROFILE%\.clasp_automator_settings.json`

Jangan ubah format JSON ini tanpa migrasi, karena memengaruhi kompatibilitas data
pengguna yang sudah ada.

## Packaging (MSIX untuk Microsoft Store)

### Versi private dan versi publik

App punya dua versi:

- **Private**: `version` di `Cargo.toml`. Naik di **setiap** perubahan (SemVer), dipakai build
  lokal/test, log, dan handshake dengan plugin/ekstensi.
- **Publik**: file `PUBLIC_VERSION`. Ini versi yang tampil di Microsoft Store, jadi tidak boleh
  lompat. Isinya **versi untuk upload Store berikutnya**. Setelah user bilang versi itu sudah di-upload, catat di
  tabel "Rilis publik" di `notes/compatibility.md`, dan naikkan `PUBLIC_VERSION` satu langkah
  (SemVer, dibanding rilis publik sebelumnya) di perubahan berikutnya.

Build Store membawa versi publiknya (`ASPM_PUBLIC_VERSION` saat compile → `appPublicVersion`),
jadi peringatan versi di plugin/ekstensi menyebut angka yang memang ada di Store.

### Build

**WAJIB build MSIX setiap kali versi app di-bump** (setelah commit, sebelum lapor selesai):
`package.ps1` lalu `package.ps1 -Sign`. Hasilnya di `dist\`:
`ASPM_<publik>_x64.msix` (Store) **dan** `ASPM_<private>_x64_test.msix` (uji lokal). Keduanya
di-compile terpisah (exe Store berisi versi publik), jadi **jangan pakai `-SkipBuild`** untuk yang
kedua (script menolak kalau exe dibuat untuk jenis lain). `cargo build` / `cargo test` saja tidak
cukup: tanpa MSIX, user tidak bisa memasang versi baru. Sebutkan path kedua file itu di laporan.
(`dist\` tidak di-commit.)

```
# Upload ke Store (unsigned; Store yang menandatangani; versi publik) -> dist\ASPM_<publik>_x64.msix
.\packaging\package.ps1

# Test install lokal (self-signed; versi private) -> dist\ASPM_<private>_x64_test.msix
.\packaging\package.ps1 -Sign
#   pertama kali saja, PowerShell sebagai Administrator:
#   Import-Certificate -FilePath dist\ASPMTest.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople
```

Identity package default dari Partner Center:
`JundFauz.ASPM` / `CN=ED3365CF-85D9-4F71-B6D8-7B30D30F92F0` / `JundFauz`
(Store ID `9P116KDPH87J`, PFN `JundFauz.ASPM_xaz89ks5nhb3m`).

`package.ps1` membangun release exe dan mengunduh `Microsoft.Windows.SDK.BuildTools`
(makeappx/makepri/signtool) ke `.tools\` saat pertama dijalankan. Icon diregenerasi
dengan `packaging\make-icons.ps1`.

## Konvensi & Catatan Penting

- **Catatan proyek ada di `notes/`** (format seamlink): baca `notes/README.md` dulu. Keputusan desain di `notes/decisions/NNNN-*.md` (tidak diedit ulang; keputusan baru menggantikan yang lama), jurnal harian di `notes/journal/`, rancangan di `notes/briefs/`. Setiap keputusan yang disepakati dengan pengguna dicatat di sana, bukan hanya di memori agent, supaya sinkron di semua device.
- **Kompatibilitas versi app ↔ plugin ↔ ekstensi**: baca `notes/compatibility.md` sebelum menambah fitur yang melibatkan plugin WebStorm atau ekstensi Chrome. Fitur baru wajib memperingatkan user kalau sisi lain perlu di-update (`src/compat.rs`).

- **Jangan sentuh `target/`, `dist/`, `.tools/`, dan `__pycache__/`** — hasil build
  dan tooling yang diunduh.
- Saat menambah/mengubah fitur, **bump version (private) di `Cargo.toml`** dan update
  `CHANGELOG.md` (jika ada).
- Fitur yang menambah/mengubah file yang dipertahankan saat Pull harus
  tetap konsisten dengan daftar default di **Settings**.
- `aspm.rc` + `build.rs` + `embed-resource` dipakai untuk embed ikon & metadata
  Windows ke exe — jangan hapus tanpa memahami efeknya ke branding.
