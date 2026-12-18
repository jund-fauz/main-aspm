# 0004. Run function lewat server ditunda

- Tanggal: 2026-12-18
- Status: Ditunda. Run lewat ekstensi Chrome tetap cara satu-satunya.

## Konteks

Server riwayat ([0001](0001-server-riwayat-satu-pintu.md)) bisa memanggil function memakai Apps Script
API `scripts.run` dengan akun utama, sehingga function bisa dijalankan tanpa Chrome dan tercatat siapa
yang menjalankan.

## Yang membuat ditunda

- **Setup per project:** script harus di-deploy sebagai *API Executable*, dan project Google Cloud-nya
  diganti ke project yang sama dengan OAuth client server.
- **Scope token akun utama membesar:** harus mencakup semua scope yang dipakai script (Spreadsheet,
  Drive, dan lain-lain). Kalau token bocor, data akun utama ikut terbuka, bukan hanya kodenya.
- **Log tidak kembali:** `scripts.run` hanya mengembalikan nilai return dan error, bukan output
  `Logger`/`console` seperti Run lewat Chrome sekarang. Batas waktu tetap 6 menit.

## Kalau nanti diambil

Jadikan opsi tambahan khusus function yang memang perlu dijalankan tanpa browser, dan pertimbangkan
akun terpisah dengan scope yang lebih luas daripada akun yang hanya menulis kode.
