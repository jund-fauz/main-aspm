# 0010: Folder yang dipakai beberapa entri diperingatkan, tidak dilarang

- Tanggal: 2026-12-24
- Status: Diterima, dikerjakan di app 2.18.0

## Konteks

Daftar project bisa berisi dua entri dengan folder yang sama tapi Script ID berbeda, misalnya entri lama yang
diarsipkan dan entri baru yang aktif. Plugin IDE mencari project berdasarkan folder, jadi yang tampil bisa entri lama.

## Keputusan

- Menambah project, atau mengedit foldernya, ke folder yang sudah dipakai entri lain tetap disimpan, lalu
  muncul peringatan: nama dan Script ID entri lain, aktif atau diarsipkan, dan saran menghapus yang tidak dipakai.
- Peringatan muncul sebagai dialog di app. Untuk perintah dari IDE, dikirim ke IDE itu lewat `notice`;
  jawabannya tetap `ok: true`. Peringatan juga masuk log.
- Edit yang tidak mengubah folder tidak memunculkan peringatan.
- Pencarian project: entri dengan ID dan folder yang tepat dulu, lalu folder saja, lalu ID saja. Di tiap
  langkah, entri aktif didahulukan dari yang diarsipkan.

## Alternatif yang ditolak

- Melarang: satu folder bisa sengaja berpindah ke Script ID lain.
- Menghapus entri lama otomatis: daftar pengguna berubah tanpa diminta.

## Konsekuensi

- Protokol tidak berubah; plugin lama sudah bisa menampilkan `notice`.
- SemVer: perilaku baru yang terlihat, MINOR (private 2.18.0). Versi publik tetap 2.8.0, karena belum dirilis.
