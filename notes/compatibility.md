# Kompatibilitas versi: app, plugin WebStorm, ekstensi Chrome

App ASPM (repo ini), plugin WebStorm (`webstorm-plugin-aspm`) dan ekstensi Chrome
(`chrome-extension-module-aspm`) dirilis terpisah. User bisa memakai kombinasi versi apa pun:
app baru dengan plugin lama, atau sebaliknya. Karena itu setiap sisi **wajib** memberi tahu user
kalau sisi lain (atau dirinya sendiri) perlu di-update untuk suatu fitur. Jangan sampai fitur
gagal diam-diam atau hanya muncul "Unknown command."

## Versi private dan versi publik

Tiap sisi punya dua versi:

| | Private (build) | Publik (store) |
|---|---|---|
| App | `Cargo.toml` | `PUBLIC_VERSION` → Microsoft Store |
| Plugin | `plugin.xml` `<version>` | `PUBLIC_VERSION` → JetBrains Marketplace |
| Ekstensi | `manifest.json` `version` | `PUBLIC_VERSION` → Chrome Web Store |

- **Private** naik di setiap perubahan dan menjadi patokan **perbandingan** versi.
- **Publik** hanya naik saat upload ke store, jadi angka di store tidak lompat. `PUBLIC_VERSION`
  berisi versi untuk upload berikutnya. Hanya build store yang membawanya: build script menulisnya
  ke versi package (MSIX Identity, `plugin.xml`, `manifest.json`) dan ke konstanta yang dikirim
  saat handshake. Versi private tetap ikut terkirim.
- **Pesan peringatan** menyebut versi publik untuk sisi yang berasal dari store (versi terpasang
  dan versi minimum), dan versi private untuk build lokal/test. Karena itu setiap syarat minimum
  disimpan berpasangan: versi private + rilis publik pertama yang memuatnya. Kalau rilis publik
  itu belum diketahui (`null`), pesannya meminta "the latest release".

## Handshake (mulai app 2.8.0, plugin 1.8.0, ekstensi 1.4.0; versi publik mulai app 2.10.0, plugin 1.10.0, ekstensi 1.5.0)

| Arah | Bagaimana |
|---|---|
| Plugin → app | Header `X-ASPM-Client-Version: <private>` dan, di build Marketplace, `X-ASPM-Client-Public-Version: <publik>` saat connect WebSocket. |
| App → plugin | Payload `state` berisi `appVersion`, `appPublicVersion` (null kecuali build Store), `features` (daftar fitur), `minPluginVersion` dan `minPluginPublicVersion`. |
| Ekstensi → app | `{"type":"hello","version":<private>,"publicVersion":<publik atau null>}` (`version` sejak 1.1.0). |
| App → ekstensi | Balasan `{"type":"welcome","appVersion":...,"appPublicVersion":...,"minExtensionVersion":...,"minExtensionPublicVersion":...}`. |

Sumber kebenaran (tiap minimum punya pasangan publik):
- App: `src/compat.rs` (`APP_FEATURES`, `MIN_PLUGIN_VERSION`/`MIN_PLUGIN_PUBLIC_VERSION`,
  `MIN_EXTENSION_VERSION`/`MIN_EXTENSION_PUBLIC_VERSION`).
- Plugin: `AspmCompat.java` (`MIN_APP`, konstanta nama fitur, `sinceApp()`).
- Ekstensi: `MIN_APP` di `background.js`.

Yang dilihat user:
- **App**: plugin/ekstensi terlalu tua → baris `WARNING:` di log + dialog sekali per jalan;
  status Chrome jadi oranye "update the ASPM Bridge extension". Plugin terlalu tua juga dikirimi
  `notice` (balon), karena plugin lama belum bisa membaca `minPluginVersion`.
- **Plugin**: banner di tool window + balon sekali per sesi IDE (tombol *Update ASPM...* /
  *Update Plugin...*). Tombol fitur yang tidak ada di `features` app dinonaktifkan, tooltip-nya
  menyebut versi app yang dibutuhkan; action/dialognya menolak dengan pesan yang sama.
- **Ekstensi**: badge `!` oranye + kotak peringatan di popup.

