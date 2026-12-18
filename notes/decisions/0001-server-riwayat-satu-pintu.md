# 0001. Server riwayat dan blame: satu pintu, satu akun Google utama

- Tanggal: 2026-12-18
- Status: Diterima, belum dikerjakan.

## Konteks

ASPM sekarang punya fitur ala git (Pull, Diff, Merge, Stash, Abort Merge) yang hanya bekerja di
laptop masing-masing: base dan stash disimpan di `%USERPROFILE%\.aspm\sync\`. Tidak ada riwayat
bersama, dan tidak ada cara tahu siapa mengubah baris mana (seperti `git blame`).

Apps Script sendiri tidak punya riwayat per simpan. Yang ada hanya *Versions* (snapshot yang dibuat
sengaja), tanpa catatan siapa yang mengubah. Kode utama harus tetap di Apps Script.

## Keputusan

1. **Server riwayat** menyimpan snapshot kode tiap project dan daftar "commit" (siapa, kapan, pesan,
   sumber). Kode utama tetap di Apps Script; server hanya cermin riwayatnya.
2. **Satu pintu.** Push dari app ASPM dan plugin WebStorm dikirim ke server, lalu server yang
   menulis ke Apps Script. Server tahu siapa yang login, jadi author commit Push selalu pasti.
3. **Satu akun Google utama** dipakai server untuk membaca dan menulis Apps Script. Hanya token akun
   ini yang disimpan (sebagai Worker secret), bukan token tiap anggota tim.
   - Akun utama adalah **Gmail pribadi**, jadi aplikasi OAuth-nya *External*. Statusnya harus
     **In production** (boleh tanpa verifikasi; ada layar peringatan sekali saat akun utama memberi
     izin). Dalam status *Testing*, refresh token dengan scope Apps Script kedaluwarsa tiap 7 hari.
     Perilaku ini dicek ulang saat dikerjakan.
   - Access token disimpan sementara (sekitar 1 jam), tidak diminta ulang di tiap request.
4. **Login tim hanya untuk identitas**: OAuth client terpisah dengan scope `openid email profile`.
   Worker hanya menerima token dengan domain (`hd`) Workspace tempat kerja.
5. **Cloudflare Workers plan gratis, tanpa cron.** Server hanya bekerja saat ada permintaan dari
   WebStorm: project dibuka, jendela kembali difokus (dibatasi), Push, dan Refresh. Saat itu server
   mengambil kode dari Google dan membandingkannya dengan snapshot terakhir.
6. **Server hanya menyimpan dan mengirim snapshot.** Diff dan blame dihitung di plugin, supaya Worker
   tetap di bawah batas CPU 10 ms per request di plan gratis. Isi file disimpan per hash, sehingga
   file yang tidak berubah tidak disimpan ulang.

## Alasan

- Satu token yang disimpan berarti dampak kebocoran terbatas pada script yang diakses akun utama.
  Token tiap anggota tidak pernah keluar dari laptop mereka.
- Server sebagai satu-satunya pintu adalah satu-satunya cara author Push tercatat dengan pasti;
  Google sendiri hanya melihat akun yang menulis.
- Login yang dibatasi ke Workspace menyaring akses tanpa sistem akun sendiri.
- Tanpa cron dan dengan diff/blame di plugin, semuanya muat di plan gratis.

## Konsekuensi

- Push di app ASPM dan plugin berubah: tidak lagi `clasp push` dengan akun masing-masing, tetapi
  kirim ke server.
- Anggota tim tetap butuh akses edit di Google untuk fitur Run di editor Chrome, jadi edit langsung
  di editor tidak bisa dicegah. Itu ditangani [0002](0002-author-edit-di-editor-google.md).
- Waktu commit dari edit di editor adalah waktu terdeteksi, bukan waktu edit sebenarnya.
- Batas plan gratis yang perlu diwaspadai: membaca balasan Google untuk project yang sangat besar
  bisa mendekati batas CPU 10 ms.

## Alternatif yang ditolak

- **Tanpa server, riwayat dari Apps Script Versions saja.** Tidak ada author, dan edit di editor
  tidak tercatat.
- **Mirror git ke repo GitHub privat lewat ASPM.** Tampilan diff gratis, tetapi author tidak
  pasti, riwayat terputus saat laptop mati, dan izin repo terpisah dari izin Google.
- **Server menyimpan token Google tiap anggota.** Kalau server bocor, semua script semua anggota
  terbuka.
- **Cron di Workers untuk mengecek tiap menit.** Tidak perlu untuk tim kecil, dan memakan kuota plan
  gratis.
