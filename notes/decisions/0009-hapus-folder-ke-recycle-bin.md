# 0009: Hapus project bisa sekaligus menghapus foldernya, lewat Recycle Bin

- Tanggal: 2026-12-24
- Status: Diterima, dikerjakan di app 2.17.0

## Konteks

Tombol **Del** hanya mengeluarkan project dari daftar. Pengguna meminta opsi "Also delete folder on disk".

## Keputusan

- Dialog Del punya checkbox **Also delete folder on disk**, selalu mulai tidak tercentang. Path lengkapnya
  ditampilkan di dialog.
- Folder dipindah ke **Recycle Bin**. Kalau drive-nya tidak punya Recycle Bin, Windows bertanya dulu.
- Checkbox nonaktif (dengan alasannya) kalau folder tidak ada, berupa link, sebuah drive, sedang di-Pull, atau
  sama dengan/berisi folder project lain, folder project default, atau folder sistem/user.
- Project baru keluar dari daftar setelah foldernya berhasil dipindah. Kalau gagal, project tetap di daftar.

## Alternatif yang ditolak

- Hapus permanen: perubahan yang belum di-push hilang tanpa bisa dikembalikan.
- Mengingat pilihan checkbox terakhir: folder bisa terhapus tanpa disengaja.

## Konsekuensi

- Perintah `delete` dari plugin WebStorm/OpenIDEA tidak berubah: hanya mengeluarkan dari daftar. Protokol tetap.
- Auto-delete arsip juga tetap hanya mengeluarkan dari daftar.
- SemVer: fitur baru, MINOR (private 2.17.0, publik 2.8.0).
