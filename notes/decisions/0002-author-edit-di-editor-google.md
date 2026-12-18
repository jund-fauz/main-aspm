# 0002. Author untuk edit langsung di editor Google dipilih manual

- Tanggal: 2026-12-18
- Status: Diterima, belum dikerjakan.

## Konteks

Dengan satu pintu ([0001](0001-server-riwayat-satu-pintu.md)), Push lewat server selalu punya
author. Tetapi anggota tim masih bisa mengedit langsung di editor Apps Script (mereka butuh akses
edit untuk fitur Run lewat Chrome). Google tidak memberi tahu siapa yang mengedit.

## Keputusan

1. Setiap kali server mengambil kode dari Google dan isinya berbeda dari snapshot terakhir, server
   membuat commit **tanpa author**, dengan sumber "diubah di editor Google".
2. **Semua anggota** boleh memilih author untuk commit itu, untuk sementara.
3. Pemilihan author **per commit** dulu, belum per bagian yang berubah.
4. Server mencatat siapa yang memilih author dan kapan (audit log), dan author bisa diganti lagi
   dengan catatan yang sama.
5. Di blame, baris dari commit tanpa author tampil sebagai *Belum diklaim* sampai author dipilih.

## Alasan

- Tidak ada sumber data yang pasti untuk siapa yang mengedit di editor Google, jadi keputusan
  manusia yang paling jujur.
- Per commit cukup untuk tim kecil dan jauh lebih sederhana dibanding per bagian.

## Konsekuensi

- Kalau dua orang mengedit di editor sebelum ada pengecekan, perubahan mereka tergabung dalam satu
  commit dengan satu author. Kalau ini sering terjadi, pemilihan per bagian (hunk) bisa ditambahkan
  lewat keputusan baru.

## Alternatif yang ditolak (untuk sekarang)

- **Ekstensi Chrome melapor saat user menyimpan di editor.** Bisa memberi author otomatis, tapi
  menambah kerja dan bergantung pada ekstensi terpasang dan login di semua browser. Bisa dipertimbangkan
  nanti.
- **Drive Activity API untuk mencari siapa yang mengedit.** Belum pasti mencatat edit Apps Script
  cukup rinci; perlu dicek sebelum dipakai.
- **Hanya pemilik perubahan yang boleh mengklaim.** Lebih ketat, tapi lebih ribet untuk tim kecil.