Versi tanpa angka (klien lama yang tidak mengirim versi) dihitung **lebih tua** dari minimum.
Klien seperti itu kemungkinan besar berasal dari store, jadi pesannya menyebut minimum publik.

**Plugin OpenIDEA** (mulai app 2.13.0, plugin 0.2.0) memakai handshake yang sama dengan
`X-ASPM-Client: openidea`, tapi minimumnya `MIN_OPENIDEA_PLUGIN_VERSION` / `minOpenideaPluginVersion`.
Ia mengirim frame binary, dan pesan panjang ke arahnya dipecah: lihat [0007](decisions/0007-klien-openidea.md).
Syarat app-nya ada di `src/compat.rs` plugin itu (`MIN_APP`).

## Checklist saat menambah fitur yang melibatkan lebih dari satu sisi

1. **App menambah perintah/pesan baru untuk plugin** (mis. `diff`):
   - Tambah nama fitur ke `APP_FEATURES` di `src/compat.rs` (beri komentar versi app-nya).
   - Di plugin: tambah konstanta di `AspmCompat`, isi `sinceApp()` dengan versi app pertama
     (pasangan private + publik), nonaktifkan tombol/action dengan
     `AspmCompat.missingFeatureMessage(...)`.
2. **Plugin butuh perilaku app yang baru** (bukan sekadar fitur opsional): naikkan `MIN_APP`
   di `AspmCompat.java`.
3. **App butuh plugin baru** (mis. protokol berubah, atau fitur besar yang ingin dipakai user
   dari IDE): naikkan `MIN_PLUGIN_VERSION` di `src/compat.rs` **ke versi plugin yang sudah
   dirilis bersama fitur itu**.
4. **App mengirim pesan baru ke ekstensi** (mis. `stop`): naikkan `MIN_EXTENSION_VERSION`.
   Kalau ekstensi butuh app baru: naikkan `MIN_APP` di `background.js`.
5. **Setiap minimum yang dinaikkan wajib diberi pasangan publik**: rilis publik pertama sisi itu
   yang memuat versi private tersebut. Kalau belum dirilis, isi dengan `PUBLIC_VERSION` sisi itu
   (rilis publik berikutnya), dan pastikan rilis itu memang membawa fitur tersebut. `null` hanya
   kalau versi store-nya belum diketahui sama sekali.
