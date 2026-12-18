# 0003. Blame hanya di WebStorm, username dari email

- Tanggal: 2026-12-18
- Status: Diterima, belum dikerjakan.

## Keputusan

1. **Blame hanya ditampilkan di plugin WebStorm**, tidak di app ASPM dan tidak di halaman web.
   - Teks samar di ujung baris aktif, seperti GitLens di VS Code: `jund • 2 hari lalu • pesan`.
   - Kolom blame di gutter untuk semua baris, seperti *Annotate* pada git. IntelliJ menyediakan
     ini tanpa harus memakai git.
   - Baris yang belum di-push tampil sebagai *Belum di-push*.
   - Blame dimuat ulang saat ada snapshot baru, setelah Push, dan saat Refresh.
2. **Username = bagian email sebelum `@`.** Semua anggota ada di satu domain Workspace, jadi itu sudah
   unik.
3. **Saat kursor diarahkan**: nama lengkap, email, waktu persis, dan sumber commit (Push dari
   WebStorm/ASPM, atau edit di editor Google).
4. **Kunci user di server = ID akun Google (`sub`)**, bukan email. Kalau email seseorang diganti admin
   Workspace, riwayatnya tetap nyambung dan tampilan ikut username yang baru.
5. Diff dan blame dihitung di plugin dari snapshot yang dikirim server
   ([0001](0001-server-riwayat-satu-pintu.md)).

## Alasan

- Tim mengedit di WebStorm, jadi blame paling berguna di sana.
- Username pendek muat di teks ujung baris; detail lengkap cukup saat diarahkan.

## Alternatif yang ditolak

- **Nama lengkap di ujung baris.** Terlalu panjang untuk teks inline.
- **Email sebagai kunci.** Riwayat putus kalau email berganti.
