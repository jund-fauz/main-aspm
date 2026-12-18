# Brief: server riwayat dan blame

Status: belum dimulai. Keputusan: [0001](../decisions/0001-server-riwayat-satu-pintu.md),
[0002](../decisions/0002-author-edit-di-editor-google.md), [0003](../decisions/0003-blame-di-webstorm.md),
[0004](../decisions/0004-run-lewat-server-ditunda.md), [0005](../decisions/0005-stack-dan-letak-server.md).

## Tujuan

Riwayat dan blame seperti git/GitHub untuk project Apps Script, dengan author yang jelas, sementara
kode utama tetap di Apps Script.

## Alur

1. **Login.** Plugin WebStorm membuka login Google (scope `openid email profile`). Worker hanya
   menerima domain Workspace. Plugin menyimpan token sesi server.
2. **Cek remote (saat project dibuka, fokus kembali, Refresh).** Plugin meminta riwayat project. Worker
   mengambil kode dari Google dengan akun utama, membandingkan hash file dengan snapshot terakhir; kalau
   beda, membuat commit tanpa author bersumber "editor Google". Worker mengembalikan daftar commit dan
   hash file per commit.
3. **Push.** Plugin/app mengirim file + pesan ke Worker. Worker cek dulu remote: kalau Google berubah
   sejak snapshot yang dikenal client, tolak dengan "remote berubah" (client menawarkan Merge, seperti
   alur Push sekarang). Kalau aman, Worker menulis ke Google, menyimpan snapshot dan commit atas nama user.
4. **Blame.** Plugin mengambil isi file per hash yang belum ada di cache lokal, lalu menghitung blame
   (diff berantai antarcommit) di sisi plugin. Hasil di-cache per (file, commit).
5. **Pilih author.** Di commit tanpa author, plugin menampilkan pilihan anggota; Worker menyimpan
   author dan mencatat siapa yang memilih.

## Data (sketsa)

- `users`: `sub`, email, nama, terakhir login.
- `projects`: script id, nama, snapshot terakhir.
- `commits`: id, project, waktu, author `sub` (boleh kosong), sumber (`push` / `google_editor`),
  pesan, induk.
- `commit_files`: commit, path, hash (kosong = dihapus).
- `blobs`: hash → isi (R2 atau D1).
- `author_audit`: commit, author lama, author baru, oleh siapa, kapan.

## Yang perlu dicek saat mulai

- Status *In production* untuk app OAuth External dengan scope Apps Script: refresh token tidak
  kedaluwarsa, dan layar peringatan cukup sekali.
- Ukuran balasan `projects.getContent` untuk project terbesar vs batas CPU 10 ms.
- Adapter Elysia di Workers kalau stack-nya Elysia ([0005](../decisions/0005-stack-dan-letak-server.md)).
- Handshake versi: fitur baru wajib masuk `compat.rs` / `AspmCompat` (lihat `compatibility.md`).

## Urutan kerja (usulan)

1. Putuskan [0005](../decisions/0005-stack-dan-letak-server.md).
2. Worker: login, cek remote + commit tanpa author, ambil riwayat dan blob. Tes di workerd.
3. Plugin: login, blame gutter + teks ujung baris, pilih author.
4. Push lewat server di plugin, lalu di app ASPM. Matikan `clasp push` langsung.
