# Kompatibilitas versi: app, plugin WebStorm, ekstensi Chrome

App ASPM (repo ini), plugin WebStorm (`webstorm-plugin-aspm`) dan ekstensi Chrome
(`chrome-extension-module-aspm`) dirilis terpisah. User bisa memakai kombinasi versi apa pun:
app baru dengan plugin lama, atau sebaliknya. Karena itu setiap sisi **wajib** memberi tahu user
kalau sisi lain (atau dirinya sendiri) perlu di-update untuk suatu fitur. Jangan sampai fitur
gagal diam-diam atau hanya muncul "Unknown command."

## Handshake (mulai app 2.8.0, plugin 1.8.0, ekstensi 1.4.0)

| Arah | Bagaimana |
|---|---|
| Plugin → app | Header `X-ASPM-Client-Version: <versi plugin>` saat connect WebSocket. |
| App → plugin | Payload `state` berisi `appVersion`, `features` (daftar fitur) dan `minPluginVersion`. |
| Ekstensi → app | `{"type":"hello","version":...}` (sudah ada sejak 1.1.0). |
| App → ekstensi | Balasan `{"type":"welcome","appVersion":...,"minExtensionVersion":...}`. |

Sumber kebenaran:
- App: `src/compat.rs` (`APP_FEATURES`, `MIN_PLUGIN_VERSION`, `MIN_EXTENSION_VERSION`).
- Plugin: `AspmCompat.java` (`MIN_APP_VERSION`, konstanta nama fitur, `sinceApp()`).
- Ekstensi: `MIN_APP_VERSION` di `background.js`.

Yang dilihat user:
- **App**: plugin/ekstensi terlalu tua → baris `WARNING:` di log + dialog sekali per jalan;
  status Chrome jadi oranye "update the ASPM Bridge extension". Plugin terlalu tua juga dikirimi
  `notice` (balon), karena plugin lama belum bisa membaca `minPluginVersion`.
- **Plugin**: banner di tool window + balon sekali per sesi IDE (tombol *Update ASPM...* /
  *Update Plugin...*). Tombol fitur yang tidak ada di `features` app dinonaktifkan, tooltip-nya
  menyebut versi app yang dibutuhkan; action/dialognya menolak dengan pesan yang sama.
- **Ekstensi**: badge `!` oranye + kotak peringatan di popup.

Versi tanpa angka (klien lama yang tidak mengirim versi) dihitung **lebih tua** dari minimum.

## Checklist saat menambah fitur yang melibatkan lebih dari satu sisi

1. **App menambah perintah/pesan baru untuk plugin** (mis. `diff`):
   - Tambah nama fitur ke `APP_FEATURES` di `src/compat.rs` (beri komentar versi app-nya).
   - Di plugin: tambah konstanta di `AspmCompat`, isi `sinceApp()` dengan versi app pertama,
     nonaktifkan tombol/action dengan `AspmCompat.missingFeatureMessage(...)`.
2. **Plugin butuh perilaku app yang baru** (bukan sekadar fitur opsional): naikkan
   `MIN_APP_VERSION` di `AspmCompat.java`.
3. **App butuh plugin baru** (mis. protokol berubah, atau fitur besar yang ingin dipakai user
   dari IDE): naikkan `MIN_PLUGIN_VERSION` di `src/compat.rs` **ke versi plugin yang sudah
   dirilis bersama fitur itu**.
4. **App mengirim pesan baru ke ekstensi** (mis. `stop`): naikkan `MIN_EXTENSION_VERSION`.
   Kalau ekstensi butuh app baru: naikkan `MIN_APP_VERSION` di `background.js`.
5. Pesan peringatan harus menyebut **apa** yang perlu di-update, **versi minimum**, dan **cara**
   update (Microsoft Store / Settings > Plugins / chrome://extensions).
6. Perintah baru dari plugin ke app tetap diberi fallback bila memungkinkan (contoh: `pull`
   jatuh ke `clone` kalau app menjawab "Unknown command.").
7. Bump versi semua repo yang berubah (SemVer), lalu perbarui tabel di bawah.

## Riwayat fitur lintas sisi

| Fitur | App | Plugin | Ekstensi |
|---|---|---|---|
| Run function lewat Chrome | (awal) | – | 1.1.0 |
| Stop function | 2.4.0 | 1.5.0 | 1.2.0 |
| Pull / Diff / Merge / Stash / Discard, prompt sync | 2.7.0 | 1.7.0 | – |
| Handshake versi (peringatan update) | 2.8.0 | 1.8.0 | 1.4.0 |
| Merge tool 3 panel, Abort Merge, Use Local / Use Google (`merge_tool`) | 2.9.0 | 1.9.0 | – |
