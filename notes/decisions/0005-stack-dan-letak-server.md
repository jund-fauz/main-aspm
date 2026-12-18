# 0005. Stack server dan letak repo-nya

- Tanggal: 2026-12-18
- Status: Usulan, menunggu keputusan pengguna.

## Konteks

Server riwayat ([0001](0001-server-riwayat-satu-pintu.md)) berjalan di Cloudflare Workers plan gratis
dengan TypeScript. Pengguna mengusulkan Elysia. Seamlink sudah punya Worker (`seamlink-relay`) yang
memakai Hono (ADR seamlink 0093), padahal ADR seamlink 0003 awalnya menyebut "Bun + Elysia"; alasan
pindahnya tidak tercatat.

## Pilihan stack

**Hono** (usulan):
- Dibuat untuk Workers dan ringan; aman untuk batas CPU 10 ms dan batas ukuran Worker di plan gratis.
- Tooling, cara tes (Vitest di workerd lewat `@cloudflare/vitest-pool-workers`), aturan pin versi,
  dan pengalaman deploy dari `seamlink-relay` bisa dipakai ulang.

**Elysia**:
- Bisa jalan di Workers lewat adapter resmi, tetapi Elysia aslinya untuk Bun; dukungan Workers lebih
  baru dan lebih terbatas (syarat dan fitur yang tidak jalan perlu dicek sebelum dipilih).
- Keunggulan utamanya, tipe server-ke-client lewat Eden, tidak terpakai karena client-nya plugin
  WebStorm (Java) dan app ASPM (Rust), bukan TypeScript.

Data: D1 untuk commit, user, dan audit; R2 (atau D1 untuk file kecil) untuk isi snapshot per hash.

## Letak repo

- **Repo baru** `aspm/aspm-server/`, catatan tetap di `main-aspm/notes/`.
- **Monorepo ASPM** seperti seamlink (app, plugin, ekstensi, server, notes dalam satu repo). Perubahan
  protokol akan menyentuh keempat bagian sekaligus, jadi satu commit atomik lebih mudah. Menyatukan
  repo butuh keputusan sendiri.

## Keputusan

Belum. Ganti status dan isi bagian ini (atau buat keputusan baru) setelah pengguna memilih.