6. Pesan peringatan harus menyebut **apa** yang perlu di-update, **versi minimum**, dan **cara**
   update (Microsoft Store / Settings > Plugins / chrome://extensions).
7. Perintah baru dari plugin ke app tetap diberi fallback bila memungkinkan (contoh: `pull`
   jatuh ke `clone` kalau app menjawab "Unknown command.").
8. Bump versi private semua repo yang berubah (SemVer), lalu perbarui tabel di bawah.

## Rilis publik

Isi saat user mengonfirmasi upload ke store. Setelah itu, naikkan `PUBLIC_VERSION` sisi itu untuk
rilis berikutnya, lalu periksa pasangan publik di semua minimum (langkah 5 di atas).

| Sisi | Publik | Private | Catatan |
|---|---|---|---|
| App (Microsoft Store) | 2.3.0 | 2.3.0 | Sebelum ada pemisahan versi |
| App (Microsoft Store) | 2.4.0 | 2.6.0 (`cf6f5b7`) | **Sudah tayang** (dicek 2026-12-22). Tanpa Pull/Diff/Merge dan tanpa handshake |
| App (Microsoft Store) | 2.5.0 | 2.13.0 (`af1d9d1`) | **Sudah tayang** (dicek 2026-12-23). Diff, Merge, Stash, handshake |
| App (Microsoft Store) | 2.6.0 | 2.15.0 (`a67e665`) | **Sudah tayang** (dicek 2026-12-23). Beda `appsscript.json`, ikon tanpa gradasi |
| App (Microsoft Store) | 2.7.0 | 2.16.0 (`c2d3f95`) | **Sudah tayang** (dicek 2026-12-23). Open on IDE (OpenIDEA atau WebStorm) |
| Plugin (JetBrains Marketplace) | 1.4.0 | 1.4.0 | Sebelum ada pemisahan versi |
| Plugin (JetBrains Marketplace) | 1.5.0 | 1.6.0 (`fb7f239`) | **Sudah tayang** (dicek 2026-12-22). Tanpa Diff dan tanpa handshake |
| Plugin (JetBrains Marketplace) | 1.6.0 | 1.12.2 (`0f118b2`) | **Sudah tayang** (dicek 2026-12-23). Diff, merge tool, handshake |
| Plugin (JetBrains Marketplace) | 1.7.0 | 1.14.0 (`96de7e0`) | Di-upload 2026-12-23, menunggu review. Beda `appsscript.json`, ikon tanpa gradasi |
| Ekstensi (Chrome Web Store) | 1.1.3 | 1.1.3 | Sebelum ada pemisahan versi |
| Ekstensi (Chrome Web Store) | 1.2.0 | 1.3.0 (`9c4d15d`) | **Sudah tayang** (dicek 2026-12-22). Punya Stop; mengirim 1.2.0 sebagai versi private |
| Ekstensi (Chrome Web Store) | 1.3.0 | 1.6.0 (`d0c53ea`) | Di-submit 2026-12-23, menunggu peninjauan. Handshake versi, tautan ke Store, ikon tanpa gradasi |

**Versi di tabel ini sudah rilis: jangan pernah di-build ulang atau ditimpa.** Sebelum build store,
pastikan `PUBLIC_VERSION` lebih tinggi dari versi yang tayang. Kalau masih sama, naikkan dulu.

File lokal `dist/ASPM_2.4.0.0_x64.msix` (19 Des, ukurannya beda dari paket di Store) dan
`aspm-webstorm-plugin-1.5.0-marketplace.zip` (berisi private 1.12.0, padahal yang tayang 1.6.0)
**bukan** isi yang tayang, karena tertimpa build sesudahnya. Jangan di-upload atau dibagikan.

Cara mengecek versi yang tayang tanpa login:
- App: `https://displaycatalog.mp.microsoft.com/v7.0/products/9P116KDPH87J?market=US&languages=en-US&fieldsTemplate=Details`
  (cari `PackageFullName`).
- Plugin: `https://plugins.jetbrains.com/api/plugins/36612/updates` (`approve` dan `listed` harus `true`).
- Ekstensi: `https://chromewebstore.google.com/detail/dhpaikjlkekfoihfknfommfkcgeoajlp` (kolom Version).

Rilis publik berikutnya (`PUBLIC_VERSION`): app 2.8.0, plugin 1.7.1, ekstensi 1.3.1. Kalau rilis berikutnya memuat fitur baru, naikkan MINOR sebelum build store.

## Riwayat fitur lintas sisi

| Fitur | App | Plugin | Ekstensi |
|---|---|---|---|
| Run function lewat Chrome | (awal) | – | 1.1.0 |
| Stop function | 2.4.0 | 1.5.0 | 1.2.0 |
| Pull / Diff / Merge / Stash / Discard, prompt sync | 2.7.0 | 1.7.0 | – |
| Handshake versi (peringatan update) | 2.8.0 | 1.8.0 | 1.4.0 |
| Versi publik di handshake (`*PublicVersion`) | 2.10.0 | 1.10.0 | 1.5.0 |
| Merge tool 3 panel, Abort Merge, Use Local / Use Google (`merge_tool`) | 2.9.0 | 1.9.0 | – |
| Klien OpenIDEA (`openidea`) | 2.13.0 | OpenIDEA 0.2.0 | – |
| Beda isi `appsscript.json` di prompt Push, jawaban `use_remote` (`manifest_diff`) | 2.14.0 | 1.13.0 | – |
| Banner konflik di atas file (Resolve / Use Local / Use Google / Abort), hanya plugin | 2.9.0 (`merge_tool`) | 1.11.0 | – |
| Bandingkan dua versi script atau library (`version_diff`: `script_versions`, `compare_versions`) | 2.19.0 (publik 2.8.0) | OpenIDEA 0.7.0; belum di WebStorm | – |
| Satu folder terdaftar dua kali: plugin mendahulukan entri aktif, app memberi peringatan (berdiri sendiri, tanpa syarat minimum) | 2.18.0 | 1.14.1, OpenIDEA 0.6.1 | – |
