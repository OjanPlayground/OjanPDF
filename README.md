# OjanPDF

All-in-one PDF editor & converter. Satu monorepo, dua target:

| Target | Jalan lewat | Transport |
|---|---|---|
| macOS desktop (Tauri v2) | `apps/desktop` | Tauri `invoke()` + protocol `pdfpage://` (render langsung dari file lokal) |
| Web self-hosted (VPS) | `apps/server` (Axum) | `fetch` ke `/api/*` |

Logic PDF hanya ada di `crates/core-engine` (PDFium). Frontend (`apps/web`, Vue 3 + Pinia + Tailwind) dipakai dua-duanya; `useBackendTransport()` memilih transport otomatis dari `window.__TAURI_INTERNALS__`.

## Setup sekali

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh   # Rust
./scripts/fetch-pdfium.sh                                        # libpdfium → vendor/pdfium/lib
npm --prefix apps/web install                                    # termasuk Tauri CLI
```

Opsional, untuk konversi di Mac: [LibreOffice](https://www.libreoffice.org) (Office → PDF). OCR desktop memakai Apple Vision bawaan macOS.

## Jalankan

```bash
# Web: build frontend, lalu server di http://localhost:8080
npm --prefix apps/web run build && cargo run -p server

# Desktop macOS (dev)
npm --prefix apps/web run desktop:dev

# Test engine
cargo test -p core-engine
```

Dev frontend dengan hot reload untuk mode web: `cargo run -p server` + `npm --prefix apps/web run dev` (Vite proxy `/api` ke :8080), buka http://localhost:5173.

## Konfigurasi server (env)

| Var | Default | |
|---|---|---|
| `BIND` | `0.0.0.0:8080` | |
| `DATA_DIR` | `$TMPDIR/ojanpdf` | file upload & hasil (hanya file bernama UUID yang dihapus TTL) |
| `FILE_TTL_MINUTES` | `30` | file dihapus permanen setelah ini |
| `MAX_UPLOAD_MB` | `100` | |
| `WEB_DIST` | `apps/web/dist` | |
| `PDFIUM_LIB_DIR` | — | lokasi libpdfium kalau bukan `vendor/pdfium/lib` |
| `WORKERS` | `2` | jumlah konversi yang jalan bersamaan |
| `SOFFICE_PATH` | auto | LibreOffice untuk Office → PDF |
| `OCR_PROVIDER` | `vision` di macOS | `tesseract` untuk memakai Tesseract |
| `TESSERACT_PATH` | `tesseract` | |

API:

| | |
|---|---|
| `GET /health` | |
| `POST /api/docs` | multipart `file` (PDF/PNG/JPEG); PDF terkunci → `{"locked": true}` |
| `POST /api/docs/{id}/unlock` | `{name, password}` → dokumen baru tanpa enkripsi (403 kalau salah) |
| `GET /api/docs/{id}` | info |
| `GET /api/docs/{id}/pages/{index}?width=1200` | PNG |
| `GET /api/docs/{id}/pages/{index}/objects` | teks/gambar yang bisa diedit, field formulir, baris teks (koordinat PDF) |
| `POST /api/docs/{id}/edit` | `{name, ops: [...], compress?: "low"\|"medium"\|"high", protect?: {...}}` → dokumen baru + `size_before`/`size_after` |
| `GET /api/docs/{id}/download?name=x.pdf` | |
| `POST /api/compose`, `POST /api/docs/{id}/split` | gabung / pecah |
| `POST /api/convert/pdf` | multipart `options` lalu `file`… → job |
| `POST /api/docs/{id}/docx` | `{name, options}` → job |
| `GET /api/jobs/events?ids=a,b` | SSE progres job |
| `POST /api/jobs/{id}/cancel` | |

Operasi `edit` (`op`): `markup` (highlight/underline/strikeout/squiggly), `note`, `link`, `ink`, `shape` (rect/ellipse/line/arrow), `text`, `image`, `edit_text`, `move_object`, `delete_object`, `replace_image`, `field`, `redact`, `stamp` (watermark/header/footer/Bates, token `{page}` `{pages}` `{date}` `{bates}`), `flatten`. Lihat `crates/core-engine/src/edit.rs`.

Redaksi benar-benar menghapus isi di bawah kotak (teks per karakter, piksel gambar, anotasi dan nilai formulir), lalu menutupnya hitam. Konten di dalam Form XObject membuat halaman itu dirasterisasi supaya tidak ada yang tersisa.

## Rilis desktop (.dmg)

```bash
npm --prefix apps/web run desktop:build
# → target/release/bundle/dmg/OjanPDF_0.1.0_aarch64.dmg
```

`libpdfium.dylib` ikut masuk ke `OjanPDF.app/Contents/Frameworks`, jadi app jalan offline tanpa setup apa pun. Build ini ditandatangani ad-hoc, belum dinotarisasi Apple: di Mac lain, buka pertama kali lewat klik kanan → **Open** (atau `xattr -dr com.apple.quarantine /Applications/OjanPDF.app`). Untuk distribusi publik isi `bundle.macOS.signingIdentity` dengan sertifikat Developer ID dan jalankan notarisasi.

## Deploy ke VPS (Docker + Caddy)

Butuh VPS Linux (x86_64 atau ARM64) dengan Docker, dan record DNS domain yang mengarah ke VPS itu. Port 80 dan 443 harus terbuka.

```bash
git clone <repo> ojanpdf && cd ojanpdf/deploy
cp .env.example .env        # isi DOMAIN, opsional login (AUTH=on)
docker compose up -d --build
```

- Caddy mengambil sertifikat HTTPS otomatis dan meneruskan ke container `ojanpdf` (tidak dibuka ke luar).
- Image berisi server, frontend, PDFium, LibreOffice, Tesseract (`eng` + `ind`) dan font yang kompatibel dengan Calibri/Cambria/Arial/Times.
- File upload ada di volume `ojanpdf_data` dan dihapus permanen setelah `FILE_TTL_MINUTES`.
- Server tidak punya akun pengguna: kalau domainnya publik, aktifkan `AUTH=on` atau batasi akses di firewall.
- Update: `git pull && docker compose up -d --build`. Log: `docker compose logs -f ojanpdf`.
- Tanpa Caddy (sudah punya reverse proxy sendiri): `docker build -t ojanpdf . && docker run -p 8080:8080 -v ojanpdf:/data ojanpdf`. Matikan buffering untuk `/api/jobs/events` (SSE).
