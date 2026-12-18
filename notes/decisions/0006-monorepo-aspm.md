# 0006. Menyatukan repo ASPM menjadi satu monorepo

- Tanggal: 2026-12-18
- Status: Diterima (ikut seamlink), belum dijalankan. Dua hal menunggu pengguna: riwayat git lama
  dibawa atau tidak, dan nama repo GitHub baru.

## Konteks

ASPM sekarang tiga repo git terpisah di folder `aspm/`:

| Folder | Repo GitHub | Commit |
| --- | --- | --- |
| `main-aspm/` | `jund-fauz/main-aspm` | 27 |
| `webstorm-plugin-aspm/` | `jund-fauz/webstorm-aspm` | 15 |
| `chrome-extension-module-aspm/` | `jund-fauz/chrome-aspm-module` | 9 |

Root `aspm/` bukan repo. Fitur lintas sisi (handshake versi, Pull/Diff/Merge, nanti server riwayat)
selalu menyentuh dua atau tiga repo sekaligus, dan catatan (`notes/`) terpaksa ditaruh di `main-aspm`.
Server riwayat ([0001](0001-server-riwayat-satu-pintu.md), [0005](0005-stack-dan-letak-server.md))
akan menambah bagian keempat. Seamlink sudah menyelesaikan masalah yang sama dengan monorepo (ADR
seamlink 0003).

## Keputusan

Satu repo di root `aspm/`, mengikuti seamlink:

```
aspm/
├── main-aspm/                    # app desktop (Rust, WinUI 3)
├── webstorm-plugin-aspm/         # plugin WebStorm (Java)
├── chrome-extension-module-aspm/ # ekstensi Chrome
├── aspm-server/                  # nanti: server riwayat (TypeScript, Hono, Cloudflare Workers)
├── notes/                        # dipindah dari main-aspm/notes/
├── .gitattributes                # aturan line ending (LF)
├── .gitignore                    # gabungan
├── AGENTS.md / CLAUDE.md
└── README.md
```

- Nama folder tetap seperti sekarang, supaya path di script build, `AGENTS.md`, dan catatan tidak perlu
  diubah (sama seperti seamlink mempertahankan `seamlink-windows/`).
- `notes/` pindah ke root; `main-aspm/AGENTS.md` dan `compatibility.md` disesuaikan.
- Tetap satu bump versi per bagian (app, plugin, ekstensi, server masing-masing punya versi sendiri).

## Cara menyatukan (saat dijalankan)

1. Pastikan ketiga repo bersih dan sudah di-push; berkoordinasi dengan sesi lain yang sedang aktif.
2. Kalau riwayat dibawa: tiap repo di-`git filter-repo --to-subdirectory-filter <folder>` (atau
   `git subtree add`), lalu digabung dengan `git merge --allow-unrelated-histories`.
   Kalau tidak: `.git` di tiap sub-folder dipindah ke cadangan, lalu `git init` di root dan satu commit awal.
3. Tambahkan `.gitattributes` dan `.gitignore` gabungan, pindahkan `notes/`.
4. Buat repo GitHub baru dan push. Repo lama di-archive dengan README yang menunjuk ke repo baru.
5. Perbarui link yang menyebut repo lama (README, deskripsi plugin, listing Store kalau ada).

## Alasan

- Perubahan lintas sisi jadi satu commit atomik.
- `notes/` dan aturan agent di root ikut ter-versi untuk semua bagian.
- Konsisten dengan seamlink, jadi kebiasaan dan tooling yang sama bisa dipakai.

## Alternatif yang ditolak

- **Tetap tiga repo plus repo server keempat.** Masalah sinkronisasi antar-repo makin besar.
- **Git submodule.** Menambah langkah dan rawan lupa update pointer.
