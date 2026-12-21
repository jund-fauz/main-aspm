# 0007. Plugin OpenIDEA sebagai klien tersendiri

- Tanggal: 2026-12-21
- Status: Diterima (diminta pengguna), dikerjakan di app 2.13.0

## Konteks

Plugin ASPM untuk OpenIDEA (`openidea/plugins/webstorm-plugin-aspm`) versi 0.1.0 harus mengaku sebagai
`webstorm` dan mengirim tiap perintah lewat proses PowerShell. Sebabnya: app hanya menerima identitas
`webstorm` dan frame text, sedangkan WebSocket OpenIDEA hanya bisa mengirim frame binary. OpenIDEA juga
memutus koneksi kalau satu pesan masuk lebih dari 1 MiB, atau kalau antreannya lebih dari 8 MiB.

## Keputusan

- `X-ASPM-Client: openidea` diterima, dengan syarat yang sama seperti `webstorm` (tanpa `Origin`).
- Versi minimumnya terpisah: `MIN_OPENIDEA_PLUGIN_VERSION`, dikirim sebagai `minOpenideaPluginVersion`.
  Plugin ini punya garis versi sendiri dan belum ada di store.
- Perintah dari plugin boleh datang sebagai frame text atau binary; isinya tetap JSON.
- Pesan ke OpenIDEA yang lebih dari 512 KiB dipecah menjadi beberapa frame binary: satu byte penanda
  (1 = masih ada lanjutan, 0 = bagian terakhir), lalu potongan byte JSON-nya. Pesan pendek tetap satu frame text.
- Jawaban lebih dari 6 MiB diganti `cmd_result` gagal yang menyuruh memakai jendela ASPM.
- Fitur `openidea` di `APP_FEATURES` menandai app yang mendukung semua ini.

## Alternatif yang ditolak

- **Tetap lewat PowerShell:** lambat per perintah, dan app menyebut plugin ini "WebStorm plugin".
- **Memecah pesan untuk semua klien:** plugin WebStorm tidak membutuhkannya dan versi lamanya akan rusak.
- **Potongan sebagai JSON:** isinya harus di-escape dua kali, jadi ukurannya bisa berlipat.

## Konsekuensi

- Plugin WebStorm dan ekstensi Chrome tidak berubah.
- Rilis Store berikutnya (2.5.0) harus memuat 2.13.0 atau lebih baru, karena plugin OpenIDEA menunjuk ke sana.

## Dampak ke API publik/SemVer

Tambahan yang kompatibel di protokol: MINOR, 2.12.1 menjadi 2.13.0.
