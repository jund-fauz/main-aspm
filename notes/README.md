# Catatan ASPM

Keputusan, catatan kerja, dan rancangan untuk semua bagian ASPM: app desktop (repo ini),
plugin WebStorm (`webstorm-plugin-aspm`), ekstensi Chrome (`chrome-extension-module-aspm`), dan
server riwayat yang direncanakan. Formatnya meniru `seamlink/notes/`.

## Struktur

| Folder / file | Isi | Nama file |
| --- | --- | --- |
| `decisions/` | Keputusan desain: konteks, pilihan yang diambil, alasan, dan alternatif yang ditolak. Isinya tidak diedit ulang. Kalau keputusan berubah, buat file baru yang menggantikan yang lama, lalu ubah status yang lama di tabel di bawah. | `NNNN-judul-singkat.md` |
| `journal/` | Catatan kerja per hari: apa yang dikerjakan, masalah yang ditemui, dan langkah berikutnya. | `YYYY-MM-DD.md` |
| `briefs/` | Rancangan kerja yang lebih panjang (alur, API, urutan pengerjaan) untuk fitur yang belum atau sedang dibuat. | `judul-singkat.md` |
| `compatibility.md` | Handshake versi app ↔ plugin ↔ ekstensi, checklist fitur lintas sisi, versi publik vs privat. | – |

Jebakan khusus repo ini dicatat di `AGENTS.md` (bagian Konvensi) atau di sini; jebakan yang berlaku
untuk semua repo di `internal-tools/notes/gotchas.md`.

## Daftar keputusan

| No | Judul | Status |
| --- | --- | --- |
| [0001](decisions/0001-server-riwayat-satu-pintu.md) | Server riwayat dan blame: satu pintu, satu akun Google utama, login tim hanya untuk identitas | Diterima, belum dikerjakan |
| [0002](decisions/0002-author-edit-di-editor-google.md) | Author untuk edit langsung di editor Google dipilih manual, per commit | Diterima, belum dikerjakan |
| [0003](decisions/0003-blame-di-webstorm.md) | Blame hanya di WebStorm, username dari email, ID akun Google sebagai kunci | Diterima, belum dikerjakan |
| [0004](decisions/0004-run-lewat-server-ditunda.md) | Run function lewat server (`scripts.run`) ditunda | Ditunda |
| [0005](decisions/0005-stack-dan-letak-server.md) | Stack server: TypeScript + Hono di Cloudflare Workers; repo ikut seamlink | Diterima, belum dikerjakan |
| [0006](decisions/0006-monorepo-aspm.md) | Menyatukan repo ASPM menjadi satu monorepo seperti seamlink | Diterima, belum dijalankan |
| [0007](decisions/0007-klien-openidea.md) | Plugin OpenIDEA sebagai klien tersendiri | Diterima, dikerjakan di 2.13.0 |
| [0008](decisions/0008-tampilkan-beda-manifest.md) | Prompt Push menampilkan beda `appsscript.json`, bukan hanya timpa atau tidak | Diterima, dikerjakan di 2.14.0 |
| [0009](decisions/0009-hapus-folder-ke-recycle-bin.md) | Hapus project bisa sekaligus menghapus foldernya, lewat Recycle Bin | Diterima, dikerjakan di 2.17.0 |
| [0010](decisions/0010-peringatan-folder-ganda.md) | Folder yang dipakai beberapa entri diperingatkan, tidak dilarang | Diterima, dikerjakan di 2.18.0 |

## Rancangan (briefs)

- [server-riwayat](briefs/server-riwayat.md): server riwayat/blame di Cloudflare Workers, alur Push satu pintu, deteksi edit di editor Google, blame di WebStorm; belum dimulai
