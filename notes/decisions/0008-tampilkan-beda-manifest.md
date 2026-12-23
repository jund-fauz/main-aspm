# 0008: Prompt Push menampilkan beda appsscript.json

- Tanggal: 2026-12-23
- Status: Diterima, dikerjakan di app 2.14.0 dan plugin WebStorm 1.13.0

## Konteks

Kalau `appsscript.json` berubah, clasp bertanya "push and overwrite?" tanpa menyebut apa yang beda.
ASPM meneruskan pertanyaan itu apa adanya, jadi pengguna harus memilih menimpa atau tidak tanpa tahu
isinya. Pengguna meminta konfliknya ditampilkan dan diberi tahu apa yang beda.

## Keputusan

- App membandingkan manifest lokal dengan yang di Google (`sync::manifest_diff`): daftar setelan yang
  beda (library dan advanced service dicocokkan lewat `userSymbol`), siapa yang mengubah sejak sync
  terakhir, dan diff teksnya. Berlaku untuk prompt "Manifest Updated" dan "Remote Has Newer Changes".
- Jawaban ketiga di prompt manifest: **Use Google's & Push** (manifest Google menggantikan yang lokal,
  lalu push).
- Plugin menampilkan diff viewer IDE di dalam dialog. Sisi lokal bisa diedit, jadi kedua sisi bisa
  digabung di situ sebelum push.
- Daftar bedanya juga masuk ke teks `question`, supaya plugin lama dan OpenIDEA ikut menampilkannya.

## Alternatif yang ditolak

- Langsung `--force` kalau hanya format yang beda: tetap ditanyakan, supaya ASPM tidak menimpa tanpa izin.

## Konsekuensi

- Tanpa base (belum pernah Pull/Push), app mengambil kode dari Google sekali lagi sebelum bertanya.
- Protokol: field baru `manifest` dan `projectPath` di `push_prompt` / `sync_prompt`, `choice:
  "use_remote"` di `push_prompt_answer`. Semuanya opsional, jadi kompatibel dengan versi lama.
