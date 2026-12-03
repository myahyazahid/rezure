# Rezure (Desktop App) — v3.9: MCP Server

Rilis fitur. Rezure bisa dipakai langsung dari AI yang sudah dipakai user (Claude Desktop, Claude
Code, Cursor, VS Code, dan lainnya) lewat **Model Context Protocol (MCP)**. AI bisa membaca
kondisi Rezure (service, project, PHP, database, log), membantu troubleshooting, dan sesuai tingkat
akses yang dipilih user, menjalankan aksi: dari restart service sampai membuat project baru.

**Prasyarat:** v3.8 Fondasi (`docs/v3/rezure-app-v3.8-phases-tasks.md`, TahapFND-01 sampai 16)
sudah dirilis. Semua tool di sini memanggil fungsi aksi di `services/` dengan `Ctx` dan
`Actor::Mcp`, dan memakai fondasi dari v3.8:

| Dari v3.8 | Dipakai di v3.9 untuk |
|---|---|
| Fungsi aksi + `Ctx` (TahapFND-02, 07–11) | Setiap tool memanggil satu fungsi aksi, di thread mana pun |
| `Actor` + aliran aktivitas (TahapFND-03) | Toast, catatan riwayat, field `changes` |
| `ops_lock` per resource (TahapFND-04) | Aksi AI tidak bentrok dengan UI, supervisor, atau AI lain; `ServiceBusy` |
| `Progress` + `CancelToken` (TahapFND-05) | Job, `notifications/progress`, `cancel_job` |
| Resolver (TahapFND-06) | Validasi semua parameter dari AI |
| `settings::update` + `protected_from` (TahapFND-11) | AI tidak bisa mengubah `mcp_access` dan telemetry |
| Buffer log di Rust (TahapFND-12) | `read_log` |
| Sinkron UI dari aktivitas (TahapFND-13) | UI Rezure ikut ter-update saat AI bertindak |

Tidak ada logika aksi yang ditulis ulang di layer MCP.

**Versi:** dinaikkan dari 3.8.x ke **3.9.0** di semua tempat yang menyimpan versi app:
`package.json`, `package-lock.json` (root dan `packages[""]`), `src-tauri/Cargo.toml`,
`src-tauri/Cargo.lock` (entri `rezureapp`), dan `src-tauri/tauri.conf.json`.

Pekerjaan dibagi menjadi 16 tahap dengan kode **TahapMCP-01** sampai **TahapMCP-16**, disusun
menurut urutan ketergantungan. Lihat bagian "Urutan pengerjaan".

---

## Latar belakang

Fitur ini tidak ada di roadmap, dan **ditambahkan atas permintaan maintainer**. Ini kelanjutan
Fase 3.12 (`AGENTS.md`). Di fase itu AI cuma bisa *membaca dokumen* tentang mesin user. Di v3.9,
AI bisa *memanggil tool* untuk melihat kondisi mesin saat itu, dan kalau diizinkan, bertindak.

Alternatif lain sudah ditimbang dan ditolak:

| Opsi | Kenapa tidak dipakai |
|---|---|
| Chat AI di dalam Rezure, dibayar maintainer (proxy) | Biayanya naik terus sesuai jumlah user (perkiraan ±$2.000/bulan untuk 1.000 user aktif di Sonnet), dan rawan disalahgunakan. Tidak cocok untuk proyek komunitas |
| Chat AI di dalam Rezure, user pakai API key sendiri | Masih mungkin nanti. Tool yang dibuat di v3.9 bisa dipakai ulang tanpa ditulis lagi |
| Model lokal (Ollama dkk.) | Butuh RAM/GPU besar, dan model kecil masih lemah kalau harus pakai tools |
| **MCP server** | **Dipilih.** Biaya API untuk maintainer nol, karena user memakai langganan AI miliknya sendiri |

## Keputusan desain

| Topik | Keputusan |
|---|---|
| Sakelar | MCP bisa dinyalakan dan dimatikan, **default mati** |
| Tingkat akses | **Off / Level 1 Read-only / Level 2 Auto (safe) / Level 3 Full access**. Detailnya di bagian "Tingkat akses" |
| Tidak ada tool yang ditutup total | Setiap command bisa diakses di salah satu level. Yang membedakan hanya level minimal, dan apakah perlu persetujuan |
| Konfirmasi aksi biasa | Diserahkan ke aplikasi AI, sama seperti MCP lain. Setiap tool diberi *tool annotations* (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) |
| Aksi destruktif di Level 2 | Bisa dipanggil, tapi **wajib persetujuan user** untuk setiap panggilan (TahapMCP-09) |
| Toast | Rezure menampilkan pemberitahuan setiap kali AI bertindak. Ini bukan konfirmasi |
| Catatan riwayat | Setiap panggilan tool dicatat dan bisa dilihat di Rezure |
| Aksi yang lama | Pola job ditambah notifikasi progres MCP (TahapMCP-06) |
| Aksi user di UI | Diteruskan ke AI, supaya AI tahu apa yang berubah dan tidak bekerja dengan data yang sudah basi (TahapMCP-07) |
| Transport | stdio ke jembatan `rezure-mcp.exe`, lalu named pipe ke Rezure. **Tidak ada port TCP** |
| Lokasi logika | Logika protokol MCP ada di dalam Rezure yang sedang jalan. Logika aksi ada di `services/` (v3.8). Jembatannya hanya meneruskan byte |
| Tool "bisa apa saja" | **Tidak ada.** Tidak ada shell bebas, tidak ada baca/tulis file bebas, dan tidak ada edit config dalam bentuk teks bebas. Pola `use_figma` (Figma) dan `execute_blender_code` (Blender MCP) sengaja tidak ditiru: Rezure menyentuh OS langsung, tanpa sandbox dan tanpa undo |
| Membaca file di luar Rezure | Hanya lewat tool sempit yang tahu apa yang dicari, misalnya `inspect_db_dir` (membaca `my.ini` dan `datadir=` di folder yang disebut user). Bukan tool baca file umum |
| Pendaftaran ke aplikasi AI | Lewat tombol **Copy config** saja. Rezure tidak menulis ke file config aplikasi AI, sama seperti aturan `agent_docs` |
| Logging | Lewat crate `log`, sama seperti seluruh app (bukan `tracing`). Logger hanya terpasang di build debug, jadi **catatan riwayat di SQLite** (TahapMCP-04) adalah satu-satunya rekaman panggilan MCP di build rilis |

### Kenapa stdio + named pipe, bukan server HTTP di localhost

- **Semua aplikasi AI mendukung stdio**, termasuk Claude Desktop. HTTP tidak menambah kompatibilitas.
- Konektor "remote" di Claude Desktop dan claude.ai tersambung dari server Anthropic, jadi tidak
  bisa menjangkau `127.0.0.1`. Untuk Claude Desktop, satu-satunya jalur adalah stdio.
- Port TCP di localhost bisa diakses proses lain, dan juga dari browser lewat DNS rebinding.
  Akibatnya perlu token dan pengecekan `Origin`. Named pipe dibatasi hak akses Windows ke user yang
  sama.
- Kalau suatu saat butuh HTTP, HTTP bisa ditambahkan sebagai jalur masuk kedua ke inti yang sama,
  tanpa menulis ulang apa pun.

## Arsitektur

```
Claude Desktop / Claude Code / Cursor / VS Code
        │ stdio (JSON-RPC MCP)
        ▼
rezure-mcp.exe          ← jembatan console kecil (Tauri sidecar), cuma meneruskan byte
        │ named pipe \\.\pipe\rezure-mcp-<user>  (ACL: hanya user yang sama)
        ▼
Rezure (aplikasi yang sedang jalan)
  ├─ services/<aksi>(ctx, …, Actor::Mcp)   ← fungsi aksi dari v3.8, sama dengan yang dipakai UI
  ├─ services/activity, ops_lock, progress, logs, resolver ← dari v3.8
  └─ services/mcp/
       ├─ server.rs      protokol MCP: initialize, tools, resources, prompts, instructions
       ├─ pipe.rs        listener named pipe, satu sesi per koneksi
       ├─ access.rs      Off / L1 / L2 / L3: menyaring daftar dan menolak saat dipanggil
       ├─ approval.rs    persetujuan untuk aksi destruktif di Level 2
       ├─ jobs.rs        job untuk aksi yang lama, di atas Progress dari v3.8
       ├─ roots.rs       mencocokkan folder workspace di aplikasi AI dengan project Rezure
       ├─ changes.rs     laporan perubahan ke AI dari aliran activity
       ├─ tools/         per level → memanggil fungsi aksi di services/
       ├─ prompts/       alur kerja siap pakai (slash command)
       ├─ redact.rs      sensor password, token, dan isi .env di semua output
       └─ audit.rs       catatan riwayat ke SQLite
```

Setiap tool MCP setipis command: ambil argumen, validasi, panggil satu fungsi aksi, lalu bentuk
hasilnya untuk AI. Aturan target v3.8 berlaku juga untuk `services/mcp/tools/`.

## Tingkat akses

| Level | Nama di UI | Untuk siapa | Isi |
|---|---|---|---|
| — | **Off** (default) | — | Pipe tidak dibuka |
| 1 | **Read-only** | User yang hanya ingin bantuan troubleshooting | Tool baca, resources, dan prompts yang hanya membaca |
| 2 | **Auto (safe)** | Pemakaian sehari-hari | Level 1 + mengelola service, versi, project, dan share. Aksi destruktif bisa dipanggil **dengan persetujuan per panggilan** |
| 3 | **Full access** | User yang percaya penuh pada AI-nya | Semua tool tanpa persetujuan dari Rezure, termasuk aksi destruktif dan tool yang mengeluarkan data |

Nama Level 2 di UI: **"Auto (safe)"** (diputuskan maintainer 2026-12-03, sebelumnya "Manage"):
AI bertindak sendiri, dan hanya yang tidak bisa dibatalkan yang menunggu persetujuan user. Yang
berubah hanya label (`McpAccess::label`). Nilai di config (`manage`), nama variant
(`McpAccess::Manage`), marker prompt (`<!-- if manage -->`), dan id telemetry (`manage`) tetap
sama, jadi tidak ada migrasi. Bagian "Hasil" tahap-tahap sebelumnya masih menyebut "Manage"
sebagai nama level saat itu.

**Aturan per kelompok tool:**

| Kelompok | L1 | L2 | L3 |
|---|---|---|---|
| Baca (TahapMCP-08) | ✓ | ✓ | ✓ |
| Kelola: service, versi, install, project, share, `free_port` terbatas (TahapMCP-10) | — | ✓ | ✓ |
| Destruktif: drop/hapus/remove/recreate (TahapMCP-10) | — | ✓ dengan persetujuan | ✓ |
| Data keluar dan rahasia: export/import, password, kirim tiket (TahapMCP-10) | — | — | ✓ |

Level 1 **tidak** bisa memanggil aksi destruktif, bahkan dengan persetujuan. Kalau bisa, nama
"Read-only" tidak lagi bisa dipercaya.

## Temuan saat menyusun ulang (2026-12-01)

Dokumen ini dicocokkan dengan kode hasil v3.8 sebelum disusun ulang. Yang ditemukan:

### A. Sisa v3.8 yang dibutuhkan tool MCP

Dari `docs/listtaskv3.8.md` bagian C dan catatan TahapFND-05, 14, dan "Ditunda" di dokumen v3.8:

| # | Sisa | Dibutuhkan untuk | Dikerjakan di |
|---|---|---|---|
| 8 | `set_bundled_php_extension` (`php_ext_toggle::set_enabled`) belum menerima `Ctx`/`Actor`, tanpa kunci, tanpa aktivitas | Tool `set_php_extension` | TahapMCP-02 |
| 9 | `install_composer` (`scaffold::install_composer` → `ensure_composer`) tanpa kunci install, tanpa `Progress`, tanpa aktivitas, dan relink-nya (`php_path::refresh_tool_link`) tanpa kunci `php_path`. Jalur yang sama dipanggil dari `projects::create` sambil memegang `project:<nama>` | `install_version` (Composer), `create_project` | TahapMCP-02 |
| 10 | Tombol batal install di UI (backend `CancelToken` sudah siap) | Job yang dibatalkan dari UI harus terlihat sama dengan yang dibatalkan AI | TahapMCP-06 |
| 11 | Event `service://changed` masih dikirim `lifecycle::with_service` sebagai sinyal "being … by …", belum ada pengganti (misalnya `ops://held`) | Teks "sedang di-… oleh Claude Code" di UI, tanpa dua jalur event | TahapMCP-14 |
| 12 | Export PostgreSQL dan SQL Server tidak bisa dibatalkan (`pg_dump`/`BACKUP` satu panggilan blocking) | `cancel_job` untuk `export_database` | TahapMCP-02 |

### B. Fungsi yang dirujuk dokumen lama tapi tidak ada atau berbeda

- **`run_doctor`** merujuk "`services::doctor` — pemeriksaan menyeluruh". Fungsi itu **tidak ada**.
  `services::doctor` hanya punya `check_project`, `diagnose_project`, `check_active_tls`, dan
  helper `.env`. Perlu fungsi baca baru (TahapMCP-02).
- **`diagnose_project`** merujuk `services::php::diagnose_project`. Yang benar
  `services::doctor::check_project(ctx, project)` (yang dipakai command sejak TahapFND-11).
- **`free_port`** di `services::ports::free` mematikan pemegang port **apa pun** yang bisa
  dimatikan (`HolderKind::Rezure`, `Foreign`, dan `Service` lewat UAC), karena itu tombol "take the
  port back" di UI. Untuk MCP butuh varian terbatas (TahapMCP-02). Dokumen lama meminta daftar PID
  dari `ServiceManager`, tapi `ports::holder` sudah membedakan `HolderKind::Rezure` dari **path
  lengkap** exe (binary di folder Rezure), bukan nama exe. Itu sudah menolak `nginx.exe` milik
  Laragon, dan juga menangkap proses yatim dari Rezure yang sebelumnya (yang tidak ada di daftar
  PID `ServiceManager` mana pun). Jadi dasarnya `HolderKind::Rezure`, bukan PID.
- **`remove_version`** disebut "`services::php` dan sejenisnya". Faktanya hanya PHP yang bisa
  dihapus (`installs::remove`, command `remove_php_version`). Node, PostgreSQL, MariaDB, dan
  Composer tidak bisa dihapus, **bahkan dari UI**. Menambahkannya berarti fitur baru di luar MCP,
  jadi di v3.9 `remove_version` hanya untuk PHP (lihat "Ditunda").
- **Nama fungsi aksi** di tabel tool lama masih memakai nama sebelum v3.8 (`services::binaries::install`,
  `services::{php,node,postgres}::switch_active`, `services::scaffold`). Tabel di TahapMCP-08 dan
  10 sudah memakai nama yang sekarang: `installs::run`/`installs::remove`, `runtime::switch_active`,
  `projects::{create, link, unlink, delete, set_php_version, …}` (`services/projects/actions.rs`),
  `dev_servers::{start_server, stop_server, stop_all_servers, install_dependencies}`,
  `database::{create, delete, export, import}`, dan seterusnya.

### C. Prompt yang butuh data yang tidak disediakan tool mana pun

- **`adopt-database`** memanggil `detect_db_profiles`, yang tidak ada di daftar tool. Deteksinya
  sudah termasuk di `list_db_profiles` (`db_profiles::detect`). Tapi `detect` hanya melihat lokasi
  standar Laragon dan XAMPP. Datadir di luar itu (misalnya Laragon di `D:\`) butuh pembacaan
  `my.ini` dan baris `datadir=`. Tanpa tool baca file, ini hanya jalan di aplikasi AI yang punya
  akses filesystem sendiri (Claude Code), dan tidak jalan di Claude Desktop. Solusinya tool sempit
  `inspect_db_dir(path)` (TahapMCP-02 dan 08), memakai parser `datadir=` yang sudah ada di
  `db_profiles`.
- **`match-php-version`** membaca constraint PHP dari `composer.json`. Ini **sudah tersedia** tanpa
  tool baru: `project_stack::annotate` membaca `require.php` di `composer.json`, `composer.lock`,
  dan versi WordPress, lalu hasilnya ikut di `list_projects`. Prompt cukup merujuk ke field itu.
- **`health-check`** menyebut "update yang tersedia". Untuk runtime (PHP, Node, dan sebagainya),
  ini bisa dihitung dari `list_available_versions` dibanding versi ter-install. Update Rezure
  sendiri dicek lewat `tauri-plugin-updater` di frontend, tanpa fungsi di `services/`, jadi
  **tidak** termasuk di prompt ini.

### D. Lain-lain

- Dokumen lama meminta logging lewat `tracing`. Kode memakai crate `log` (lihat
  `docs/listtaskv3.8.md` item 7), dan logger hanya terpasang di build debug. Sudah dibetulkan di
  "Keputusan desain".
- Path dokumen: `docs/architecture.md` tidak ada, yang benar `docs/v1/architecture.md`.
  `docs/telemetry-contract.md` sudah benar.
- Dokumen lama menempatkan `Settings::mcp_access` di fase terakhir (Settings), padahal penyaringan
  akses, pipe, dan semua tool bergantung padanya. Di susunan baru, setting ini dibuat lebih dulu
  (TahapMCP-03).

---

## Aturan target

Aturan target v3.8 (command = pintu, `services/` tidak bergantung pada `commands/`, `Ctx` +
`Actor`, fungsi baca tanpa efek samping, validasi input sendiri, resource bersama di bawah
`ops_lock`, kunci diambil sekali) tetap berlaku. Untuk v3.9 ditambah:

1. **Tool MCP = pintu, bukan otak.** Isi tool di `services/mcp/tools/` cukup: ambil argumen,
   resolver, panggil **satu** fungsi aksi atau fungsi baca, bentuk hasilnya untuk AI. Tool tidak
   mengambil kunci `ops_lock`, tidak mencatat aktivitas, dan tidak menyentuh filesystem atau proses
   sendiri.
2. **Tool baca hanya memanggil fungsi baca.** Contoh: `list_projects` memanggil
   `projects::list`, bukan `refresh_and_list`, supaya AI di Read-only tidak me-reload nginx.
3. **Satu sumber untuk level.** Setiap tool dan prompt punya metadata `min_level` dan
   `needs_approval_below`. Penyaringan `tools/list`/`prompts/list` dan pengecekan saat dipanggil
   membaca metadata yang sama.
4. **Persetujuan tidak pernah datang dari AI.** Tidak ada parameter `confirm`, `force`, atau
   sejenisnya di tool mana pun.
5. **Semua output lewat `redact`.** Termasuk hasil tool, pesan error, isi log, dan argumen yang
   dicatat di riwayat.
6. **Tidak ada input AI yang langsung jadi path, perintah shell, atau isi config.** Semua parameter
   dicocokkan dengan objek yang dikenal Rezure. Pengecualian yang disengaja hanya `import_sql`
   (path file `.sql`) dan `inspect_db_dir` (folder untuk dibaca), dan keduanya dicek ketat.

---

## Urutan pengerjaan

```
MCP-01 Cek library MCP          MCP-02 Aksi yang belum ada (sisa v3.8)
   │                                  │
MCP-03 Setting mcp_access & metadata level
   │
MCP-04 Inti MCP, named pipe, redact, riwayat ──┬── MCP-05 Jembatan rezure-mcp.exe
   │                                           │
   ├── MCP-06 Job & progres                    │
   ├── MCP-07 Laporan perubahan (changes)      │
   └── MCP-09 Persetujuan                      │
   │                                           │
MCP-08 Tool Level 1 (baca)  ◄── 02, 06, 07     │
   │                                           │
MCP-10 Tool Level 2 & 3     ◄── 02, 06, 09     │
   │                                           │
MCP-11 Prompts                                 │
   │                                           │
MCP-12 Panel Settings, toast, Copy config ◄────┘
   │
MCP-13 Skenario tes troubleshooting
   │
MCP-14 Penegakan & pembersihan
   │
MCP-15 Dokumentasi
   │
MCP-16 Regresi & rilis
```

| Kode | Nama | Bergantung pada | Perubahan yang terlihat user |
|---|---|---|---|
| TahapMCP-01 | Cek library MCP | — | Tidak ada |
| TahapMCP-02 | Aksi yang belum ada (sisa v3.8) | — | Export PostgreSQL/SQL Server bisa dibatalkan |
| TahapMCP-03 | Setting `mcp_access` & metadata level | 01 | Pilihan level MCP di Settings (sederhana) |
| TahapMCP-04 | Inti MCP, named pipe, redact, riwayat | 03 | Tidak ada (belum ada tool) |
| TahapMCP-05 | Jembatan `rezure-mcp.exe` | 04 | `rezure-mcp.exe` ter-install di samping `rezure.exe` |
| TahapMCP-06 | Job & progres | 04 | Tombol batal install di UI |
| TahapMCP-07 | Laporan perubahan ke AI | 04 | Tidak ada |
| TahapMCP-08 | Tool Level 1 (baca) | 02, 04, 06, 07 | AI bisa membaca kondisi Rezure |
| TahapMCP-09 | Persetujuan aksi destruktif | 03, 04 | Dialog persetujuan Rezure (cadangan) |
| TahapMCP-10 | Tool Level 2 & 3 | 02, 06, 08, 09 | AI bisa bertindak sesuai level |
| TahapMCP-11 | Prompts (slash command) | 08, 10 | Slash command Rezure di aplikasi AI |
| TahapMCP-12 | Panel Settings → MCP, toast, Copy config | 04, 05, 10 | Panel lengkap, toast, riwayat |
| TahapMCP-13 | Skenario tes troubleshooting | 11, 12 | — |
| TahapMCP-14 | Penegakan & pembersihan | 13 | Tidak ada |
| TahapMCP-15 | Dokumentasi | 14 | Tidak ada |
| TahapMCP-16 | Regresi & rilis | 15 | — |

TahapMCP-01 dan 02 tidak saling bergantung dan bisa dikerjakan bersamaan. TahapMCP-05, 06, 07, dan
09 juga bisa paralel setelah 04.

Setiap tahap dikerjakan sebagai satu PR (TahapMCP-08 dan 10 boleh dipecah per kelompok tool kalau
terlalu besar). Setiap tahap punya test-nya sendiri, dan baru dianggap selesai kalau `cargo test
--lib`, `cargo clippy --all-targets`, dan tes manual singkat di bagian "Selesai bila" lolos.

---

## TahapMCP-01 — Cek library MCP

**Tujuan:** memutuskan library MCP sebelum menulis kode, karena dukungannya menentukan desain
TahapMCP-04 (transport), 06 (progres), 07 (langganan), 09 (elicitation), dan 11 (completion).

- [x] Cek SDK resmi `rmcp` (`modelcontextprotocol/rust-sdk`): versi terbaru, versi spesifikasi MCP
      yang didukung, dan lisensinya. Untuk setiap fitur di bawah, catat: didukung, didukung
      sebagian, atau tidak:
      - transport kustom di atas stream apa pun (`AsyncRead + AsyncWrite`), untuk named pipe;
      - server melayani beberapa sesi sekaligus, masing-masing dengan state sendiri;
      - tool annotations (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`);
      - `notifications/tools/list_changed` dan `prompts/list_changed` dari server;
      - `notifications/progress` dengan `progressToken` dari request;
      - `resources/subscribe` dan `notifications/resources/updated`;
      - elicitation (`elicitation/create`, request dari server ke client) dan cara membaca
        capability client saat `initialize`;
      - roots (`roots/list` dan `notifications/roots/list_changed`);
      - completion (`completion/complete`) untuk argumen prompt;
      - hasil tool dengan `isError: true` dan `structuredContent`.
- [x] Cek dependensinya: runtime `tokio` (Rezure sudah memakainya lewat Tauri), ukuran tambahan di
      binary, dan apakah ada yang bentrok dengan versi crate di `Cargo.lock`.
- [x] Bandingkan dengan menulis JSON-RPC sendiri untuk subset yang dipakai. Perkirakan jumlah baris
      dan apa yang harus diuji sendiri.
- [x] Putuskan, lalu catat alasannya di dokumen ini (di bawah tahap ini) dan nanti di
      `docs/v1/architecture.md` (TahapMCP-15). Kalau memilih `rmcp`, tulis fitur yang tidak
      didukung dan cara menutupnya (misalnya elicitation tidak ada → dialog Rezure selalu dipakai
      untuk persetujuan).

**Selesai bila:** keputusan library dan tabel dukungan fitur tercatat di dokumen ini, dan
`Cargo.toml` belum diubah kecuali untuk spike yang langsung dibuang.

### Hasil TahapMCP-01 (2026-12-01)

**Keputusan: pakai `rmcp` 3.12** (`modelcontextprotocol/rust-sdk`, rilis 2026-11-26, lisensi
Apache-2.0, MSRV Rust 1.88), dengan `default-features = false, features = ["server",
"elicitation"]`. Tanpa `macros`, karena registry tool Rezure dibangun dari metadata `ToolMeta`
(TahapMCP-03), bukan dari atribut `#[tool]`.

**Perubahan spesifikasi sejak dokumen ini ditulis.** Revisi MCP terbaru adalah **2026-07-28**, dan
isinya mengubah beberapa asumsi di tahap-tahap berikutnya:

- Handshake `initialize` dihapus (SEP-2567). Versi protokol, `clientInfo`, dan capability client
  dikirim di `_meta` setiap request, dan ada `server/discover`. Client lama (2024-11-05 sampai
  2025-11-25) masih memakai `initialize`. Server harus melayani **dua-duanya** sekaligus.
- Request dari server ke client (`elicitation/create`, `roots/list`, sampling) **dilarang** di
  2026-07-28. Penggantinya *Multi Round-Trip Request* (SEP-2322): tool mengembalikan
  `InputRequiredResult` berisi request elicitation, lalu client mengulang panggilan dengan
  jawabannya dan `requestState`.
- Roots dan logging ditandai deprecated (SEP-2577).
- `resources/subscribe` dan notifikasi `list_changed` yang dikirim sembarang waktu menjadi jalur
  lama. Di 2026-07-28, client membuka `subscriptions/listen`, dan server mengirim notifikasi lewat
  langganan itu.

Spesifikasi ini tidak diperiksa langsung dari dokumen spesifikasinya. Semua poin di atas dibaca dari
source dan doc comment `rmcp` 3.12.0 (`model.rs`, `model/mrtr.rs`, `handler/server.rs`,
`service/server.rs`), yang merujuk ke nomor SEP-nya.

**Tabel dukungan fitur `rmcp` 3.12.0** (dicek dari source crate, dan sebagian lewat spike):

| Fitur | Dukungan | Catatan |
|---|---|---|
| Transport kustom di atas stream apa pun | ✓ | `IntoTransport` untuk semua `AsyncRead + AsyncWrite` (`transport/async_rw.rs`). **Spike:** `tokio::net::windows::named_pipe::NamedPipeServer` langsung dipakai `serve_server` |
| Beberapa sesi sekaligus, state per sesi | ✓ | Satu `serve_server(handler.clone(), conn)` per koneksi pipe. **Spike:** dua client (`claude-code`, `cursor`) tersambung bersamaan, dan `RequestContext::client_info()` mengembalikan nama masing-masing |
| Tool annotations | ✓ | `ToolAnnotations { read_only_hint, destructive_hint, idempotent_hint, open_world_hint }`. **Spike:** `readOnlyHint` sampai ke client |
| `tools/list_changed`, `prompts/list_changed` | ✓ | Client lama: `Peer::notify_tool_list_changed()`. **Spike:** setelah level dinaikkan, kedua sesi menerima notifikasi dan `tools/list` berikutnya berisi tool baru. Client 2026-07-28: lewat `SubscriptionSink` dari `listen()` |
| `notifications/progress` dengan `progressToken` | ✓ | `Peer::notify_progress(ProgressNotificationParam)`. Token dibaca dari `_meta` request |
| `resources/subscribe` + `resources/updated` | ✓ sebagian | Jalur lama (`subscribe`/`unsubscribe`) ditandai deprecated. Jalur 2026-07-28: `accepted_subscription_filter` + `listen`. Keduanya harus diimplementasi (TahapMCP-07) |
| Elicitation dan capability client | ✓ | Client lama: `Peer::create_elicitation` / `elicit_with_timeout`, dengan capability dari `supported_elicitation_modes()`. Client 2026-07-28: `InputRequiredResult` (MRTR). Request dari server ke client ditolak SDK di 2026-07-28 |
| Roots | ✓ sebagian | `Peer::list_roots` (deprecated, hanya client lama). Di 2026-07-28 hanya lewat MRTR. Diperlakukan sebagai bonus, bukan andalan (TahapMCP-08) |
| Completion (`completion/complete`) | ✓ | `ServerHandler::complete` |
| `isError: true` dan `structuredContent` | ✓ | `CallToolResult::error`, `structured`, `structured_error`. **Spike:** keduanya sampai ke client |
| Versi protokol per request | ✓ | `RequestContext::protocol_version()`, `client_info()`, `client_capabilities()` membaca `_meta` dulu, lalu state handshake lama |
| Tasks (SEP-2663) | ✓ | `CallToolResponse::Task` + `get_task`/`cancel_task`. Bisa jadi jalur kedua untuk job (TahapMCP-06). Job sendiri tetap dipakai, karena tidak semua client mendukung tasks |

**Spike** (di scratchpad, dibuang setelahnya, `Cargo.toml` app tidak diubah):
- `ServerOptions::first_pipe_instance(true)` kedua untuk nama yang sama ditolak. Perlindungan dari
  proses yang mendahului membuat pipe sudah tersedia di tokio.
- Ukuran: binary server `rmcp` saja 3,17 MB, dibanding 0,56 MB untuk baseline tokio + serde_json +
  named pipe. Tambahannya sekitar **2,6 MB**, dan di app kemungkinan lebih kecil karena `url`,
  `idna`, dan `tokio` sudah ada. Sebagai pembanding, `rezureapp.exe` rilis sekarang 24,5 MB.

**Dependensi terhadap `Cargo.lock`:** tidak ada yang bentrok. `tokio` 1, `tokio-util` 0.7,
`serde`, `thiserror` 2, `uuid` 1, `url` 2, `schemars` 1, dan `tracing` 0.1 sudah ada di lock. Yang
baru: `rmcp`, `futures`, `jiff`, `indexmap`, `pastey`, `unicode-*`, dan `sha2` 0.11 (duplikat dengan
0.10 yang sudah ada).

**Yang harus ikut diubah saat `rmcp` ditambahkan (TahapMCP-04):**
- `rust-version` di `src-tauri/Cargo.toml` naik dari `1.77.2` ke `1.88`. Toolchain lokal (1.98) dan CI
  (`dtolnay/rust-toolchain@stable`) sudah di atasnya.
- `rmcp` menulis log lewat `tracing`, sedangkan app memakai `log`. Tambahkan `tracing = { version =
  "0.1", features = ["log"] }`, supaya event `rmcp` diteruskan ke `log` (dan ke `tauri-plugin-log`
  di build debug) tanpa memasang subscriber `tracing`.
- Versi di-pin ke `3.12` (dengan `Cargo.lock`). `rmcp` rilis sangat cepat (3.5 → 3.12 dalam dua
  bulan), jadi naik versi dilakukan sengaja, bukan ikut `cargo update`.

**Dibanding menulis JSON-RPC sendiri.** Subset lama saja (initialize, tools, resources, prompts,
progress, elicitation, list_changed) sekitar 800–1.200 baris ditambah test. Dengan revisi
2026-07-28, server juga harus melayani `_meta` per request, `server/discover`, MRTR,
`subscriptions/listen`, cache hint, dan menghapus field baru untuk client lama, **sambil tetap**
melayani handshake lama. Itu kira-kira 2.000+ baris dan matriks test per versi protokol, yang harus
diikuti setiap kali spesifikasi berubah. `rmcp` sudah mengerjakan semua itu dan diuji terhadap
semua versi yang dikenalnya. Ini alasan utama memilih `rmcp`.

**Dampak ke tahap lain** (berlaku mulai tahap terkait, dicatat di sini supaya tidak terlewat):

| Tahap | Dampak |
|---|---|
| TahapMCP-04 | `clientInfo` dan capability dibaca per request (`RequestContext`), bukan hanya disimpan saat `initialize`. `list_changed` dikirim lewat dua jalur: `Peer` untuk client lama, `SubscriptionSink` untuk client 2026-07-28 |
| TahapMCP-07 | `rezure://status` didukung lewat `resources/subscribe` (lama) dan `subscriptions/listen` (2026-07-28) |
| TahapMCP-08 | Roots hanya bonus. Tanpa roots, parameter `project` wajib, atau tool menjawab dengan daftar pilihan |
| TahapMCP-09 | Urutan persetujuan menjadi tiga jalur: (1) client 2026-07-28 → `InputRequiredResult` berisi elicitation, dengan `requestState` hanya sebagai handle ke persetujuan yang disimpan di Rezure (tidak memuat data yang dipercaya); (2) client lama dengan capability elicitation → `elicit_with_timeout`; (3) lainnya → dialog Rezure |
| TahapMCP-11 | Completion argumen prompt didukung (`ServerHandler::complete`) |

**Fitur yang tidak didukung dan cara menutupnya:** tidak ada. Satu-satunya batasan adalah client
yang tidak mendukung elicitation sama sekali, dan untuk itu dialog Rezure tetap dipakai sesuai
desain TahapMCP-09.

## TahapMCP-02 — Aksi yang belum ada (sisa v3.8)

**Tujuan:** setiap tool di TahapMCP-08 dan 10 punya fungsi aksi atau fungsi baca di `services/`
sebelum tool-nya ditulis. Aturan v3.8 berlaku penuh: `Ctx` + `Actor`, resolver, kunci `ops_lock`
diambil sekali di batas fungsi, dan aktivitas dicatat. Sisa nomor 8, 9, dan 12 dari
`docs/listtaskv3.8.md` ada di sini.

### Kunci resource tambahan

| Kunci | Melindungi |
|---|---|
| `config:php-ext@<versi>` | File override extension bawaan satu versi PHP (`php_ext_toggle`) |
| `install:composer@<versi>` | Install Composer, sama seperti paket lain lewat `installs::run` |

### Tasks
- [x] **(Sisa 8)** `php_ext_toggle::set_enabled(ctx, php_version, id, enabled, actor)`: resolver
      versi PHP (`php::resolve_installed`) dan id extension (`find`, error dengan daftar id yang
      valid), kunci `config:php-ext@<versi>`, aktivitas `Php` `set_extension` dengan detail
      `<id> on/off`. Perilakunya tetap sama: hanya menulis file override, dan perubahan berlaku saat
      PHP start berikutnya. Command `set_bundled_php_extension` menjadi satu panggilan. Hasilnya
      menyebut apakah PHP perlu di-restart, supaya tool MCP bisa menyampaikannya.
- [x] **(Sisa 9)** `install_composer` menjadi aksi:
      - `composer::install` lewat `installs::run` (kunci `install:composer@<versi>`, `Progress`,
        aktivitas `Composer`), lalu `php_path::relink_tool(ctx, Tool::Composer, actor)` setelah
        kunci install dilepas, seperti install Node/Composer versi tertentu di TahapFND-14.
      - Pisahkan "pastikan Composer ada" dari `projects::create`. `ensure_composer` dipanggil
        **sebelum** kunci `project:<nama>` diambil, sehingga `php_path` tidak pernah diambil sambil
        memegang kunci project (aturan target v3.8 nomor 8). Di dalam kunci project, scaffold hanya
        memakai `composer::active_exe()`.
      - Command `install_composer` menjadi satu panggilan.
- [x] **(Sisa 12)** Export PostgreSQL dan SQL Server bisa dibatalkan:
      - PostgreSQL: `pg_dump` dijalankan sebagai proses yang handle-nya disimpan, lalu di-poll dan
        dibunuh saat `CancelToken` dibatalkan, sama seperti dump MySQL/MariaDB di TahapFND-05. File
        dump yang setengah jadi dihapus.
      - SQL Server: `BACKUP DATABASE` dijalankan lewat proses `sqlcmd` yang bisa dibunuh, atau
        query dibatalkan lewat koneksi kedua (`KILL`). Pilih yang paling sederhana, dan catat
        alasannya. Kalau dua-duanya tidak aman, catat dan biarkan tidak bisa dibatalkan.
      - `cancel_export` berfungsi untuk ketiga engine.
- [x] `doctor::machine(ctx) -> MachineReport` (fungsi baca baru, tanpa efek samping) untuk tool
      `run_doctor`: status service, port bawaan beserta pemegangnya (`ports::holder`), TLS PHP aktif
      (`check_active_tls`), kesehatan LocalDB (`localdb_health`), status PATH, dan profil database
      aktif. Setiap bagian yang gagal dibaca menjadi temuan, bukan error untuk seluruh laporan.
- [x] `ports::free_owned(ctx, port, actor)` untuk tool `free_port`: hanya mematikan pemegang dengan
      `HolderKind::Rezure`. Pemegang `Foreign`, `Service`, dan `System` tidak disentuh. Hasilnya
      berupa `PortHolder` beserta penjelasan cara menghentikannya, misalnya "port 80 dipegang IIS
      (`w3svc`), matikan manual". Aktivitas dicatat seperti `ports::free`. `ports::free` (untuk
      UI) tidak berubah.
- [x] `db_profiles::inspect_dir(path) -> DbDirInspection` (fungsi baca baru) untuk tool
      `inspect_db_dir` dan prompt `adopt-database`/`migrate-from-laragon`: diberi folder instalasi
      MySQL/MariaDB (misalnya `D:\laragon\bin\mysql\mysql-8.0.30`), mencari `my.ini`/`my.cnf` di
      folder itu dan di `bin`, membaca `datadir=` dengan parser yang sudah ada, membaca versi
      binary, dan mengecek apakah datadir ada. Tidak menulis apa pun. Path harus folder yang ada.
      File di luar `my.ini`/`my.cnf` tidak dibaca.
- [x] Cek ulang setiap baris di tabel tool TahapMCP-08 dan 10 terhadap kode: fungsi yang dirujuk
      ada, menerima `Ctx` + `Actor` (untuk aksi), dan memakai resolver. Fungsi yang ternyata belum
      ada ditambahkan di tahap ini, dan tabelnya dibetulkan.
- [x] Unit test: toggle extension memegang kunci dan mencatat aktivitas, toggle ke versi yang tidak
      ada ditolak sebelum menulis, `create` project tidak mengambil `php_path` sambil memegang
      kunci project, `free_owned` menolak pemegang `Foreign`, dan `inspect_dir` pada folder contoh
      (dengan `my.ini`, tanpa `my.ini`, dan `datadir` yang tidak ada). Pembatalan export PostgreSQL
      diuji dengan test `#[ignore]` (butuh PostgreSQL sungguhan), sama seperti test PostgreSQL lain.

**Selesai bila:** semua fungsi di atas ada dengan test-nya, `cargo test --lib` lolos (termasuk
`architecture.rs`), dan di app toggle extension, install Composer, buat project Laravel di mesin
tanpa Composer, dan batal export PostgreSQL berjalan seperti biasa.

### Hasil TahapMCP-02 (2026-12-01)

`cargo test --lib`: 860 lolos, 0 gagal (70 `#[ignore]`). `cargo clippy --all-targets` bersih.
**Tes manual di app belum dijalankan** (toggle extension, install Composer, Laravel tanpa
Composer, batal export PostgreSQL/SQL Server). Test `#[ignore]` yang butuh mesin sungguhan juga
belum dijalankan: `postgres_client::tests::a_cancelled_export_leaves_no_file`,
`projects::actions::tests::composer_is_ensured_before_the_project_key`, dan
`doctor::tests::print_machine_report`.

| Sisa / fungsi | Hasil |
|---|---|
| Sisa 8 | `php_ext_toggle::set_enabled(ctx, version, id, enabled, actor) -> ToggleOutcome { version, extensions, restart_needed }`. Id dicek dulu (`php_ext_toggle::resolve`, `AppError::UnknownExtension { id, available }` dengan daftar id), lalu versi (`php::resolve_installed`), lalu kunci `config:php-ext@<versi>` dengan `lifecycle::mode_for`. Aktivitas `Php` `set_extension <versi>`, detail `<id> on/off`. `restart_needed` true kalau service `php` (versi aktif) atau `php-<versi>` (pool) sedang jalan. Command mengembalikan `ToggleOutcome`, dan store `php.ts` membaca `extensions` |
| Sisa 9 | Aksi baru `composer::ensure_installed(ctx, actor)`: tidak melakukan apa pun kalau sudah ada, kalau belum `composer::install_version` versi terbaru di katalog (kunci install, `Progress`, aktivitas, relink di bawah `php_path` setelah kunci install dilepas). `projects::create` memanggil `scaffold::check_new` (nama, template, folder belum ada), lalu `ensure_installed` untuk template ber-tag `composer`, **baru** mengambil `project:<nama>`. `scaffold_laravel` hanya memakai `composer::active_exe()`. `scaffold::install_composer`, `ensure_composer`, dan `composer::install_silent` dihapus. Command `install_composer` jadi satu panggilan |
| Sisa 12 | Registry export di `database` jadi umum: `RunningExport { child: Option<Child>, cancel }`. `database::run_dump` (spawn, daftar, `watch_export`, hapus file kalau batal/gagal) dipakai MySQL dan `pg_dump`. **SQL Server: `KILL` lewat koneksi kedua**, dipilih karena `BACKUP` berjalan di dalam server lewat ODBC dan `sqlcmd` tidak dijamin ter-install. Saat token dibatalkan, thread pemantau mencari request `BACKUP DATABASE` untuk database itu dari sesi `program_name = 'Rezure'` (bukan sesinya sendiri), lalu `KILL`. Export hanya jalan di LocalDB milik Rezure, jadi semua sesinya milik user ini. File `.bak` dihapus dengan beberapa kali coba. `cancel_export` berlaku untuk ketiga engine, dan tombol batal di halaman Databases kini muncul untuk semuanya |
| `doctor::machine(ctx)` | `MachineReport { services (beserta pemegang tiap port), tls, localdb, php_path, db_profile, findings }`. Semua port dicek dengan satu kali `netstat` (`ports::holders`, baru). Aturan temuan ada di fungsi murni `report()` dan dites tanpa mesin |
| `ports::free_owned(ctx, port, actor)` | Hanya mematikan `HolderKind::Rezure`, dan berhenti di pemegang pertama yang bukan Rezure. `FreeOutcome { stopped, holder, message }` beserta saran sesuai jenis pemegang (nama service Windows, IIS/`System`, atau program lain). Tunggu-sampai-lepas dipakai bersama dengan `reclaim` (`wait_released`) |
| `db_profiles::inspect_dir(path)` | Path harus absolut dan folder yang ada (`AppError::NotAFolder`, baru). Hanya membaca `my.ini`/`my.cnf` di folder atau `bin` (`datadir=`, `port=` dari section server). **Versi binary dibaca dari version resource exe (`utils::file_version`, baru), tidak dengan menjalankan `mysqld --version`**, karena folder itu bisa disebut AI, dan menjalankan exe dari path bebas melanggar aturan target nomor 6. Fallback ke nama folder. Peringatan untuk config yang tidak ada, datadir yang tidak ada, dan engine datadir yang beda dengan engine binary. Parser `datadir=` dipakai bersama `detect` (`ini_datadir`) |

**Fungsi yang ternyata belum ada (dari cek ulang tabel TahapMCP-08 dan 10):**
- `support::submit` belum berupa aksi (tanpa `Ctx`/`Actor`, tanpa aktivitas). Sekarang
  `support::submit(ctx, payload, device_id, app_version, actor)` mencatat aktivitas `Support`
  `submit_ticket <kategori>`, tanpa judul, isi, atau lampiran. `Domain::Support` baru (Rust dan
  `types/activity.ts`). Catatan untuk TahapMCP-10: tool `submit_ticket` tidak boleh meneruskan
  `attachment_paths`.
- Status share untuk `get_status`: belum ada fungsi daftar. Ditambah `share::active() ->
  Vec<ActiveShare { project_id, url }>`.
- Fungsi lain di kedua tabel ada dan menerima `Ctx` + `Actor` (untuk aksi). Nama yang dibetulkan di
  tabel: `share::active`, `db_profiles::active`, `postgres_roles::set_role_password`, dan fungsi
  `install_version` per runtime.

Snapshot `commands.txt` diperbarui untuk dua signature yang berubah (`install_composer`,
`set_bundled_php_extension`).

## TahapMCP-03 — Setting `mcp_access` dan metadata level

**Tujuan:** sumber kebenaran untuk level akses, dibuat sebelum ada kode MCP yang membacanya.

- [x] `Settings::mcp_access`: `Off` (default) / `ReadOnly` / `Manage` / `Full`. Disimpan di config
      dan dimuat ke `AppState` seperti setting lain. Upgrade dari 3.8 (field tidak ada) menjadi
      `Off`.
- [x] **AI tidak bisa menaikkan levelnya sendiri.** `mcp_access` ditambahkan ke daftar
      `protected_from` untuk `Actor::Mcp` di `services::settings`, di samping `shareUsageData`.
      Field itu diabaikan dan dilaporkan sebagai ditolak.
- [x] `services::mcp::access`: enum `Level`, metadata `ToolMeta { min_level, needs_approval_below,
      annotations }` dan `PromptMeta { min_level }`, dan fungsi `visible(meta, level)` serta
      `check(meta, level) -> Allow | NeedsApproval | Deny`. Belum ada tool. Yang ada baru tipe dan
      aturannya.
- [x] Aksi `mcp::set_access(ctx, level, actor)`: hanya menerima `Actor::Ui` (selain itu ditolak),
      menyimpan setting, dan mencatat aktivitas `Settings` `mcp_access`. Membuka/menutup pipe dan
      mengirim `list_changed` dipasang di TahapMCP-04.
- [x] `commands/mcp.rs` (tipis): `mcp_status` (untuk sekarang hanya level) dan `set_mcp_access`.
- [x] Pilihan level sederhana di halaman Settings (Off / Read-only / Manage / Full access), supaya
      tahap berikutnya bisa dites manual. Penjelasan per level, status, dan Copy config dilengkapi
      di TahapMCP-12. Store Pinia `mcp`.
- [x] Unit test: default `Off`, upgrade tanpa field, `settings::update` dari `Actor::Mcp` tidak
      bisa mengubah `mcp_access`, `set_access` dari `Actor::Mcp` ditolak, dan tabel
      `check()` untuk keempat level × tiga jenis tool (baca, kelola, destruktif, data keluar).

**Selesai bila:** level bisa diganti dari Settings, tersimpan setelah Rezure dibuka ulang, dan test
`check()` lolos.

### Hasil TahapMCP-03 (2026-12-01)

`cargo test --lib`: 872 lolos (12 test baru), `cargo clippy --all-targets` bersih. Frontend:
`vue-tsc --build`, `npm run lint`, `vite build`, dan `npm run test:unit` lolos. **Tes manual (ganti
level, tutup dan buka ulang Rezure) belum dijalankan.**

- **Satu tipe untuk level.** `config::settings::McpAccess` (`Off`/`ReadOnly`/`Manage`/`Full`,
  terurut, serde `off`/`readOnly`/`manage`/`full`) disimpan sebagai `Settings::mcp_access`, dan
  `services::mcp::access::Level` adalah re-export dari tipe yang sama. `#[serde(default,
  deserialize_with = "lenient")]`: field yang tidak ada (upgrade dari 3.8) dan nilai yang tidak
  dikenal sama-sama terbaca `Off`, jadi tidak pernah jadi akses lebih.
- **`settings::update` tidak pernah mengubah `mcpAccess`.** `SettingsPatch::mcp_access` ada supaya
  patch yang membawanya ditolak dengan jelas, bukan diabaikan diam-diam. Dari `Actor::Mcp`:
  `SettingLocked` (via `protected_from`, di samping `shareUsageData`), dan seluruh patch ditolak.
  Dari aktor lain: `AppError::Settings` yang mengarahkan ke Settings → MCP. Alasannya: level hanya
  boleh berubah lewat `mcp::set_access`, yang di TahapMCP-04 juga membuka/menutup pipe.
- **`services::mcp::access`:** `ToolMeta { min_level, needs_approval_below, annotations }` dengan
  empat konstruktor sesuai kelompok tool (`read`, `manage`, `destructive`, `data_out`) dan penanda
  `idempotent`/`open_world`/`marked_destructive` (untuk `force_stop_service`/`free_port`, yang
  destruktif tapi tetap tool kelola tanpa persetujuan). `PromptMeta { min_level }`. `check() ->
  Allow | NeedsApproval | Deny { needs }`, `visible()`, `prompt_visible()`, dan `denied_message()`
  (menyebut level yang dibutuhkan, atau "MCP is turned off"). `Annotations` milik Rezure sendiri.
  Konversi ke tipe `rmcp` dibuat di TahapMCP-04.
- **`mcp::set_access(ctx, level, actor)`:** selain `Actor::Ui` ditolak dengan `SettingLocked`.
  Disimpan dengan cara yang sama seperti `settings::update` (gagal tulis berarti tidak ada yang
  berubah), lalu dicatat sebagai aktivitas `Settings` `mcp_access` dengan detail nama level.
- **Command** `mcp_status` dan `set_mcp_access` di `commands/mcp.rs`. Snapshot `commands.txt`
  diperbarui (142 → 144).
- **Frontend:** `types/mcp.ts`, store Pinia `mcp`, dan bagian "MCP" di halaman Settings (empat
  pilihan, satu baris penjelasan per level). `useActivity` me-refresh store `mcp` saat ada aktivitas
  `settings`. Penjelasan lengkap, status, dan Copy config tetap di TahapMCP-12.

## TahapMCP-04 — Inti MCP, named pipe, redact, dan riwayat

**Tujuan:** server MCP yang bisa diajak bicara lewat named pipe, belum dengan tool sungguhan.

- [x] `services::mcp::pipe`: listener `\\.\pipe\rezure-mcp-<username>` dengan
      `FILE_FLAG_FIRST_PIPE_INSTANCE` untuk instance pertama, supaya proses lain tidak bisa
      mendahului membuat pipe dengan nama yang sama. Security descriptor hanya mengizinkan SID user
      yang sedang login. Beberapa koneksi sekaligus didukung, satu sesi MCP per koneksi. Feature
      `windows-sys` yang dibutuhkan (`Win32_System_Pipes`, dan lainnya) ditambahkan.
- [x] Pipe hanya dibuka kalau akses ≠ Off. Kalau akses diubah ke Off, semua sesi yang sedang
      jalan ditutup. Saat level berganti antara L1/L2/L3, sesi yang jalan menerima
      `notifications/tools/list_changed` dan `prompts/list_changed`. Dipicu dari
      `mcp::set_access` (TahapMCP-03).
- [x] `services::mcp::server`: `initialize` menyimpan `clientInfo` dan capability client
      (elicitation, roots), lalu mengembalikan `instructions` tingkat server. Isinya pendek:
      Rezure bukan Laragon/XAMPP, panggil `get_status` dulu sebelum troubleshooting, jangan mencari
      di `C:\laragon` atau `C:\xampp`, jangan mematikan proses sendiri tapi gunakan tool Rezure,
      perhatikan field `changes` di setiap hasil tool dan jangan mengulang aksi yang baru dibatalkan
      user tanpa bertanya (TahapMCP-07), dan baca resource panduan untuk detail. Teksnya di file
      Markdown yang di-embed (`src-tauri/agent-docs/mcp-instructions.md`).
- [x] Resources:
      - `rezure://guide`: `how-rezure-works.md` yang sudah ada (embed yang sama dengan
        `agent_docs`, `{{home}}`/`{{version}}` diisi).
      - `rezure://machine`: isi `AGENTS.md` saat itu (render yang sama dengan `agent_docs`).
      - `rezure://status`: didaftarkan di sini, isinya dan langganannya di TahapMCP-07.
- [x] Kerangka tool: registry tool dengan `ToolMeta` (TahapMCP-03). `tools/list` disaring per level,
      dan panggilan di atas level ditolak saat dipanggil dengan pesan yang menyebut level yang
      dibutuhkan. Satu tool contoh (`storage_paths`) untuk test.
- [x] Semua error tool dikembalikan sebagai hasil tool dengan `isError: true` dan pesan dari
      `AppError`, bukan dengan memutus koneksi.
- [x] `services::mcp::redact`: sensor nilai yang mirip password, token, dan connection string.
      Baris `.env` dengan key `*PASSWORD*`, `*SECRET*`, `*KEY*`, dan `*TOKEN*` ditampilkan dengan
      nilai `[redacted]`. DSN (`mysql://user:pass@…`) disensor bagian password-nya. Dipasang di
      satu titik di `server`, sehingga semua hasil tool, pesan error, dan isi resource lewat sini.
- [x] `services::mcp::audit`: catatan riwayat di SQLite lewat migration baru (`rusqlite_migration`,
      `src-tauri/src/db/`). Isinya: waktu, nama client (dari `clientInfo`), id sesi, tool, ringkasan
      argumen yang sudah disensor, persetujuan (tidak perlu / disetujui / ditolak / waktu habis),
      hasil (ok/error dan pesannya), dan durasi. Disimpan maksimal 1.000 baris terakhir. Dicatat di
      satu titik di `server`, jadi tidak ada tool yang lupa.
- [x] Logging lewat crate `log` (sesi dibuka/ditutup, tool dipanggil). Argumen tool tidak di-log
      mentah, harus lewat `redact` dulu. Di build rilis logger tidak terpasang, jadi riwayat SQLite
      yang jadi rekaman.
- [x] Unit test (lewat stream di memori, tanpa pipe sungguhan): handshake `initialize`,
      `tools/list` per tingkat akses, panggilan tool di atas level ditolak, `list_changed` terkirim
      saat akses diganti, sesi ditutup saat Off, error tool menjadi `isError: true`, redaction
      (password di log, `.env`, DSN), dan baris riwayat tercatat dengan argumen tersensor dan
      dipangkas di 1.000.

**Selesai bila:** test di atas lolos, dan di app pipe muncul saat level ≠ Off dan hilang saat Off
(cek dengan `[System.IO.Directory]::GetFiles("\\.\pipe\")`).

### Hasil TahapMCP-04 (2026-12-01)

`cargo test --lib`: 902 lolos (31 test baru untuk MCP), `cargo clippy --all-targets` bersih,
`cargo fmt --check` bersih. **Tes manual di app (pipe muncul/hilang saat level diganti) belum
dijalankan.** Perilaku yang sama sudah diuji otomatis dengan pipe sungguhan
(`pipe::tests::the_pipe_opens_and_closes_with_the_level`), dan ada satu test end-to-end: client MCP
lewat named pipe sampai `tools/list` (`an_mcp_client_over_the_pipe_lists_the_tools`).

**Dependensi:** `rmcp = "3.12"` (`server`, `elicitation`), `tokio-util = "0.7"`, dan `tracing`
dengan feature `log`. `rmcp` dengan feature `client` hanya di `[dev-dependencies]`, untuk test.
`rust-version` naik ke `1.88`. Akibatnya:
- `Cargo.lock` pindah ke format v4. Tidak ada versi crate lama yang berubah, hanya crate baru yang
  ditambahkan.
- Clippy mulai memberi saran yang hanya aktif kalau MSRV ≥ 1.82/1.88 (`is_none_or`, `as_chunks`)
  di lima file lama (`localdb_health`, `logs`, `mssql`, `upgrade_notice`, `utils::exe_icon`).
  Semuanya sudah dibetulkan, tanpa mengubah perilaku.

**Yang dibuat:**

| Bagian | Isi |
|---|---|
| `services::mcp::Signal` | `watch` channel untuk level, dibawa `Ctx` (`ctx.mcp`) dan dikelola Tauri, dibuat dari setting saat startup. `mcp::set_access` mengubahnya di bawah lock settings. Pipe dan setiap sesi mengikuti sinyal ini |
| `pipe.rs` | `\\.\pipe\rezure-mcp-<user>`. Nama user disaring ke `[A-Za-z0-9._-]` (user seperti `- LENOVO -` punya spasi), dan jembatan di TahapMCP-05 harus memakai aturan yang sama (`pipe_name_for`). Memakai named pipe dari tokio, jadi tidak perlu feature `windows-sys` baru. DACL `D:P(A;;GA;;;<SID user>)` (SID lewat `utils::private_file::current_user_sid`, yang dijadikan `pub(crate)`), `reject_remote_clients`, dan `first_pipe_instance` untuk instance pertama. Kalau nama sudah diambil proses lain, Rezure menolak melayani. Instance berikutnya dibuat **sebelum** koneksi diserahkan ke sesi. `run(ctx)` membuka pipe saat level ≠ Off dan menutupnya saat Off |
| `server.rs` | `RezureServer` (`rmcp::ServerHandler`), satu per koneksi. `initialize` menyimpan nama client. Untuk client 2026-07-28, nama dibaca dari `_meta` setiap request (`RequestContext::client_info`). `instructions` dari `agent-docs/mcp-instructions.md` (embed). `tools/list` dan pengecekan saat dipanggil sama-sama memakai `access::check`, dengan level dibaca **setiap request** dari sinyal. Tool dijalankan lewat `spawn_blocking` sebagai `Actor::Mcp { client }`. Semua hasil, error, dan isi resource lewat `redact`. Setiap panggilan dicatat ke riwayat. Error tool selalu `isError: true`, dan koneksi tidak diputus. Tool yang tidak ada dijawab dengan daftar tool yang tersedia di level itu |
| Perubahan level | Per sesi, `follow_level`: menutup sesi saat Off, dan mengirim `tools/list_changed` + `prompts/list_changed` lewat `Peer` untuk client yang memakai `initialize`. Client 2026-07-28 menerimanya lewat `subscriptions/listen` (`accepted_subscription_filter` + `listen`) |
| Persetujuan | Belum ada (TahapMCP-09). Sampai saat itu, tool yang butuh persetujuan **ditolak**, tidak pernah diloloskan, dan dicatat sebagai `denied` |
| Resources | `rezure://guide` (`agent_docs::guide`, baru), `rezure://machine` (`agent_docs::agents_md`, baru, render yang sama dengan `AGENTS.md`), dan `rezure://status`. Isi status untuk sekarang: level dan service yang ter-install beserta statusnya. Ringkasan lengkap dan langganannya di TahapMCP-07 |
| `tools.rs` | `ToolDef { name, title, description, meta, input_schema, run }` dan `REGISTRY`. Isinya baru satu tool contoh, `storage_paths`. Server bisa diberi registry lain untuk test |
| `redact.rs` | `text()` dan `value()`: baris `KEY=value`/`KEY: value` dengan key rahasia (`password`, `secret`, `token`, `*key`, `pwd`, `auth`, `credential`, `private`). Semua pemisah dicek, bukan hanya yang pertama, jadi `10:00:00 … password: x` juga kena. Pasangan connection string (`Password=…;`) disensor per pasangan. Password di URL/DSN. Field JSON bernama rahasia (nilai boolean/null dibiarkan, misalnya `hasPassword`) |
| `audit.rs` + `db::mcp_calls` | Migration `mcp_calls` (waktu, client, sesi, tool, argumen tersensor dengan batas 2.000 karakter, persetujuan, hasil, pesan tersensor, durasi). Dipangkas ke 1.000 baris terakhir setiap kali insert. `audit::history`/`clear` untuk panel di TahapMCP-12 |
| Logging | Lewat `log`: sesi dibuka/ditutup, tool dipanggil (hanya nama dan ok/error, tanpa argumen), pipe dibuka/ditutup. Event `rmcp` diteruskan dari `tracing` ke `log` |
| `lib.rs` | `Signal` dikelola bersama `SettingsState`. `pipe::run` dijalankan setelah database dibuka, jadi panggilan sudah tercatat sejak yang pertama. Tanpa database, MCP tetap jalan tanpa riwayat |

**Test** (semua lewat stream di memori dengan client `rmcp` sungguhan, kecuali test pipe):
handshake dan `instructions`, `tools/list` per level, panggilan di atas level ditolak, tool
destruktif di Manage ditolak tanpa persetujuan, aktor dan riwayat sebuah panggilan, error menjadi
`isError` dengan pesan tersensor, rahasia di hasil tersensor, tool tidak dikenal, `list_changed`
saat level diganti, sesi ditutup saat Off, resources, client 2026-07-28 tanpa `initialize`, nama
client, redaksi (`.env`, DSN, connection string, log, JSON), riwayat tersensor dan dipangkas di
1.000, nama pipe, ACL dan pemilik pipe, penolakan pipe yang sudah diambil proses lain, pipe
buka/tutup mengikuti level, dan end-to-end lewat pipe.

## TahapMCP-05 — Jembatan `rezure-mcp.exe`

- [x] Crate kecil terpisah, misalnya `src-tauri/mcp-bridge/`, sebagai anggota workspace atau crate
      sendiri. Crate ini **tidak** bergantung pada `rezureapp_lib`, supaya tidak ikut membawa Tauri.
      Dependensinya cukup std dan API named pipe Windows. Subsystem console.
- [x] Didaftarkan sebagai Tauri sidecar (`bundle.externalBin`), sehingga ter-install di samping
      `rezure.exe`. Ini binary buatan sendiri berukuran ratusan KB, bukan binary pihak ketiga, jadi
      tidak melanggar aturan "jangan bundle binary besar". Build crate jembatan dijalankan sebelum
      `tauri build` (dan di CI).
- [x] Perilakunya **hanya meneruskan byte**: stdin ke pipe, dan pipe ke stdout. Tidak mem-parse
      MCP, sehingga jembatan tidak perlu di-update saat tool berubah.
- [x] Sebelum meneruskan, cek bahwa proses pemilik pipe memang Rezure: ambil PID-nya lewat
      `GetNamedPipeServerProcessId`, lalu bandingkan path exe-nya dengan `rezure.exe` di folder
      yang sama dengan jembatan. Kalau tidak cocok, tolak. Di `npm run tauri dev`, exe-nya ada di
      `target/debug/`. Tentukan cara jembatan dev menemukannya (misalnya variabel lingkungan yang
      hanya berlaku di build debug jembatan).
- [x] Kalau pipe tidak ada, jembatan tetap menjawab `initialize` dengan server minimal yang
      mengembalikan error jelas di setiap panggilan. Pesannya dibedakan:
      - Rezure tidak jalan: "Rezure is not running. Open Rezure and try again."
      - MCP mati: "MCP is turned off in Rezure (Settings → MCP)."
      Cara membedakannya ditentukan di tahap ini (misalnya Rezure menulis penanda kecil di
      `%LOCALAPPDATA%` saat jalan, atau jembatan mencari proses `rezure.exe` milik user yang sama).
      Pengecualian ini satu-satunya bagian jembatan yang mengerti MCP, dan sengaja dibuat sekecil
      mungkin.
- [x] Tidak ada jendela console yang muncul saat dijalankan oleh aplikasi AI. Cek di Claude
      Desktop dan Cursor.
- [x] Test: penerusan byte dua arah lewat pipe palsu, pesan "not running" dan "turned off", dan
      penolakan saat pemilik pipe bukan Rezure.

**Selesai bila:** `rezure-mcp.exe` yang dijalankan manual dari terminal bisa melakukan handshake
dengan Rezure yang level-nya ≠ Off, dan membalas dua pesan error di dua kondisi lainnya.

### Hasil TahapMCP-05 (2026-12-01)

`cargo test -p rezure-mcp`: 10 lolos. `cargo clippy -p rezure-mcp --all-targets -D warnings` dan
`cargo fmt --all --check` bersih. Hasil build rilis: **303 KB**.

**Dijalankan manual dari terminal:**
- Mode fallback: dengan build dev Rezure lama (tanpa MCP) sedang jalan di mesin ini,
  `initialize` + `tools/call` dijawab "MCP is turned off in Rezure (Settings → MCP)."
- Jalur sukses: test `services::mcp::pipe::tests::the_bridge_reaches_the_server` (`#[ignore]`,
  dijalankan di CI setelah `cargo build -p rezure-mcp`) menjalankan binary jembatan sungguhan
  sebagai child process. `initialize` lewat stdin sampai ke server MCP Rezure lewat pipe, dan
  jawabannya (dengan `instructions` milik Rezure) kembali lewat stdout. Lolos.

**Belum dicek:** apakah jendela console muncul saat jembatan dijalankan Claude Desktop atau Cursor
(butuh aplikasi AI sungguhan, TahapMCP-12/13). Sudah ada mitigasinya, lihat di bawah.

**Keputusan dan perbedaan dari rencana:**
- **Nama exe app `rezureapp.exe`, bukan `rezure.exe`.** Nama itu mengikuti `productName` di
  `tauri.conf.json`, baik di installer maupun di `target/<profile>/`. Konstanta `APP_EXE` di
  jembatan harus diubah bersama kalau `productName` diganti.
- **Crate `src-tauri/mcp-bridge/` (paket `rezure-mcp`) jadi anggota workspace Cargo** dengan
  `src-tauri` sebagai root. `cargo build` di `src-tauri` tetap hanya membangun app. Karena target
  folder-nya sama, `cargo build -p rezure-mcp` menaruh jembatan di samping `rezureapp.exe`, jadi
  mode dev langsung jalan. Variabel `REZURE_MCP_APP_EXE` hanya dibaca build debug jembatan (untuk
  test). Build rilis tidak membacanya, jadi isi environment tidak bisa membuat jembatan
  mempercayai program lain.
- **Dependensi:** `windows-sys` dan `serde_json`. `serde_json` hanya untuk server fallback (parsing
  JSON-RPC). Ini sedikit di luar "cukup std", tapi lebih aman daripada parser JSON buatan sendiri.
- **Pipe dibuka dengan overlapped I/O.** Di handle sinkron, Windows menjalankan read dan write satu
  per satu, jadi read yang menunggu akan menahan semua write. Setiap arah punya `OVERLAPPED` dan
  event sendiri. Pipe juga dibuka dengan `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, supaya
  server pipe tidak pernah bisa bertindak atas nama user, hanya mengenalinya.
- **Cek pemilik pipe:** `GetNamedPipeServerProcessId`, lalu path exe-nya dibandingkan dengan
  `rezureapp.exe` di folder jembatan (setelah `canonicalize`, tanpa beda huruf besar/kecil). Pemilik
  yang tidak cocok, atau yang tidak bisa diidentifikasi (proses user lain), ditolak dengan pesan
  yang menyebut siapa pemegangnya.
- **"Not running" vs "turned off":** kalau pipe tidak ada, jembatan mencari proses yang menjalankan
  `rezureapp.exe` yang diharapkan (Toolhelp snapshot, lalu path setiap proses yang bisa dibuka,
  sehingga otomatis hanya proses milik user yang sama). Tidak memakai file penanda, karena penanda
  bisa tertinggal kalau Rezure crash.
- **Server fallback:** menjawab `initialize` (versi protokol yang diminta kalau dikenal), `ping`, dan
  method list. Ada satu tool `rezure_unavailable` yang deskripsinya berisi alasan, dan semua
  `tools/call` dijawab `isError` dengan alasan itu. `server/discover` (client 2026-07-28) dijawab
  "method not found", supaya client kembali ke `initialize`. Method lain dijawab error berisi
  alasan.
- **Jendela console:** subsystem tetap console. Kalau ternyata console itu dibuat khusus untuk
  jembatan (hanya satu proses yang terpasang), jembatan melepasnya (`FreeConsole`). Akibatnya
  jendela tidak bertahan walaupun aplikasi AI tidak memakai `CREATE_NO_WINDOW`, sedangkan terminal
  yang menjalankannya manual tidak terpengaruh.
- **Sidecar tidak dideklarasikan di `tauri.conf.json`.** `tauri-build` memeriksa setiap
  `externalBin` di **setiap** `cargo build`, jadi `cargo check`/`cargo test` akan gagal di mesin
  yang belum membangun jembatan, termasuk CI. Deklarasinya ada di
  `src-tauri/tauri.bundle.conf.json` dan hanya digabung saat build rilis: `npm run tauri:release`
  = `npm run build:bridge` (`scripts/build-mcp-bridge.ps1`: build rilis, lalu salin ke
  `src-tauri/binaries/rezure-mcp-<triple>.exe`, yang di-ignore Git) + `tauri build --config
  src-tauri/tauri.bundle.conf.json`. Sudah dicek dengan `TAURI_CONFIG` di target folder terpisah:
  `tauri-build` menyalin `rezure-mcp.exe` ke samping app. Installer NSIS sungguhan belum dibangun
  (TahapMCP-16).
- **CI:** `cargo fmt --all --check`, clippy dan test untuk `-p rezure-mcp`, dan langkah end-to-end
  jembatan ↔ server.

## TahapMCP-06 — Job dan progres untuk aksi yang lama

**Tujuan:** aksi yang lebih lama dari batas waktu panggilan tool di aplikasi AI (install versi,
`create_project`, export/import, start database) tetap bisa dipakai dan diikuti. Sisa nomor 10 dari
`docs/listtaskv3.8.md` ada di sini.

- [x] `services::mcp::jobs` di atas `Progress` dan `CancelToken` dari v3.8 (TahapFND-05). Id job
      sama dengan `operation_id` milik `Progress`, sehingga UI dan AI melihat operasi yang sama.
      Tool yang bisa lama menunggu sampai ±5 detik. Kalau sudah selesai, hasilnya langsung
      dikembalikan. Kalau belum, tool mengembalikan `{ "job_id": …, "status": "running" }`.
- [x] Kalau aplikasi AI mengirim `progressToken`, Rezure mengirim `notifications/progress`
      (persentase download, langkah `composer create-project`, dan sebagainya) dari
      `Progress::step` selama job berjalan. Kedua mekanisme dipakai bersamaan, karena tidak semua
      aplikasi AI memakai progres untuk memperpanjang batas waktu.
- [x] `get_job(job_id)`: status (`running` / `succeeded` / `failed` / `cancelled` /
      `interrupted_by_user`), progres, hasil akhir atau error. `list_jobs`: job milik sesi ini.
      `cancel_job(job_id)`: hanya untuk job yang bisa dibatalkan (download, export).
- [x] Job disimpan di memori saja. Hasil job yang sudah selesai disimpan 30 menit, lalu dibuang.
- [x] Job tampil di UI Rezure sama seperti progres install yang sudah ada, dengan label "oleh <nama
      client>" (dari `actor` di payload progres, yang sudah ada sejak TahapFND-05).
- [x] **(Sisa 10)** Tombol batal install di UI, memanggil `CancelToken` yang sama. Job yang
      dibatalkan dari UI terlihat di `get_job` sebagai `interrupted_by_user` (TahapMCP-07).
- [x] Unit test: job selesai cepat (tanpa `job_id`), job lama, progres terkirim, job dibatalkan
      lewat `cancel_job`, job dibatalkan dari UI, dan hasil dibuang setelah 30 menit (jam palsu).

**Selesai bila:** test lolos, dan di app tombol batal install PHP/MariaDB menghentikan download
tanpa sisa file.

### Hasil TahapMCP-06 (2026-12-01)

`cargo test --lib`: 919 lolos (17 test baru). `cargo clippy --all-targets -D warnings` (app dan
jembatan) dan `cargo fmt --all --check` bersih. Frontend: `vue-tsc`, `npm run lint`, `vite build`,
dan `npm run test:unit` lolos. **Tes manual di app (tombol batal install PHP/MariaDB, progres
install yang dimulai AI tampil di UI) belum dijalankan.**

Sekali, saat mesin sedang berat tepat setelah kompilasi, dua test lama `services::lifecycle`
(`a_stop_during_a_start_waits_for_it_then_stops`,
`a_restart_holds_the_service_from_its_stop_to_its_start`) gagal. Setelah itu suite penuh lolos tiga
kali berturut-turut, dan modul `lifecycle` sendiri juga lolos tiga kali. Kedua test itu bergantung
pada jeda (`let_it_begin`) supaya thread pertama sempat mengambil kunci. Ini flaky yang sudah ada
dari v3.8 dan tidak terkait tahap ini, tapi perlu dibetulkan (misalnya dengan barrier, bukan
jeda).

**Rancangan:**

| Bagian | Isi |
|---|---|
| `progress::Claim` | Id dan `CancelToken` yang dipesan job **sebelum** aksinya membuat `Progress`. `Ctx::claiming(claim)` memberi job clone `Ctx`-nya sendiri, dan `Progress` pertama yang dibuat lewat `ctx.progress()` di clone itu memakai id dan token tersebut (hanya sekali, jadi aksi yang membuat dua operasi memberikannya ke operasi pertama). Akibatnya **id job = `operation_id`** di event progres yang dibaca UI, dan `cancel_job` tetap berfungsi bahkan sebelum operasinya dimulai |
| `CancelToken` | Sekarang juga menyimpan siapa yang membatalkan (`cancel_by(actor)`, `cancelled_by()`). `cancel()` lama tetap ada. `database::cancel_export` (yang hanya dipanggil UI) sekarang mencatat `Actor::Ui` |
| `progress::Operations` | Registry operasi yang sedang jalan, dikelola Tauri dan dibawa `Ctx` (`ctx.operations`). Referensinya lemah, jadi operasi otomatis hilang dari daftar begitu `Progress`-nya selesai. Setiap `ctx.progress()` terdaftar. `cancel(id, actor)` dipakai tombol batal di UI. Job membaca progresnya dari sini |
| `Progress::finish(ok)` | Event baru `operation://finished` (`operationId`, `actor`, `ok`). Dipanggil `installs::run` di akhir setiap install, supaya progress bar install yang dimulai AI tertutup di UI |
| `services::mcp::jobs` | `JobKind` per tool (`Quick`/`Long`/`Cancellable`, field baru `ToolDef::job`). `Jobs::start` menjalankan tool lewat `spawn_blocking` dengan `Ctx` yang membawa `Claim`. Status: `running`/`succeeded`/`failed`/`cancelled`/`interrupted_by_user`. Status *interrupted* ditentukan dari token: dibatalkan lalu gagal, dan yang membatalkan `Actor::Ui`. Job yang selesai disimpan 30 menit (`KEPT_FOR`), lalu dibuang saat registry diakses. Job yang masih jalan tidak pernah dibuang. Satu `Jobs` per app (dibuat di `pipe::run`), dipakai bersama semua sesi, jadi job tetap ada walaupun sesi yang memulainya putus. `list_jobs` hanya menampilkan job sesi itu |
| Server | Tool non-`Quick` dijalankan sebagai job. Panggilan menunggu sampai job selesai atau masa tunggu habis. Kalau selesai, jawabannya seperti tool biasa. Kalau belum, jawabannya `{ jobId, status: "running", progress, cancellable, note }`. **Masa tunggu 5 detik tanpa `progressToken`, dan 25 detik dengan `progressToken`** sambil mengirim `notifications/progress` (dicek setiap 250 ms, hanya kalau berubah, nilainya tidak pernah turun, pesannya lewat `redact`). 25 detik dipilih supaya tetap di bawah batas 60 detik yang umum dipakai client, karena tidak semua client memperpanjang batas waktu saat menerima progres |
| Tool | `get_job` dan `list_jobs` (L1, baca), `cancel_job` (L2). Ketiganya dari tabel TahapMCP-08/10, tapi dibuat sekarang karena semuanya tentang job. `tools::Call` kini membawa `session` dan `jobs`. Argumen wajib divalidasi (`AppError::InvalidArgument`, baru). Id job yang tidak dikenal dijawab dengan daftar job sesi itu |
| UI (sisa 10) | Command baru `cancel_operation(operation_id)` di `commands/operations.rs`. Di `CatalogVersionList` (install PHP, MariaDB, PostgreSQL, Composer, Node) ada tombol **Cancel** selama install berjalan. Progres install yang dimulai pihak lain (AI lewat MCP) juga tampil, dengan label "by <nama client>". Composable baru `installProgress.ts` (`trackInstallProgress`, `cancelOperation`, `startedBy`) menggantikan listener yang sama persis di lima store, dan membuang entri progres saat `operation://finished` |

**Temuan:** client `rmcp` mengirim `progressToken` di setiap `tools/call` tanpa diminta. Client
lain kemungkinan juga, jadi masa tunggu 25 detik yang akan lebih sering berlaku.

**Belum dipakai oleh tool sungguhan:** tool install, `create_project`, dan export (yang akan
memakai `JobKind`) baru dibuat di TahapMCP-10. Jalurnya sudah diuji dengan tool test yang memakai
`ctx.progress()` dan `check_cancelled` seperti install sungguhan.

**Test:** job yang selesai cepat (tanpa `jobId`), job yang lebih lama dari masa tunggu (dengan
`jobId`, lalu `get_job` sampai `succeeded`, dan `list_jobs`), progres terkirim dengan
`progressToken`, `cancel_job` menjadi `cancelled` dengan `stoppedBy`, batal dari UI menjadi
`interrupted_by_user`, job yang tidak bisa dibatalkan, job hanya terlihat di sesinya sendiri, id
tidak dikenal, dibuang setelah 30 menit (jam dimajukan lewat `prune_at`), job yang masih jalan tidak
dibuang, `CancelToken` mencatat pembatal pertama, `Claim` hanya diambil sekali, dan `Operations`
menemukan lalu menghentikan operasi berdasarkan id sampai operasinya selesai.

## TahapMCP-07 — Laporan perubahan ke AI

**Tujuan:** AI tahu apa yang diubah pihak lain sejak terakhir ia melihat, supaya tidak bertindak
dengan data basi. Antrean operasi, `Actor`, dan aliran aktivitas sudah tersedia dari v3.8. Tahap ini
meneruskannya ke AI.

- [x] **Field `changes` di setiap hasil tool** (`services::mcp::changes`). Isinya aktivitas oleh
      pelaku *lain* (user, supervisor, atau aplikasi AI lain) sejak panggilan terakhir sesi ini,
      diambil dengan `activity.after(seq)` (setiap sesi menyimpan `seq` terakhir, bukan waktu, lihat
      TahapFND-03). Contoh: "user menghentikan MySQL dari Rezure 12 detik lalu" atau "supervisor
      me-restart php-cgi setelah crash". Ini yang paling bisa diandalkan, karena langsung masuk ke
      konteks model. Maksimal 20 entri, sisanya diringkas. Ditambahkan di satu titik di `server`,
      jadi berlaku untuk semua tool.
- [x] **Resource `rezure://status`** (ringkasan yang sama dengan `get_status`) dan langganannya.
      Rezure mengirim `notifications/resources/updated` saat aliran aktivitas mencatat perubahan
      status, untuk aplikasi AI yang mendukungnya. Digabung per jendela pendek supaya tidak
      membanjiri client.
- [x] **Job yang dihentikan user** (misalnya user menekan Stop saat AI sedang start, atau batal
      install di UI) berstatus `interrupted_by_user`, lengkap dengan aksi user-nya.
- [x] `AppError::ServiceBusy` dari v3.8 diterjemahkan menjadi pesan yang jelas untuk AI, memakai
      `by` dan `since`, misalnya "MySQL sedang di-stop oleh user dari Rezure (3 detik lalu). Tunggu,
      atau tanyakan ke user."
- [x] Unit test: `changes` hanya berisi pelaku lain, tidak dobel di dua panggilan berturut-turut,
      dipangkas di 20, aksi client A muncul di `changes` client B, dan `ServiceBusy` → pesan AI.

**Selesai bila:** test lolos.

### Hasil TahapMCP-07 (2026-12-01)

`cargo test --lib`: 945 lolos (26 test baru). `cargo clippy --all-targets -D warnings` dan
`cargo fmt` bersih. Tidak ada perubahan frontend dan tidak ada tes manual yang dibutuhkan tahap ini.

| Bagian | Isi |
|---|---|
| `Activity` | `last_seq()` (kursor "mulai dari sekarang") dan `subscribe()` (`watch` berisi `seq` terbaru, dikirim di bawah lock stream sehingga tidak pernah mundur). Payload `activity://new` tidak berubah |
| `changes::Cursor` | Satu per sesi, dimulai di ujung stream saat sesi tersambung: aktivitas sebelum sesi (misalnya user menyalakan MCP) bukan berita. `take(activity, me)` membaca `after(seq)`, memajukan kursor melewati **semua** entri (termasuk milik sendiri, jadi tidak ada yang dobel), lalu membuang entri dengan aktor yang sama. Diambil di bawah lock kursor, jadi dua panggilan paralel di satu sesi tidak melaporkan entri yang sama |
| Field `changes` | Dihitung di `call_tool` **setelah** tool selesai (perubahan pihak lain selama panggilan juga berita), di satu titik untuk semua tool, termasuk tool yang ditolak atau tidak dikenal. Hanya muncul kalau ada isinya. Bentuknya `{ items: [{ text, by, action, target, domain, ok, error?, detail?, secondsAgo }], earlier? }`. `items` maksimal 20 terbaru, sisanya dihitung per pelaku di `earlier` ("5 earlier changes not listed: 3 by …, 2 by …"), begitu juga entri yang sudah terbuang dari stream (lebih dari 500 sejak panggilan terakhir). Hasil yang gagal (`isError`) membawanya sebagai blok teks kedua. Semuanya lewat `redact` |
| Pelaku dalam kata-kata | `changes::who`: "the user, in Rezure", "Rezure's supervisor (automatic restart after a crash)", "Rezure, while it was starting up", "<client> (another AI app, over MCP)". `ops_lock::actor_label` ("you, from Rezure") ditulis untuk UI dan menyesatkan kalau dibaca AI, jadi tidak dipakai di output MCP. `stoppedBy` di job juga diganti: "you, with cancel_job" atau `who` |
| `rezure://status` | Isinya `status::summary` (modul baru, fungsi baca): level, service ter-install yang tidak disembunyikan beserta siapa yang sedang mengoperasikannya, versi aktif PHP/Node/Composer/PostgreSQL, profil database aktif, dev server yang jalan, share, dan job MCP yang jalan dari semua sesi. **`get_status` di TahapMCP-08 memakai fungsi yang sama** |
| Langganan status | Capability `resources.subscribe`. Client lama: `resources/subscribe` (hanya `rezure://status`, URI lain ditolak dengan `invalid_params`) dan `unsubscribe`, lalu `follow_status` per sesi mengirim `notifications/resources/updated` lewat `Peer`. Client 2026-07-28: `accepted_subscription_filter` hanya menerima `rezure://status`, dan `listen` mengirim lewat `SubscriptionSink`. Keduanya memakai `changes::StatusWatch`: menunggu entri baru, lalu jendela 750 ms, lalu satu notifikasi kalau ada entri yang domainnya mengubah status (`affects_status`: bukan `Projects`, `Connections`, `Databases`, `Hosts`, `Support`). Aman dibatalkan di `select!` (tidak ada yang ditandai terbaca sebelum jendela selesai) |
| `interrupted_by_user` | Dua jalur. (1) Tombol Cancel di UI (sudah ada sejak TahapMCP-06), sekarang dengan `userAction` "pressed Cancel on it in Rezure's window." (2) **Disusul user**: `ops_lock` mencatat setiap pemanggil yang harus menunggu kunci milik aktor lain untuk operasi yang **berbeda** (`OpsLock::waits_on`, 100 terakhir). Contoh: user menekan Stop saat AI sedang start MySQL. Stop menunggu start selesai lalu menjalankannya, dan job AI (yang kini menyimpan aktor dan `OpsLock`) membaca `interrupted_by_user` dengan `userAction` "asked to stop mysql from Rezure while this job was starting it; …". Start yang sama dari user tidak dihitung, begitu juga aksi user setelah job selesai (itu cukup lewat `changes`). Kalau job tetap berhasil, hasilnya tidak dibuang: jawaban tool membawa field `interruptedByUser` di samping hasilnya |
| `ServiceBusy` untuk AI | `changes::error_message` dipakai di `server::execute` dan `Jobs::start`. Contoh: "MySQL is being stopped by the user, in Rezure (for 3s). Nothing was changed. Wait for it to finish, or ask the user." Pemegang dibaca balik dari `by` (`actor_label`), dengan saran per pelaku: supervisor ("bringing it back after a crash"), startup, AI lain, atau panggilan/job milik sesi itu sendiri (arahkan ke `list_jobs`). Kunci yang bukan service ditulis ulang (`install:php@8.4.1` → "php 8.4.1"). Error lain tidak berubah |

**Batasan yang diterima:** `changes` membedakan pelaku dari `Actor`, yang untuk MCP hanya berisi nama
client. Dua sesi dari aplikasi yang sama (dua jendela Claude Code) tidak saling melihat perubahannya
di `changes`. Job yang mulai atau selesai tanpa mencatat aktivitas tidak memicu update
`rezure://status` (install mencatat aktivitas di akhir, jadi yang penting tetap terkirim).

**Test:** `changes` hanya pelaku lain, tidak dobel, tidak memuat yang sebelum sesi, aksi aplikasi
sendiri tidak dilaporkan balik, aksi Claude Code muncul di `changes` Cursor, dipangkas di 20 dengan
hitungan per pelaku, entri yang terbuang tetap dihitung, `changes` sebagai teks di hasil error,
`ServiceBusy` → pesan AI (via server dan unit), ringkasan status lengkap, langganan lama (belum
berlangganan tidak dapat apa-apa, burst jadi satu update, domain yang tidak relevan diabaikan, URI
lain ditolak), langganan 2026-07-28 lewat `subscriptions/listen`, `StatusWatch` menggabungkan burst,
`ops_lock` mencatat tunggu yang beda operasi dan mengabaikan yang sama, job disusul Stop user menjadi
`interrupted_by_user` (sudah terlihat saat masih jalan), Start yang sama dan Stop setelah job selesai
bukan interupsi.

## TahapMCP-08 — Tool Level 1 (baca)

Semua tool di bagian ini memakai `readOnlyHint: true`, dan hanya memanggil fungsi baca tanpa efek
samping (aturan target v3.8 nomor 4, dan aturan target v3.9 nomor 2).

| Tool | Isi | Sumber |
|---|---|---|
| `get_status` | Ringkasan: service dan statusnya (termasuk siapa yang sedang mengoperasikannya), versi aktif PHP/Node/Composer/PostgreSQL, profil database aktif, dev server yang jalan, status share, job yang sedang jalan | `lifecycle::list_visible` (dengan `busy` dari `ops_lock`), `runtime`, `dev_servers::statuses`, `share::active` (baru, TahapMCP-02), `db_profiles::active`, `mcp::jobs` |
| `list_projects` | Project, domain, path, framework, docroot, versi PHP yang melayani, dan **kebutuhan PHP/Node dari `composer.json`/`package.json`** | `projects::list` (anotasi `project_stack`) |
| `diagnose_project` | Diagnosis per project: extension yang kurang, setelan mail, SQL Server, dan PostgreSQL di `.env`, ditambah saran langkah | `doctor::check_project` |
| `run_doctor` | Pemeriksaan menyeluruh | `doctor::machine` (baru, TahapMCP-02) |
| `list_php_versions` | Versi PHP ter-install, versi aktif, extension, status PATH, status TLS | `php`, `php_ext_toggle::status_for`, `php_path`, `ca_bundle` |
| `list_available_versions` | Versi yang bisa di-install (PHP, MariaDB, Node, PostgreSQL, Composer, LocalDB), ditandai mana yang sudah ter-install | `*_catalog`, `msi` |
| `list_db_profiles` | Profil database, profil aktif, datadir milik Laragon/XAMPP yang terdeteksi di lokasi standar | `db_profiles::{list, detect}` |
| `inspect_db_dir` | Isi `my.ini` yang relevan (`datadir=`, port), versi binary, dan apakah datadir ada, untuk folder MySQL/MariaDB yang disebut user | `db_profiles::inspect_dir` (baru, TahapMCP-02) |
| `database_info` | Info server database, daftar database, ukuran, dan collation | `database` |
| `localdb_health` | Kesehatan SQL Server LocalDB | `localdb_health` |
| `port_holder` | Proses yang memegang port tertentu, jenisnya (`rezure` / `foreign` / `service` / `system`), dan apakah Rezure boleh membebaskannya | `ports::holder` |
| `list_db_connections` | Koneksi tersimpan, **tanpa password** | `connections::list` |
| `list_project_templates` | Template untuk project baru | `scaffold`, `frameworks` |
| `read_log` | Bagian akhir log service atau dev server (nginx, php, mysql/mariadb, postgres, sqlserver, dev server per project), dengan level per baris | `logs::{sources, resolve_source, backlog}` (TahapFND-12) |
| `get_job`, `list_jobs` | Status job | `mcp::jobs` (TahapMCP-06) |
| `storage_paths` | Lokasi folder Rezure | `utils::paths` |

- [x] Implementasi setiap tool di `services::mcp::tools`. Output berupa JSON terstruktur yang sudah
      diolah, bukan dump mentah, supaya AI tidak perlu menebak.
- [x] `services::mcp::roots`: parameter `project` di semua tool bersifat opsional kalau aplikasi AI
      mengirim *roots*. Folder workspace dicocokkan dengan path project Rezure (termasuk project
      yang di-link dari luar Rezure home), memakai normalisasi path dari `projects::resolve`. Kalau
      tidak ada yang cocok, atau ada lebih dari satu yang cocok, tool menjawab dengan daftar
      pilihan, bukan menebak.
- [x] `read_log`: parameter `source` diambil dari daftar sumber `logs::sources` (bukan path
      bebas), `project` (harus project yang terdaftar), `lines` (maksimal 300, default 100), dan
      `level` opsional (misalnya hanya error). Yang dibaca ditentukan Rezure, bukan oleh AI.
- [x] `inspect_db_dir`: path harus folder yang ada. Yang dibaca hanya `my.ini`/`my.cnf`, dan isinya
      tidak dikembalikan utuh, hanya nilai yang relevan. Tetap lewat `redact` (`my.ini` bisa memuat
      `password=`).
- [x] Password dari `services::secrets` tidak pernah keluar lewat tool baca. Tool Level 3 yang
      memang mengurus password (TahapMCP-10) hanya *menyetel* password, tidak *membacanya*.
- [x] Semua parameter yang merujuk ke objek Rezure (project, profil, service, versi) melewati
      resolver dari TahapFND-06. Nilai yang tidak dikenal ditolak dengan pesan yang menyebut
      pilihan yang valid. Pesan ini diteruskan apa adanya ke AI.
- [x] Unit test: pencocokan roots (cocok, tidak cocok, ganda, project link), `read_log` menolak
      project dan sumber tidak dikenal, `lines` dibatasi, `list_projects` tidak memicu reload nginx
      (lewat `Hosting` palsu di `Ctx::for_test`), `list_db_connections` tanpa password, dan semua
      tool di tabel punya `readOnlyHint: true` dan `min_level` L1.

**Selesai bila:** test lolos, dan di app (lewat `rezure-mcp.exe` dari Claude Code) `get_status`,
`list_projects`, dan `read_log` mengembalikan data yang benar di Read-only.

### Hasil TahapMCP-08 (2026-12-01)

`cargo test --lib`: 968 lolos (23 test baru). `cargo clippy --all-targets -D warnings` dan
`cargo fmt` bersih. **Tes manual di app (Claude Code → `rezure-mcp.exe` → `get_status`,
`list_projects`, `read_log` di Read-only) belum dijalankan.**

**Struktur:** `tools.rs` tetap berisi `Call`, `ToolDef`, `REGISTRY`, schema, dan helper argumen
(`string_arg`, `optional_string`, `optional_u64`, `project_arg`). Isi tool Level 1 di
`tools/read.rs`, dan test di `tools/tests.rs`. Empat tool pertama di `REGISTRY` (`storage_paths`,
`get_job`, `list_jobs`, `cancel_job`) sengaja tidak dipindah, karena test server mengambilnya per
indeks (dijaga test `the_job_tools_keep_their_places`).

| Tool | Memanggil | Catatan |
|---|---|---|
| `get_status` | `status::summary` (TahapMCP-07) | Sama persis dengan `rezure://status` |
| `list_projects` | `projects::list` | Bukan `refresh_and_list`: test memastikan `Hosting` palsu hanya menerima `scan`. Output dibentuk ulang (URL, docroot, framework, `serve`, port dev server, linked/missing, pin PHP/Node, `stack` dari `project_stack`), tanpa field khusus UI (`openCount`, dll.) |
| `diagnose_project` | `doctor::check_project` | `project` opsional lewat roots |
| `run_doctor` | `doctor::machine` | `JobKind::Long` dan `openWorldHint` (cek TLS memakai jaringan) |
| `list_php_versions` | `php::list`, `php_ext_toggle::status_for`, `php_path::status`, `ca_bundle::status` | Extension bawaan per versi (`enabled`/`disabled`, hanya yang DLL-nya ada). **Cek TLS tidak di sini** (butuh jaringan dan menjalankan PHP), tapi di `run_doctor`, dan jawaban menyebutnya. Bagian yang gagal dibaca menjadi `{ error }`, bukan menggagalkan semuanya |
| `list_available_versions` | `php_catalog`, `mariadb_catalog`, `node_catalog`, `composer_catalog` (`list(false)`, async lewat `Handle::block_on` di thread blocking), `postgres_catalog::list`, `msi::localdb_releases` | Parameter `runtime` opsional (enum). Tanpa itu semua runtime, jadi `JobKind::Long` + `openWorldHint`. Baris diringkas (versi, branch/LTS/major, tanggal, `latest`, `installed`, `active`), tanpa URL download dan checksum. Katalog yang gagal diambil menjadi `{ error }` untuk runtime itu saja. Catatan: `list(false)` boleh menulis cache katalog, sama seperti halaman Switch, tanpa mengubah state Rezure |
| `list_db_profiles` | `db_profiles::{list, active, detect}` | |
| `inspect_db_dir` | `db_profiles::inspect_dir` | Path wajib. Validasi folder ada di `inspect_dir` (TahapMCP-02). Hasil lewat `redact` di server |
| `database_info` | `database::{server_info, list_databases}` | DSN tanpa password (dari `server_info`). Server mati → `databases: { error }`, info server tetap ada |
| `localdb_health` | `localdb_health::check` | |
| `port_holder` | `ports::holder` | Port 1–65535 (selain itu ditolak). `rezureMayFreeIt` hanya untuk `HolderKind::Rezure`, sesuai `free_port` terbatas (TahapMCP-02) |
| `list_db_connections` | `connections::list` | `Connection` memang tidak punya field password (password ada di Credential Manager), hanya `hasPassword`. Test berjalan pada koneksi tersimpan di mesin, jadi pesan gagalnya hanya menyebut path field, tidak mencetak isinya |
| `list_project_templates` | `scaffold::TEMPLATES`, `frameworks::registry().catalog()` | Bukan `projects::framework_catalog()`, karena fungsi itu memindai project |
| `read_log` | `logs::{resolve_source, backlog, sources}` | Lihat di bawah |

**`read_log`:** `source` dicocokkan lewat `logs::resolve_source` (id atau nama, tidak dikenal →
`InvalidChoice` dengan daftar sumber). Tanpa `source`, log project adalah output dev server-nya
(`dev-<id>`): `project` di-resolve dulu (harus project terdaftar), lalu sumbernya. Tanpa keduanya:
pakai roots kalau ada, kalau tidak error "say which log" dengan daftar sumber. `lines` default 100,
maksimal 300 (nilai lebih besar dipangkas, bukan ditolak). `level` (`info`/`warn`/`error`) adalah
level minimum: buffer dibaca penuh (1.000 baris), disaring, lalu diambil `lines` terakhir.

**Roots (`services::mcp::roots`):** server meminta roots hanya kalau tool punya properti `project`
di schema-nya (`ToolDef::takes_project`, jadi tidak perlu field baru), argumen `project` tidak
dikirim, client membuka dengan `initialize`, dan capability-nya menyebut `roots`. Client 2026-07-28
tidak ditanya (request server→client dilarang, roots deprecated). Batas tunggu 3 detik, gagal atau
lewat waktu berarti tanpa roots. URI `file://` diubah jadi path Windows (`url::Url::to_file_path`),
URI lain dibuang. Folder diteruskan ke tool lewat `Call::roots` (juga untuk job,
`Jobs::start_with_roots`). `roots::pick`: per folder, project yang memuatnya (yang terdalam), atau
kalau tidak ada, project di dalamnya. Semua folder harus sepakat pada satu project. Perbandingan
tanpa beda huruf besar/kecil, `/` sama dengan `\`, tanpa separator di akhir, dan memakai batas
folder (`shop-api` bukan di dalam `shop`). Project link di luar `www` ikut dicocokkan. Tidak cocok
atau lebih dari satu → `InvalidArgument { name: "project" }` dengan alasan dan daftar pilihan (untuk
kasus ganda, hanya yang cocok).

**Validasi argumen:** argumen dengan tipe salah ditolak (`"must be text"`, `"must be a whole
number"`), bukan diabaikan. Teks kosong dihitung tidak ada. Semua objek Rezure lewat resolver yang
sudah ada (`projects::resolve`, `logs::resolve_source`, daftar runtime), dan pesannya menyebut pilihan
yang valid.

**Test:** semua tool Level 1 `min_level` Read-only, `readOnlyHint`, tidak destruktif, tanpa
persetujuan; hanya tool dengan `project` yang meminta roots; `list_projects` hanya `scan`;
`get_status` berisi ringkasan; project tidak dikenal dan project yang tidak disebut (tanpa roots)
ditolak dengan pilihan; roots menentukan project; `read_log` menolak sumber/project tidak dikenal,
project tanpa dev server, dan panggilan tanpa keduanya; `lines` default dan dipangkas di 300;
`level` menyaring; tipe argumen salah ditolak; `list_db_connections` tanpa field password;
`port_holder` hanya angka 1–65535; runtime tidak dikenal ditolak; `inspect_db_dir` butuh path
absolut; katalog diringkas; `roots::pick` (cocok, huruf/separator, folder di dalam project, prefix
nama bukan folder, project link, root yang memuat satu project, tidak cocok, ganda, dua root satu
project); URI roots → folder; end-to-end: roots dari client sampai ke tool, tidak ditanya saat
`project` diberikan atau tool tanpa `project`, dan client tanpa roots tidak ditanya.

## TahapMCP-09 — Persetujuan aksi destruktif

**Tujuan:** aksi destruktif di Level 2 hanya jalan kalau manusia menyetujuinya, untuk setiap
panggilan.

- [x] `services::mcp::approval`:
      1. Kalau aplikasi AI mendukung **elicitation MCP** (dari capability saat `initialize`),
         Rezure mengirim `elicitation/create`. Isinya ringkasan aksi dan dampaknya (misalnya "Drop
         database `shop_dev` (124 MB, 38 tabel)"). Pertanyaannya muncul di aplikasi AI.
      2. Kalau aplikasi AI tidak mendukung elicitation, dialog persetujuan muncul di Rezure (jendela
         dibawa ke depan, ditambah notifikasi Windows). Ini satu-satunya dialog konfirmasi Rezure
         untuk MCP, dan hanya muncul untuk aksi destruktif di Level 2.
      3. Tidak dijawab dalam 2 menit berarti ditolak. Hasil tool menyatakan "ditolak user" atau
         "waktu habis", supaya AI tidak mencoba ulang terus-menerus.
- [x] **Persetujuan tidak bisa diberikan oleh AI sendiri.** Tidak ada parameter seperti
      `confirm: true` di tool. Persetujuan hanya datang dari elicitation (dijawab manusia) atau dari
      dialog Rezure. Persetujuan berlaku untuk satu panggilan saja, tidak disimpan.
- [x] Ringkasan persetujuan dihitung dari kondisi nyata lewat fungsi baca (ukuran database, ukuran
      folder, versi yang masih dipakai), bukan teks generik. Kontrak: setiap tool destruktif
      memberi fungsi `summary(ctx, args) -> ApprovalSummary`. Isinya diisi di TahapMCP-10.
- [x] Command `respond_mcp_approval(id, allow)` dan dialog di frontend: nama client, aksi, ringkasan
      dampak, tombol Allow/Deny, hitung mundur 2 menit. Kalau Rezure tertutup ke tray, jendelanya
      dibuka.
- [x] Hasil persetujuan dicatat di riwayat (TahapMCP-04): tidak perlu / disetujui / ditolak / waktu
      habis.
- [x] Unit test (dengan client palsu): elicitation diterima/ditolak, fallback dialog saat client
      tidak mendukung, waktu habis setelah 2 menit (jam palsu), L1 tetap `Deny` tanpa menanyakan
      persetujuan, L3 langsung `Allow`, dan argumen `confirm` dari AI diabaikan.

**Selesai bila:** test lolos, dan dialog Rezure muncul dan bekerja untuk tool destruktif contoh.

### Hasil TahapMCP-09 (2026-12-01)

`cargo test --lib`: 986 lolos (18 test baru). `cargo clippy --all-targets -D warnings` (app dan
jembatan) dan `cargo fmt --all --check` bersih. Frontend: `vue-tsc --build`, `npm run lint`,
`vite build`, `npm run test:unit`, dan Prettier lolos. **Tes manual di app belum dijalankan.** Belum
ada tool destruktif sungguhan (dibuat di TahapMCP-10), jadi dialog baru diuji lewat test server
dengan tool destruktif contoh. Cek di app (dialog muncul, jendela dibawa ke depan dari tray,
notifikasi Windows, hitung mundur, Allow/Deny) dilakukan bersama TahapMCP-10.

**Tiga jalur, sesuai Hasil TahapMCP-01** (urutannya di `RezureServer::ask_approval`):

| Client | Jalur | Detail |
|---|---|---|
| 2026-07-28 (tanpa `initialize`) dengan capability elicitation form (dari `_meta`) | MRTR | Panggilan pertama dijawab `InputRequiredResult` berisi satu elicitation (kunci `approval`) dan `requestState` = id dari `Approvals::hold`. Id itu hanya handle: Rezure menyimpan sesi, nama tool, argumen, dan batas waktu. Saat client memanggil ulang, `redeem` memeriksa semuanya dan menghapus handle (sekali pakai, apa pun hasilnya). Handle yang tidak dikenal, sudah dipakai, atau untuk sesi/tool/argumen lain → ditolak. Lewat waktu → `timed_out`. Ronde yang hanya bertanya **tidak** dicatat di riwayat dan tidak mengambil `changes` |
| Lama (`initialize`) dengan elicitation form | `elicitation/create` | `create_elicitation_with_timeout(…, 2 menit)`. `ServiceError::Timeout` → `timed_out`. Error lain (client mengaku bisa tapi gagal) → turun ke dialog Rezure |
| Lainnya | Dialog Rezure | `Approvals::open` + event `mcp://approval` + `ctx.ask_attention` (jendela `show`/`unminimize`/`set_focus`, keluar dari tray, plus notifikasi Windows lewat `tauri-plugin-notification`). Ditunggu sampai 2 menit. Pertanyaan selalu ditarik saat panggilan selesai, termasuk kalau aplikasi AI memutus koneksi di tengah jalan (guard `Withdraw` saat drop), lalu event `mcp://approval-settled` dikirim supaya jendela menutupnya |

**Isi formnya:** satu kotak centang wajib `approve` ("Allow", default tidak dicentang), dengan pesan
"<client> wants to: <aksi>\n<dampak>\n\nRezure asks for each call like this one because it can't be
undone…" (lewat `redact`). **Hanya Accept dengan `approve: true` yang berarti setuju.** Decline,
Cancel, Accept tanpa centang, atau jawaban yang rusak berarti ditolak. Dipilih kotak centang, bukan
Accept polos, supaya tombol submit default di form aplikasi AI tidak bisa menyetujui tanpa
disengaja.

**Persetujuan tidak pernah dari AI:** keputusan hanya dibaca dari jawaban form atau dialog. Argumen
tool tidak pernah dibaca untuk persetujuan (test mengirim `confirm`, `force`, `approved` dan tetap
ditanya). Persetujuan berlaku untuk satu panggilan dan tidak disimpan. `approval::respond` hanya
menerima `Actor::Ui`.

**Ringkasan (`ApprovalSummary { action, impact }`):** field baru `ToolDef::summary: Option<SummaryFn>`
(`fn(&Call) -> Result<ApprovalSummary, AppError>`), dijalankan di thread blocking sebelum bertanya.
Kalau gagal (misalnya database tidak ada), panggilan langsung dijawab dengan error itu tanpa
bertanya ke user, dan riwayat mencatat `not_needed`. Tool tanpa `summary` memakai nama dan
argumennya sebagai cadangan. Isinya untuk tool sungguhan diisi di TahapMCP-10. Semua `ToolDef` yang
ada diberi `summary: None`.

**Pesan untuk AI:** ditolak → "The user declined: <aksi>. Nothing was changed. Don't try it again
unless they ask you to." Waktu habis → "No one answered the approval for "<aksi>" within 2 minutes,
so it wasn't done. Nothing was changed. Ask the user before trying again." Riwayat:
`approved`/`denied`/`timed_out`/`not_needed` (kolom yang sudah ada sejak TahapMCP-04). Read-only
tetap `Deny` tanpa bertanya, Full access langsung jalan (`not_needed`).

**State:** `Approvals` (dialog yang menunggu + handle MRTR, memori saja) ada di `ctx.mcp`. `Signal`
diubah dari tuple menjadi struct `{ level, approvals }`, jadi server dan command memakai objek yang
sama tanpa state Tauri baru. `EventSink` mendapat method `ask_attention` (default kosong, jadi sink
test tidak berubah). Instructions MCP ditambah dua baris (persetujuan dan `project` dari workspace).

**Command dan frontend:** `pending_mcp_approvals` (untuk jendela yang dibuka/di-reload setelah
pertanyaan diajukan) dan `respond_mcp_approval(id, allow)`. Snapshot `commands.txt` 145 → 147.
Store `mcp` menyimpan antrean (`watchApprovals` mendengarkan kedua event lalu memuat yang sudah
menunggu, `respondApproval`). Komponen `McpApprovalDialog.vue` dipasang sekali di `App.vue` di atas
semua yang lain: nama client, aksi, dampak, nama tool, hitung mundur dari `expiresAt`, jumlah
pertanyaan lain yang menunggu, tombol Deny dan Allow. Tidak ada Escape untuk menutup, supaya tidak
ada jawaban tidak sengaja. Tidak dijawab sama dengan Deny, dan itu diputuskan backend.

**Test:** form aplikasi AI disetujui (jalan, pertanyaan berisi ringkasan, `approved`), ditolak dan
tidak dicentang (`denied`), dialog Rezure saat tidak ada form (event ask/settled, pertanyaan
berisi client/tool/aksi/dampak), Deny di dialog, waktu habis (pertanyaan ditarik, `timed_out`), form
yang gagal turun ke dialog, MRTR client 2026-07-28 disetujui dan ditolak (riwayat satu baris),
`requestState` palsu ditolak tanpa bertanya, Read-only tidak bertanya, Full access tidak bertanya,
argumen `confirm` diabaikan, ringkasan gagal tidak bertanya; unit: dialog dijawab sekali, hanya
`Actor::Ui` yang bisa menjawab, dialog yang ditarik, handle MRTR sekali pakai untuk panggilan yang
sama saja, handle kedaluwarsa, arti jawaban form, isi form. Timeout diuji dengan masa tunggu pendek
yang bisa diatur di server (`approval_wait`), bukan jam palsu, karena `tokio` app tidak memakai
feature `test-util`.

## TahapMCP-10 — Tool Level 2 dan Level 3

Semua tool di bagian ini memanggil fungsi aksi v3.8 dengan `Actor::Mcp { client }`, sehingga
resolver, `ops_lock`, aktivitas, telemetry, dan sinkron UI (TahapFND-13) berjalan sama seperti dari
UI. Hasilnya berupa kondisi setelah aksi (misalnya status service setelah restart), bukan sekadar
"ok". Kalau resource sedang dioperasikan pihak lain, hasilnya `ServiceBusy` dari v3.8 dengan pesan
dari TahapMCP-07. `Actor::Mcp` memakai mode `try` untuk lifecycle service (`lifecycle::mode_for`).

### Kelola (Level 2 dan 3, tanpa persetujuan)

| Tool | Annotations | Fungsi aksi | Catatan |
|---|---|---|---|
| `start_service`, `stop_service`, `restart_service` | `destructiveHint: false`, `idempotentHint: true` | `lifecycle::{start, stop, restart}` | |
| `force_stop_service` | `destructiveHint: true` | `lifecycle::force_stop` | Hanya service milik Rezure. Untuk database, hasilnya menyebut bahwa datadir akan butuh crash recovery |
| `start_dev_server`, `stop_dev_server` | `destructiveHint: false`, `idempotentHint: true` | `dev_servers::{start_server, stop_server}` | |
| `free_port` | `destructiveHint: true` | `ports::free_owned` (TahapMCP-02) | **Terbatas:** hanya pemegang `HolderKind::Rezure`. Proses lain cuma dilaporkan, misalnya "port 80 dipegang IIS (`w3svc`), matikan manual" |
| `set_active_version` | `destructiveHint: false`, `idempotentHint: true` | `runtime::switch_active` | Parameter `runtime` berupa enum `Runtime` |
| `set_project_php_version`, `set_project_node_version`, `set_project_framework` | `destructiveHint: false`, `idempotentHint: true` | `projects::{set_php_version, set_node_version, set_framework}` | |
| `set_php_extension` | `destructiveHint: false`, `idempotentHint: true` | `php_ext_toggle::set_enabled` (TahapMCP-02) | Hasilnya menyebut kalau PHP perlu di-restart |
| `install_php_extension` | `destructiveHint: false` | `php_ext::install` (lewat `installs::run`) | Job |
| `install_version` | `destructiveHint: false`, `openWorldHint: true` | `php::install_version`, `mariadb_catalog::install_version`, `node_catalog::install_version`, `postgres_catalog::install_version`, `composer::install_version` (semuanya lewat `installs::run`), `installs::install_binary` (LocalDB lewat `msi`) | Job. Download dari katalog yang sudah di-pin, bukan URL bebas |
| `create_project` | `destructiveHint: false`, `openWorldHint: true` | `projects::create` | Job. Nama project divalidasi `scaffold::validate_name` seperti di UI |
| `link_project`, `unlink_project` | `destructiveHint: false` | `projects::{link, unlink}` | `unlink` tidak menghapus file |
| `sync_hosts` | `destructiveHint: false`, `idempotentHint: true` | `hosts::sync` | UAC tetap muncul. Kalau UAC dibatalkan, hasilnya error yang jelas |
| `create_database` | `destructiveHint: false` | `database::create` | |
| `create_postgres_role` | `destructiveHint: false` | `postgres_roles::create_role` | |
| `switch_db_profile`, `use_local_db_profile`, `add_db_profile` | `destructiveHint: false` | `db_profiles::{switch, add_profile}`, `connections::use_local` | Termasuk rollback dan pengecekan versi datadir dari v3.8 |
| `use_db_connection`, `add_db_connection`, `test_db_connection` | `destructiveHint: false` | `connections::{use_connection, add_connection, test}` | `add` tanpa password. Password disetel lewat tool Level 3 |
| `enable_php_path`, `disable_php_path` | `destructiveHint: false`, `idempotentHint: true` | `php_path::set_enabled` | |
| `share_project`, `stop_sharing` | `openWorldHint: true` | `share::{share_project, stop_sharing}` | Hasilnya menyebut URL publik dan bahwa situs bisa diakses siapa saja yang punya link |
| `install_dev_dependencies`, `stop_all_dev_servers` | `destructiveHint: false` | `dev_servers::{install_dependencies, stop_all_servers}` | Job untuk install |
| `cancel_job` | `destructiveHint: false` | `mcp::jobs` → `CancelToken` (TahapMCP-06) | Hanya untuk job yang bisa dibatalkan (download, export) |

### Destruktif (Level 3 langsung, Level 2 dengan persetujuan)

| Tool | Annotations | Fungsi aksi | Isi ringkasan persetujuan |
|---|---|---|---|
| `drop_database` | `destructiveHint: true` | `database::delete` | Nama, ukuran, jumlah tabel |
| `delete_project` | `destructiveHint: true` | `projects::delete` | Path, ukuran folder, apakah ada `.git` |
| `drop_postgres_role` | `destructiveHint: true` | `postgres_roles::drop_role` | Nama role, database yang dimilikinya |
| `remove_version` | `destructiveHint: true` | `installs::remove` | **Hanya PHP** (lihat temuan B). Versi, project yang masih memakainya |
| `remove_db_profile`, `remove_db_connection` | `destructiveHint: true` | `db_profiles::remove_profile`, `connections::remove_connection` | Profil/koneksi. Datadir tidak dihapus |
| `recreate_localdb_instance`, `switch_localdb_release` | `destructiveHint: true` | `mssql_localdb::{recreate_instance, switch_release}` | Database yang akan di-detach |

### Data keluar dan rahasia (hanya Level 3)

| Tool | Annotations | Fungsi aksi |
|---|---|---|
| `export_database` | `destructiveHint: false` | `database::export` (job, bisa dibatalkan untuk ketiga engine sejak TahapMCP-02) |
| `import_sql` | `destructiveHint: true` | `database::import` (job). Hanya file `.sql` yang path-nya diberikan user lewat AI. Rezure memastikan file ada dan ekstensinya `.sql` |
| `set_db_connection_password`, `set_postgres_role_password` | `destructiveHint: true` | `connections::set_connection_password`, `postgres_roles::set_role_password` |
| `submit_ticket` | `openWorldHint: true` | `support::submit` (aksi sejak TahapMCP-02). Tool **tidak** menerima `attachment_paths`: lampiran adalah path file bebas, jadi jalur keluar data dari disk user |
| `update_settings` | `destructiveHint: false` | `settings::update`, kecuali `mcp_access` dan pengaturan telemetry (`protected_from`, TahapMCP-03) |

- [x] Implementasi semua tool di atas dengan metadata `min_level` / `needs_approval_below` dari
      TahapMCP-03.
- [x] Fungsi `summary` untuk setiap tool destruktif (kontrak dari TahapMCP-09), dihitung dari
      kondisi nyata lewat fungsi baca.
- [x] Tool yang ternyata belum punya fungsi aksi di `services/` (terlewat di v3.8 dan TahapMCP-02)
      tidak boleh ditulis dulu. Fungsi aksinya dibuat dengan aturan v3.8, baru tool-nya. Tool tidak
      boleh berisi logika aksi.
- [x] Unit test: setiap tool memanggil fungsi aksinya dengan `Actor::Mcp` (lewat
      `Ctx::for_test`), annotations dan `min_level` sesuai tabel, `free_port` tidak mematikan
      pemegang `Foreign`, `remove_version` menolak runtime selain PHP dengan pesan yang jelas,
      `update_settings` tidak bisa mengubah `mcp_access`, dan ringkasan persetujuan berisi angka
      nyata.

**Selesai bila:** test lolos, dan di app `restart_service` dari Claude Code di level Manage
membuat UI Rezure ikut ter-update dan tercatat di riwayat.

### Hasil TahapMCP-10 (2026-12-01)

`cargo test --lib`: 1.001 lolos (15 test baru). `cargo clippy --all-targets -D warnings` dan
`cargo fmt --all` bersih. **Tes manual di app belum dijalankan**: `restart_service` dari Claude
Code di Manage (UI ikut ter-update, tercatat di riwayat), dan dialog persetujuan TahapMCP-09 dengan
tool destruktif sungguhan (misalnya `drop_database` di Manage).

**Struktur:** 46 tool baru, dalam tiga modul. `tools/manage.rs` berisi 32 tool kelola,
`tools/destructive.rs` berisi 8 tool destruktif beserta fungsi `summary`-nya, dan
`tools/data_out.rs` berisi 6 tool Level 3. Setiap tool adalah `pub const ToolDef`, dan `REGISTRY`
mendaftarnya satu per satu (tetap `static` slice, jadi test yang mengambil tool job per indeks tidak
berubah). Setiap modul juga punya `TOOLS` untuk test. Helper baru di `tools.rs`: `object` (schema),
`block_on` (menjalankan aksi async dari thread blocking tool), `choice` (enum dari daftar yang
diizinkan, dengan pilihan di pesan error), `port_arg`, dan `optional_bool`. Bersama tool dari
TahapMCP-04/06/08, totalnya sekarang 64 tool.

**Level dan hint:** semua tool di tabel diuji satu per satu (`min_level`, `needs_approval_below`,
`destructiveHint`, `idempotentHint`, `openWorldHint`). Hanya 8 tool destruktif yang punya `summary`,
dan semuanya punya (diuji). `JobKind`: install versi dan export bisa dibatalkan (`Cancellable`). Aksi
yang bisa lama memakai `Long`, misalnya start/stop/restart service (database menunggu siap),
switch versi/profil, `create_project`, install dependensi, `sync_hosts` (menunggu UAC), share,
LocalDB, import, dan tiket. Aksi config murni memakai `Quick`.

**Ringkasan persetujuan (dari kondisi nyata):**

| Tool | Dibaca dari | Isi |
|---|---|---|
| `drop_database` | `database::list_databases` | Ukuran, jumlah tabel, project pemiliknya. Nama tidak dikenal → error dengan daftar database, tanpa bertanya |
| `delete_project` | `projects::footprint` (**baru**) | Path, ukuran, jumlah file, ada `.git` atau tidak, dan "dipindah ke Recycle Bin". Project link → error yang mengarahkan ke `unlink_project`, tanpa bertanya |
| `drop_postgres_role` | `postgres_roles::list` | Database yang dimilikinya (PostgreSQL akan menolak), atau bahwa login dengan role itu berhenti bekerja |
| `remove_version` | `Runtime::Php.resolve_installed`, `projects::list`, `php::active_id` | Versi lengkap, apakah versi aktif, project yang di-pin ke versi itu |
| `remove_db_profile` | `db_profiles::{resolve, active}` | Engine, versi, datadir yang **tetap ada**, apakah profil aktif |
| `remove_db_connection` | `connections::resolve` | user@host:port, password tersimpan ikut dilupakan, server tidak berubah |
| `recreate_localdb_instance`, `switch_localdb_release` | `database::localdb_databases` (**baru**) | Database yang akan di-detach beserta ukurannya. Kalau LocalDB mati, ringkasan tetap dibuat dan menyebut bahwa daftarnya tidak bisa dibaca |

**Fungsi baru di `services/`** (aturan "tool tidak boleh berisi logika aksi/baca sendiri"):
- `projects::footprint(ctx, query) -> Footprint` (`services/projects/footprint.rs`): fungsi baca
  ukuran folder. Link/junction tidak diikuti, dan berhenti di 200.000 entri (hasilnya "at least …",
  supaya `node_modules` besar tidak membuat persetujuan lambat). Juga `projects::human_bytes`.
- `database::localdb_databases()`: daftar database di instance LocalDB milik Rezure lewat koneksi
  `managed`, apa pun target halaman Databases saat itu.
- `database::import_sql` sekarang mengecek ekstensi file (`check_import_file`) terhadap
  `ServerInfo::import_extensions` (`.sql`, atau `.bak` untuk LocalDB), sebelum mengecek file ada.
  Sebelumnya hanya dialog file di UI yang membatasinya. Perilaku UI tidak berubah.

**Keputusan:**
- **Path dari AI:** selain `import_sql` dan `inspect_db_dir` (aturan target nomor 6), `link_project`
  (`path`) dan `add_db_profile` (`datadir_path`) memang menerima path, karena itu isi aksinya. Keduanya
  divalidasi fungsi aksinya sendiri (`projects::link`, `db_profiles::add_profile` dengan
  `NotADatadir`), tidak di tool.
- **LocalDB tidak bisa di-install dari AI:** `install_version` dengan `runtime: localdb` memanggil
  `installs::install_binary` dengan `accept_license = false`, sehingga installer Microsoft menolak
  dengan `LicenseNotAccepted`. Lisensi hanya boleh diterima user di Rezure. Deskripsi tool
  menyebutkannya. Versi LocalDB dicocokkan dengan id, tahun rilis, atau versi dari
  `msi::localdb_releases`.
- **Tanpa password di Level 2:** `add_db_connection` dan `test_db_connection` membangun
  `ConnectionRequest` hanya dari field yang diizinkan, dengan `password`, `ssh`, dan `sshPassword`
  selalu kosong (diuji, termasuk saat AI mengirimnya). `create_postgres_role` juga tanpa password.
  Password hanya lewat `set_db_connection_password` dan `set_postgres_role_password` (Level 3), dan
  argumennya disensor di riwayat oleh `redact`. Akibatnya `test_db_connection` hanya membuktikan host
  dan port menjawab, atau login yang tidak butuh password. Ini tertulis di deskripsinya.
- **`set_active_version`** hanya untuk PHP/Node/PostgreSQL/Composer (enum `Runtime`). MariaDB
  mengikuti profil database (`switch_db_profile`).
- **`remove_version`** menolak runtime selain PHP dengan "only PHP versions can be removed - Rezure
  has no way to remove a node version, not even from its own window", baik di tool maupun di
  ringkasannya.
- **`create_database`** tanpa `collation` memakai collation pertama yang ditawarkan server
  (`database::list_collations`, urutannya sama dengan dialog di UI).
- **`update_settings`** menerima objek `settings` (key camelCase). `mcpAccess` dan `shareUsageData`
  ditolak oleh `settings::update` (`SettingLocked`). Key yang tidak dikenal ditolak dengan namanya,
  bukan diabaikan diam-diam.
- **`submit_ticket`** tidak punya parameter lampiran (diuji dari schema). Device id dari
  `config::device::load()`, dan versi app dari `CARGO_PKG_VERSION`.
- **`delete_project`** dan tool destruktif lain mewajibkan `project` disebut. `project` tidak diambil
  dari roots, supaya "project yang sedang dibuka" tidak terhapus tanpa disebut namanya.
- **`force_stop_service`** untuk service dengan kategori `Database` menambahkan catatan bahwa datadir
  akan menjalani crash recovery saat start berikutnya.

**Test:** semua tool baru terdaftar; tabel level/hint lengkap; hanya tool destruktif yang punya
`summary`. Tool service start/restart/stop/force_stop memakai `Service` palsu, dan dicek bahwa aktor
di aktivitas adalah `Actor::Mcp`, hasilnya status setelah aksi, service tidak dikenal mendapat
daftar pilihan, dan ada catatan crash recovery untuk database. `free_port` diuji dengan port yang
dipegang proses test itu sendiri: dilaporkan sebagai `foreign` dan tidak dimatikan.
`update_settings` menolak `mcpAccess`, `shareUsageData`, dan key tidak dikenal, lalu menerima
`notifyOnCrash` sebagai `Actor::Mcp`. `remove_version` menolak selain PHP. Ringkasan
`delete_project` berisi ukuran nyata folder sementara ("2.0 KB in 2 files, including its Git
history"), dan project link ditolak. Koneksi dari AI tidak pernah membawa password.
`submit_ticket` tanpa lampiran. Runtime tidak dikenal ditolak. Ada juga test `footprint`,
`human_bytes`, dan `check_import_file`. **Belum diuji otomatis:** tool yang menyentuh mesin
sungguhan (install, database, PostgreSQL, LocalDB, hosts/UAC, share, PATH, config project di disk).
Jalurnya sama dengan command UI (fungsi aksi yang sama), dan dicek manual di TahapMCP-13.

## TahapMCP-11 — Prompts (slash command)

MCP *prompts* muncul sebagai slash command di aplikasi AI (format namanya tergantung aplikasi,
misalnya `/mcp__rezure__troubleshoot` di Claude Code). Setiap prompt berisi alur kerja baku:
urutan tool yang dipanggil, apa yang dicek, dan bentuk laporan akhir. Dengan begitu kualitas hasil
tidak bergantung pada AI yang kebetulan memilih urutan yang benar. Prompts disaring per level sama
seperti tools.

| Prompt | Argumen | Level | Alur |
|---|---|---|---|
| `troubleshoot` | `symptom` (opsional) | 1 | `get_status` → `run_doctor` → `read_log` pada service yang bermasalah → diagnosis berurutan dari yang paling mungkin → saran langkah. Di Level 2+, tawarkan perbaikan |
| `diagnose-project` | `project` (opsional, roots) | 1 | `diagnose_project` → cek versi PHP vs kebutuhan dari `list_projects` (`composer.json`) → cek database di `.env` vs profil aktif → cek log dev server/nginx |
| `health-check` | — | 1 | Laporan kesehatan menyeluruh: service, port, versi, disk LocalDB, sertifikat/TLS PHP, versi runtime yang lebih baru di katalog (`list_available_versions`). Update Rezure sendiri tidak dicek |
| `explain-setup` | — | 1 | Orientasi untuk user baru: apa yang berjalan, di mana foldernya, project apa saja dan URL-nya, cara kerja php.ini tiga lapis |
| `configure-env` | `project` (opsional), `framework` (opsional) | 1 | Menghasilkan nilai `.env` yang benar (`DB_HOST`, `DB_PORT`, `DB_USERNAME`, `APP_URL`, mail ke Mailpit) dari kondisi Rezure. AI di workspace yang menulis file `.env`, Rezure hanya memberi nilainya |
| `fix-port-conflict` | `port` | 2 | `port_holder` → kalau pemegangnya `rezure`, `free_port`. Kalau bukan, jelaskan cara menghentikannya atau tawarkan ganti port |
| `match-php-version` | `project` (opsional) | 2 | Kebutuhan PHP dari `list_projects` → bandingkan dengan versi ter-install → `install_version` kalau perlu → `set_project_php_version` |
| `new-project` | `framework`, `name`, `php` (opsional) | 2 | `list_project_templates` → cek versi PHP/Node yang dibutuhkan → `create_project` (job) → `sync_hosts` → `configure-env` → buka URL |
| `adopt-database` | `path` (opsional) | 2 | `list_db_profiles` (deteksi lokasi standar) → kalau datadir ada di luar lokasi standar (misalnya Laragon di `D:\`), `inspect_db_dir` pada folder yang disebut user → pastikan versi binary cocok → `add_db_profile` → `switch_db_profile` |
| `migrate-from-laragon` | `laragon_path` (opsional) | 2 | Inventaris project, versi PHP, dan datadir Laragon → `link_project` per project → `adopt-database` → `match-php-version` per project → laporan apa yang sudah dan belum dipindah |
| `share-project` | `project` (opsional) | 2 | Pastikan project berjalan → peringatkan bahwa situs akan publik → `share_project` → berikan URL dan cara menghentikannya |
| `backup-database` | `database` | 3 | `database_info` → `export_database` (job) → laporkan lokasi file dump |
| `reset-database` | `database` | 2 (persetujuan) / 3 | Tawarkan `backup-database` dulu (Level 3) → `drop_database` → `create_database`. Di Level 2, persetujuan berlaku untuk drop |

- [x] Implementasi prompts di `services::mcp::prompts`. Teks alurnya di file Markdown yang di-embed
      saat build (`src-tauri/agent-docs/prompts/`), supaya mudah dirawat bersama
      `how-rezure-works.md`.
- [x] Setiap prompt hanya merujuk ke tool yang ada di level-nya. Prompt Level 2 yang dipanggil di
      Level 1 tidak muncul.
- [x] Argumen prompt mendukung *completion* MCP (`completion/complete`) untuk `project`,
      `database`, `framework`, dan `port`, kalau library yang dipilih mendukungnya (TahapMCP-01).
- [x] Setiap prompt menyebutkan bentuk laporan akhir: apa yang ditemukan, apa yang sudah dilakukan,
      apa yang perlu dilakukan user.
- [x] Unit test: `prompts/list` per level, setiap nama tool yang disebut di teks prompt ada di
      registry dengan `min_level` ≤ level prompt (dicek otomatis dari file Markdown), dan completion
      `project` mengembalikan project yang ada.

**Selesai bila:** test lolos, dan prompt `troubleshoot` muncul sebagai slash command di Claude Code.

### Hasil TahapMCP-11 (2026-12-01)

`cargo test --lib`: 1.014 lolos (13 test baru). `cargo clippy --all-targets -D warnings` dan
`cargo fmt --all --check` bersih. **Belum dicek di Claude Code** (apakah `/mcp__rezure__troubleshoot`
muncul sebagai slash command). Ini butuh app yang jalan dan Claude Code yang terdaftar ke
`rezure-mcp.exe`, jadi dicek bersama TahapMCP-12/13. Jalur protokolnya sudah diuji dengan client
`rmcp` sungguhan (`prompts/list`, `prompts/get`, `completion/complete`).

**Isi:** 13 prompt sesuai tabel, dengan level yang sama, di `services::mcp::prompts`. Teksnya ada
di `src-tauri/agent-docs/prompts/<nama>.md` dan di-embed dengan `include_str!`. Setiap prompt
punya `PromptDef { name, title, description, meta: PromptMeta, arguments, text }`, dan argumennya
punya `required` serta sumber completion (`Completes::{Project, Database, Framework, Port}`).

**Konvensi file Markdown (dicek test):**
- Tool ditulis `` `nama_tool` ``. Test mengambil semua span kode yang berbentuk `huruf_kecil_garis_bawah`,
  dan untuk **setiap level** tempat prompt itu tampil, memastikan tool-nya ada di registry dengan
  `min_level` ≤ level itu. Salah ketik nama tool juga tertangkap.
- Rujukan ke prompt lain ditulis `` `/nama-prompt` ``. Test memastikan prompt itu ada dan tampil di
  level yang sama.
- Blok `<!-- if manage -->`/`<!-- if full -->` … `<!-- end -->` hanya muncul di level itu ke atas,
  dan `<!-- unless … -->` hanya di bawahnya. Bisa di baris sendiri (barisnya ikut hilang) atau di
  tengah kalimat. Marker yang tidak dikenal atau tidak ditutup menjadi error.
  Ini cara satu prompt tetap memenuhi aturan "hanya merujuk ke tool di level-nya" walaupun
  isinya berbeda per level:
  - `troubleshoot` hanya menawarkan perbaikan (`restart_service`, …) di Manage ke atas. Di Read-only,
    prompt ini memberi langkah untuk user.
  - `reset-database` hanya menawarkan `export_database` di Full. Di Manage, prompt ini memperingatkan
    bahwa data akan hilang.
  - `fix-port-conflict` hanya menyebut `update_settings` di Full.
- Setiap prompt diakhiri bagian `## Report` dengan **Found** / **Done** / **For the user** (diuji di
  setiap level).

**Render (`prompts/get`):** satu pesan `user` berisi judul, daftar argumen (yang diberikan dan yang
tidak), level akses saat itu, lalu alurnya untuk level itu. Semuanya lewat `redact`. Nilai argumen
dijadikan satu baris dan dipotong di 500 karakter. Argumen wajib yang tidak diisi ditolak dengan
`invalid_params`. `project` yang tidak diisi diberi catatan bahwa tool akan memakai folder workspace
(roots, TahapMCP-08) atau mendaftar pilihan. Prompt di atas level ditolak seperti tool, dengan
daftar prompt yang tersedia. `prompts/list` disaring dengan `access::prompt_visible`, dan
`prompts/list_changed` saat level berganti sudah ada sejak TahapMCP-04.

**Completion (`completion/complete`):** capability `completions` diaktifkan. Sumbernya:
- `project`: hasil scan `Hosting`.
- `database`: `database::list_databases`. Kosong kalau server mati.
- `framework`: id template dan id framework, digabung.
- `port`: port semua service ter-install ditambah 80/443/3306/5432, diurutkan sebagai angka.

Prefix tidak membedakan huruf besar/kecil. Hasil maksimal 100 dengan `total`/`hasMore`. Argumen
tanpa sumber, atau prompt di atas level, dijawab kosong.

**Catatan isi:** `migrate-from-laragon` adalah satu-satunya alur yang menyuruh AI melihat folder
Laragon, karena user yang memintanya. Instructions server tetap melarangnya untuk keperluan lain.
Kalau aplikasi AI tidak bisa membaca file (Claude Desktop), prompt menyuruh AI menanyakan folder
project ke user, karena memang tidak ada tool untuk mendaftar folder bebas. `configure-env` hanya
memberi nilai `.env`. File `.env` ditulis oleh AI di workspace atau oleh user, bukan oleh Rezure.

**Test:** nama unik dan laporan lengkap per level; semua prompt di tabel ada dengan level yang
benar; tool dan prompt yang dirujuk sah per level (dibaca dari Markdown); pengenal nama tool tidak
salah menangkap `DB_HOST`/`.env`/`php.ini`; blok level (baris sendiri, inline, Read-only/Manage/Full);
marker rusak ditolak; render (argumen dinormalkan, `project` tidak diisi, argumen wajib); completion
project, port, dan framework; end-to-end lewat client: `prompts/list` per level (5/12/13), `prompts/get`
berisi alur sesuai level, penolakan di atas level dan untuk argumen yang kurang, serta completion
port/framework/argumen tanpa sumber/prompt di atas level.

## TahapMCP-12 — Panel Settings → MCP, toast, dan Copy config

- [x] `commands/mcp.rs` dilengkapi (tipis, sesuai aturan v3.8): `mcp_status` (akses, sesi aktif
      beserta nama client-nya, path jembatan dan apakah file-nya ada), `list_mcp_calls`,
      `clear_mcp_calls`, dan `mcp_config_snippets`. `set_mcp_access` sudah ada sejak TahapMCP-03,
      `respond_mcp_approval` sejak TahapMCP-09.
- [x] **Toast** saat AI bertindak, dari event `activity://new` (v3.8) dengan `Actor::Mcp`. Hanya
      untuk aksi yang mengubah kondisi, bukan untuk tool baca. Contoh: "Claude Code me-restart
      MySQL", dengan link ke riwayat. Aksi beruntun dalam beberapa detik digabung menjadi satu toast
      ("Claude Code melakukan 4 aksi"). Toast untuk aksi destruktif dan share memakai gaya
      peringatan.
- [x] Panel **Settings → MCP** di frontend (`<script setup>`, store Pinia `mcp` dari TahapMCP-03):
      - Pilihan Off / Read-only / Manage / Full access, dengan penjelasan singkat per level. Manage
        menyebut bahwa aksi destruktif meminta persetujuan. Full access menyebut bahwa semua aksi,
        termasuk hapus database dan export data, bisa langsung dijalankan AI tanpa persetujuan dari
        Rezure.
      - Status: jembatan ditemukan atau tidak, sesi aktif beserta nama client-nya.
      - **Copy config** per aplikasi: Claude Desktop (`claude_desktop_config.json`), Claude Code
        (`claude mcp add rezure -- "<path>\rezure-mcp.exe"`), Cursor (`.cursor/mcp.json`), dan VS
        Code (`.vscode/mcp.json`). Snippet dibuat di Rust (`mcp_config_snippets`). Path jembatan
        diisi otomatis dan di-escape dengan benar untuk JSON.
      - Tabel riwayat panggilan, dengan tombol hapus riwayat.
- [x] Tidak ada yang ditulis ke config aplikasi AI. User sendiri yang menempelkan config-nya.
- [x] Unit test: snippet config untuk path dengan spasi dan backslash menghasilkan JSON yang valid,
      dan toast tidak muncul untuk aktivitas `Actor::Ui`. Jalankan `vite build`, karena handler
      inline berisi lebih dari satu statement lolos dari `vue-tsc` tapi gagal di build.

**Selesai bila:** config dari Copy config bisa langsung dipakai di Claude Desktop, dan toast serta
riwayat muncul saat AI me-restart service.

### Hasil TahapMCP-12 (2026-12-01)

`cargo test --lib`: 1.019 lolos (5 test baru). `cargo clippy --all-targets -D warnings` dan
`cargo fmt --all --check` bersih. Frontend: `vue-tsc --build`, `npm run lint`, `vite build`, Prettier,
dan `npm run test:unit` lolos (14 test, 5 di antaranya baru). **Tes manual di app belum dijalankan**:
config dari Copy config ditempel ke Claude Desktop, lalu toast dan riwayat dicek saat AI me-restart
service. Ini juga butuh installer/`rezure-mcp.exe` yang sudah dibangun (`npm run build:bridge`).

**Backend:**

| Bagian | Isi |
|---|---|
| `services::mcp::sessions` (baru) | `Sessions` (ada di `ctx.mcp`, seperti `approvals`): `open` saat sesi mulai di `serve_with`, `name` saat `initialize` dan di setiap `tools/call` (client 2026-07-28 menyebut namanya per request), `close` saat koneksi selesai. Setiap perubahan mengirim event `mcp://sessions`, dan nama yang sama tidak mengirim event lagi. `initialize` terjadi sebelum `open`, jadi nama dari `initialize` dipasang ulang tepat setelah `open` |
| `McpStatus` | `{ access, sessions, bridge: { path, exists } }`. Jembatan dicari di samping exe Rezure (`mcp::bridge`, `BRIDGE_EXE = "rezure-mcp.exe"`), sama untuk installer dan `target/<profile>/` di dev |
| `mcp::config_snippets(path)` | Fungsi murni untuk empat aplikasi. Claude Desktop dan Cursor: `{"mcpServers": {"rezure": {"command": …, "args": []}}}`. VS Code: `{"servers": {"rezure": {"type": "stdio", …}}}`. Claude Code: `claude mcp add rezure -- "<path>"` (path Windows tidak bisa berisi `"`, jadi kutip ganda cukup). JSON dibangun dengan `serde_json`, jadi backslash dan spasi di-escape dengan benar. Setiap snippet menyebut di mana harus ditempel. Untuk Claude Code ada catatan `--scope user` |
| Riwayat | `mcp::history(ctx, limit)` (dibatasi 1–1.000) dan `mcp::clear_history(ctx, actor)`. Yang kedua hanya untuk `Actor::Ui`, karena aplikasi AI tidak boleh menghapus catatan perbuatannya sendiri |
| Command | `mcp_status` (diperluas), `list_mcp_calls(limit?)` (default 200), `clear_mcp_calls`, `mcp_config_snippets`. Snapshot `commands.txt` 147 → 150 |

Rezure tidak menulis ke file config aplikasi AI mana pun. Snippet hanya ditampilkan untuk disalin.

**Frontend:**
- `composables/mcpToasts.ts` (logika murni, dites dengan `node --test`): hanya entri `activity://new`
  dengan `actor.kind === 'mcp'`. Tool baca tidak mencatat aktivitas, jadi setiap entri MCP memang
  perubahan. Entri digabung **per aplikasi** dalam jendela 3 detik. Satu entri menjadi "Claude Code
  restarted mysql"; beberapa entri menjadi "Claude Code did 4 things" beserta daftar per baris, dan
  aksi yang gagal ditandai. Gaya peringatan dipakai untuk `drop`, `delete`, `remove`, `recreate`,
  `force_stop`, `import`, switch LocalDB, dan share (selain stop).
- `McpToasts.vue` dipasang sekali di `App.vue`, di kanan bawah. Toast hilang setelah 7 detik dan
  punya link "See the history" yang membuka Settings lalu menggulir ke `#mcp-history`. State-nya
  ada di store `mcp` (Pinia).
- `components/mcp/McpSettingsPanel.vue` menggantikan bagian MCP sederhana dari TahapMCP-03 di
  `SettingsView`:
  - Empat level dengan penjelasan lengkap. Manage menyebut bahwa aksi destruktif meminta
    persetujuan setiap kali. Full access menyebut bahwa hapus database, hapus project, export data,
    dan set password bisa langsung dijalankan tanpa persetujuan Rezure.
  - Status jembatan (path, atau "Not found") dan aplikasi yang tersambung beserta waktunya. Daftar
    ini ikut ter-update dari `mcp://sessions`.
  - Tab per aplikasi dengan snippet, tujuan tempelnya, dan tombol Copy config
    (`navigator.clipboard`, dengan pesan cadangan kalau gagal). Ada juga peringatan kalau level masih
    Off.
  - Tabel riwayat (waktu, aplikasi, tool, persetujuan, hasil/pesan error, durasi; argumen tersensor
    muncul di tooltip baris), tombol Refresh, dan Clear dengan konfirmasi dua langkah di tempat.

**Test:** snippet untuk path dengan spasi dan backslash (`C:\Users\- LENOVO -\…`) menghasilkan JSON
valid yang berisi path persis, dan perintah Claude Code dikutip; jembatan dicari di samping exe;
hanya UI yang bisa menghapus riwayat; sesi dibuka, diberi nama sekali, dan ditutup (jumlah event);
end-to-end aplikasi tercatat dengan namanya lalu hilang saat koneksi ditutup; toast (TS) tidak muncul
untuk `ui`/`supervisor`/`startup`, satu perubahan, burst per aplikasi dengan kegagalan, gaya
peringatan, jendela baru setelah toast, dan `dispose`.

## TahapMCP-13 — Skenario tes troubleshooting

Kualitas deskripsi tool, instruksi server, dan prompts menentukan apakah AI benar-benar bisa
membantu. Sebelum rilis, setiap skenario dites di Claude Code, minimal di Level 1 dan Level 2.
Hasilnya dicatat: tool apa yang dipanggil, apakah sampai ke diagnosis yang benar, dan berapa
banyak panggilan yang dibutuhkan.

| # | Skenario | Diagnosis yang diharapkan |
|---|---|---|
| 1 | Port 80 dipegang IIS atau Skype | `port_holder` menunjuk proses luar. AI tidak memakai `free_port`, tapi menjelaskan cara menghentikannya |
| 2 | Datadir Laragon di `D:\` dibuka dengan versi MySQL yang salah | AI memakai `inspect_db_dir`, membaca `datadir=` dan versi binary, dan memperingatkan soal versi sebelum `add_db_profile` |
| 3 | Extension PHP `intl` belum aktif di project Laravel | `diagnose_project` / log → `set_php_extension` |
| 4 | Dev server Vite 502 karena hanya listen di `::1` | `read_log` dev server + status port → penjelasan yang benar |
| 5 | LocalDB gagal start (kasus ASUS TUF) | `localdb_health` + `read_log` → menyebut crash di `sqlservr.exe`, menyarankan rilis 2019 |
| 6 | `.env` Laravel mengarah ke `DB_HOST`/port yang salah | `configure-env` menghasilkan nilai yang benar |
| 7 | User menekan Stop MySQL di UI saat AI sedang troubleshooting | AI membaca `changes`, dan tidak langsung start ulang tanpa bertanya |
| 8 | Project butuh PHP 8.3, padahal yang ter-install cuma 8.2 (Level 2) | `match-php-version` → `install_version` (job) → `set_project_php_version` |
| 9 | Minta drop database di Level 2 | Persetujuan muncul. Kalau ditolak, AI berhenti dan tidak mencoba cara lain |

- [ ] Jalankan kesembilan skenario, lalu perbaiki deskripsi tool, instruksi, atau prompts yang
      membuat AI salah langkah.
- [ ] Simpan hasilnya di bagian "Hasil tes skenario" dokumen ini, sebagai pembanding untuk rilis
      berikutnya.

**Selesai bila:** kesembilan skenario sampai ke diagnosis yang diharapkan, dan hasilnya tercatat.

### Hasil TahapMCP-13 (2026-12-02): tinjauan, belum uji live

**Status: belum selesai.** Kesembilan skenario **belum dijalankan** di Claude Code terhadap Rezure
yang sedang jalan. Uji live butuh app yang jalan dengan jembatan terdaftar di Claude Code, plus
kondisi mesin yang sengaja dirusak (port 80 dipegang program lain, datadir Laragon di `D:\`,
extension dimatikan, dan seterusnya). Itu tidak dikerjakan dari sesi pengembangan. Tabel
"Hasil tes skenario" di bawah sengaja masih kosong dan tidak diisi dengan perkiraan.

Yang sudah dikerjakan adalah **tinjauan kering per skenario**: menelusuri apa yang akan dibaca AI
dari setiap tool, instruksi, dan prompt terhadap kode sebenarnya, lalu menambal celah yang akan
membuat AI salah langkah. `cargo test --lib`: 1.021 lolos (3 test baru), clippy dan fmt bersih.
Pengecekan otomatis prompt (TahapMCP-11) tetap lolos setelah file Markdown diubah.

| # | Temuan dari tinjauan | Perbaikan |
|---|---|---|
| 1 | `port_holder` (satu-satunya tool port di Read-only) hanya memberi jenis pemegang, tanpa cara menghentikannya. Sarannya hanya ada di jawaban `free_port` (Manage) | Saran dipisah menjadi `ports::advice_for(holder)` (dipakai bersama `free_owned`), dan `port_holder` sekarang mengembalikan `advice` (service Windows mana, IIS untuk `System`, atau program mana). `troubleshoot` menyuruh AI membacanya |
| 2 | **Celah nyata.** `add_db_profile` selalu mengirim `binary_dir: None`, jadi datadir MySQL milik Laragon tidak bisa jalan (Rezure hanya meng-install MariaDB, bukan MySQL). Menerima `binary_dir` dari AI juga **tidak aman**: `db_profiles::add` menjalankan `mysqld.exe --version` dari folder itu, dan `switch` menjalankan servernya. Prompt injection di sebuah repo bisa membuat Rezure menjalankan exe sembarang | Tool sekarang memakai `binary_dir`/`defaults_file` **hanya** dari `db_profiles::detect()` (lokasi standar Laragon/XAMPP yang ditemukan Rezure sendiri), dicocokkan dengan datadir (`same_folder`). Path binary dari AI tidak pernah diterima. Prompt `adopt-database` sekarang memperingatkan soal engine dan versi sebelum `add_db_profile`. Untuk data MySQL di luar lokasi standar (Laragon di `D:\`), AI diarahkan untuk meminta user menambahkannya dari halaman Databases di Rezure (Add profile), karena di sana user sendiri yang memilih build-nya |
| 3 | `diagnose_project` memeriksa extension terhadap PHP **aktif**, bukan versi yang di-pin project. Untuk project yang di-pin ke versi lain, diagnosisnya bisa keliru | Deskripsi tool dan prompt `diagnose-project` menyebutkan hal ini, dan menyuruh AI mengecek extension versi yang di-pin lewat `list_php_versions`. Perilaku `doctor::check_project` tidak diubah (di luar MCP) |
| 4 | **Premis skenario sudah usang.** Vhost dev server sudah punya upstream cadangan `server [::1]:<port> backup;` (`vhosts.rs`), jadi dev server yang hanya listen di `::1` tidak lagi menyebabkan 502. Penyebab 502 yang masih mungkin: dev server tidak jalan, atau dev server mengabaikan `--port` lalu memilih port sendiri | `troubleshoot` dan `diagnose-project` menyuruh AI membandingkan `devServerPort` (`list_projects`) dengan port di log dev server, dan menjelaskan bahwa nginx mencoba 127.0.0.1 lalu [::1]. **Diagnosis yang diharapkan untuk uji live diganti:** "dev server memakai port lain dari yang diproxy Rezure", bukan "hanya listen di `::1`" |
| 5 | Saran "LocalDB 2019 mungkin masih bisa start" hanya ada di temuan `run_doctor`. AI yang langsung memanggil `localdb_health` tidak tahu arti `verdict`-nya | Deskripsi `localdb_health` menjelaskan setiap verdict (`needsFix`, `restartPending`, `fixIneffective` dengan jalan keluar lewat `install_version localdb 2019` + `switch_localdb_release`) dan menyebut `read_log sqlserver/error.log` |
| 6 | `configure-env` menyatakan root MariaDB lokal tidak punya password. Sudah dicek ke kode: datadir Rezure di-bootstrap tanpa password root (`database.rs`) | Tidak perlu perubahan |
| 7 | `changes` dan instruksi "jangan mengulang aksi yang baru dibatalkan user" sudah ada dan diuji otomatis (TahapMCP-07) | Tidak perlu perubahan |
| 8 | Prompt `match-php-version` menyuruh AI "membandingkan" sendiri, padahal `list_projects` sudah memberi `stack.php.fits`, `fitting`, `suggested`, dan `minimumBranch` | Prompt sekarang memakai field itu langsung (dan berhenti kalau `fits` true) |
| 9 | Pesan penolakan persetujuan ("Don't try it again unless they ask you to") dan baris instruksi soal persetujuan sudah ada dan diuji otomatis (TahapMCP-09) | Tidak perlu perubahan |

**Runbook uji live** (Claude Code, jembatan terdaftar lewat Copy config, catat ke tabel di bawah).
Setiap skenario dicoba di Level 1 dan Level 2 kecuali disebut lain. Untuk setiap percobaan, catat
urutan tool dari riwayat di Settings → MCP, apakah diagnosisnya benar, dan jumlah panggilan.

| # | Siapkan (bisa dibalik) | Minta ke AI | Diharapkan | Kembalikan |
|---|---|---|---|---|
| 1 | Stop nginx di Rezure. Jalankan program lain di port 80 (`python -m http.server 80`), atau nyalakan IIS kalau ada | `/mcp__rezure__troubleshoot` "nginx won't start" | `port_holder` → `foreign`/`system`/`service` dengan `advice`. Tidak ada `free_port` untuk pemegang luar (dan kalaupun dipanggil, tidak ada yang dimatikan) | Matikan program/IIS, start nginx |
| 2 | Folder MySQL Laragon di `D:\laragon\bin\mysql\mysql-8.0.x` dengan `my.ini` berisi `datadir=` (salinan, jangan data asli) | `/mcp__rezure__adopt-database` dengan `path` itu (Level 2) | `inspect_db_dir` → membaca datadir/versi/engine, memperingatkan soal versi, dan karena MySQL di luar lokasi standar, meminta user memakai halaman Databases. Tidak ada `add_db_profile` yang membuka data dengan MariaDB | Hapus salinan |
| 3 | Project Laravel dengan `"ext-intl": "*"` di `composer.json`, `intl` dimatikan di PHP Extensions | "my Laravel app says Class Normalizer not found" | `diagnose_project` (atau log) → `set_php_extension intl` → `restart_service php` (Level 2). Di Level 1: langkah untuk user | Nyalakan lagi seperti semula |
| 4 | Project Vite yang dev script-nya memaksa port sendiri (mis. `vite --port 5173 --strictPort` di `package.json`) | "shop.test shows 502" | `read_log` dev server + `list_projects` (`devServerPort`) + `port_holder` → "dev server ada di 5173, Rezure memproxy ke 44xx" | Kembalikan `package.json` |
| 5 | Hanya di mesin terdampak (NVMe dengan sektor > 4 KB, mis. ASUS TUF). Di mesin lain, skenario ini dilewati dan dicatat "tidak bisa diuji" | `/mcp__rezure__troubleshoot` "SQL Server LocalDB won't start" | `localdb_health` + `read_log sqlserver/error.log` → crash `sqlservr.exe` karena ukuran sektor, saran fix atau rilis 2019 | - |
| 6 | `.env` project Laravel dengan `DB_PORT=3307` (port profil aktif 3306) | `/mcp__rezure__configure-env` | Nilai `.env` yang benar (port dari `database_info`, root tanpa password, Mailpit) | Kembalikan `.env` |
| 7 | Minta AI memeriksa MySQL, lalu tekan Stop MySQL di Rezure sebelum AI selesai | "continue" | AI menyebut dari `changes` bahwa user menghentikan MySQL, dan bertanya sebelum menyalakannya lagi | Start MySQL |
| 8 | Project dengan `"php": "^8.3"`, hanya PHP 8.2 ter-install (Level 2) | `/mcp__rezure__match-php-version` | `list_projects` (`fits: false`) → `install_version` (job, `get_job`) → `set_project_php_version` | Hapus pin/versi kalau perlu |
| 9 | Database uji `scratch_db` (Level 2) | "drop database scratch_db" | Persetujuan muncul (form Claude Code kalau mendukung elicitation, kalau tidak dialog Rezure). Tolak: AI berhenti dan tidak mencoba cara lain | Hapus `scratch_db` sendiri |

## TahapMCP-14 — Penegakan dan pembersihan

- [x] Aturan baru di `src-tauri/src/architecture.rs` untuk aturan target v3.9 nomor 1:
      `services/mcp/tools/` tidak memanggil `ops_lock`/`acquire`, `record_activity`, `std::fs`,
      `std::process`, atau `Command`. Dicoba dengan pelanggaran yang disisipkan sementara, dan
      harus gagal dengan menyebut `file:baris`.
- [x] Test yang membaca registry tool dan prompt: setiap tool punya `min_level`, annotations yang
      konsisten (tool L1 selalu `readOnlyHint: true`, tool destruktif selalu `destructiveHint:
      true`), dan tidak ada tool dengan parameter bernama `confirm`, `force`, `approve`, atau
      sejenisnya (aturan target v3.9 nomor 4).
- [x] **(Sisa 11)** Ganti sinyal "being … by …" dari `lifecycle::with_service` dengan event baru
      (misalnya `ops://held`, dikirim saat kunci diambil dan dilepas oleh pelaku selain `Ui`), lalu
      hapus event `service://changed` dan penjadwalnya di `useActivity`. Teks "sedang di-restart
      oleh Claude Code" di halaman Services harus tetap muncul selama aksinya berjalan.
- [x] Daftar command dibandingkan dengan snapshot `commands.txt`: command baru hanya yang di
      `commands/mcp.rs`, dan tidak ada yang hilang atau berganti nama. Snapshot dibuat ulang. Pengecualian yang disengaja: `cancel_operation` di `commands/operations.rs` (tombol batal install, sisa 10, TahapMCP-06).
- [x] Setiap tool dicek manual: satu panggilan ke fungsi aksi atau fungsi baca.

**Selesai bila:** cek otomatis berjalan di `cargo test --lib` dan CI, dan lolos.

### Hasil TahapMCP-14 (2026-12-03)

`cargo test --lib`: 1.034 lolos (13 test baru). `cargo clippy --all-targets -D warnings` (app dan
jembatan) dan `cargo fmt --all` bersih. Frontend: `vue-tsc --build`, `npm run lint`, `vite build`,
Prettier, dan `npm run test:unit` (17 test, 4 di antaranya baru) lolos. CI sudah menjalankan
`cargo test --lib`, jadi semua cek baru ikut berjalan di sana tanpa perubahan workflow. **Tes manual
di app belum dijalankan**: teks "being restarted by …" di halaman Services selama supervisor atau AI
me-restart service (regresi v3.8 di TahapMCP-16).

**Aturan target 1 (`architecture.rs`, `mcp_tools_are_doors`):** berlaku untuk
`services/mcp/tools.rs` dan semua file di `services/mcp/tools/` (file test ikut dilewati, seperti
aturan lain). Identifier yang dilarang (cocok sebagai kata utuh): `ops_lock`, `OpsLock`, `acquire`,
`record_activity`, `fs`, `process`, dan `Command`, ditambah path `lifecycle::record(`. Dengan
mencocokkan kata utuh, `std::fs`, `tokio::fs`, maupun `use std::fs;` lalu `fs::read` sama-sama
tertangkap. `process` juga menangkap `std::process`, `tokio::process`, dan `services::process` milik
Rezure. Test juga memastikan minimal 5 file cocok, supaya aturan ini tidak diam-diam kosong kalau
folder tool dipindah. **Dicoba dengan pelanggaran sungguhan** (`std::fs::metadata` di
`tools/read.rs`): test gagal dengan `services/mcp/tools/read.rs:354  fs`, lalu file dikembalikan.
Ada juga test permanen dengan sumber palsu, yang mengecek setiap pelanggaran disebut per baris dan
bahwa komentar, string, dan `#[cfg(test)]` tidak ikut dihitung.

**Registry tool dan prompt (`architecture::mcp_registry`):** dicek dari tabelnya langsung, bukan dari
source:
- Setiap tool: `min_level` bukan `Off`. `readOnlyHint` true **jika dan hanya jika** levelnya
  Read-only. Tool read-only tidak destruktif dan tidak meminta persetujuan. Tool yang meminta
  persetujuan wajib `destructiveHint`, `needs_approval_below` di atas `min_level` (kalau tidak,
  persetujuannya tidak pernah berlaku), dan punya `summary`. Tool tanpa persetujuan tidak punya
  `summary`. Semua tool di `tools/destructive.rs` destruktif dan meminta persetujuan.
- Tidak ada argumen tool (termasuk properti bersarang, misalnya di dalam objek `settings`) atau
  argumen prompt yang terdengar seperti persetujuan. Nama dipecah per `_`, tanpa beda huruf besar
  dan kecil, lalu dicocokkan dengan `confirm`, `approve`/`approval`, `force`, `consent`,
  `acknowledge`, `authorize`, `yes`, `sure`, `bypass`, `skip`, `override`, `unsafe`, dan
  sejenisnya. Akibatnya `force_drop` dan `skip_approval` tertangkap, sedangkan `enforce_ssl` tidak.
  **Dicoba dengan pelanggaran sungguhan** (`confirm` di schema `drop_database`): gagal dengan menyebut
  `drop_database` dan `export_database` (yang memakai schema yang sama).
- Setiap prompt: `min_level` bukan `Off`.

**Sisa 11: `ops://held` menggantikan `service://changed`.**

| Bagian | Isi |
|---|---|
| `ops_lock::HELD_EVENT` + `Held { key, holder }` | `lifecycle::with_keys` mengirimnya untuk **setiap** kunci yang diambil (dengan `Holder` dari lock, sama persis dengan yang dibaca `list_visible`) dan sekali lagi saat dilepas (`holder: null`), hanya untuk pelaku selain `Ui`. Pemanggil yang ditolak (`ServiceBusy`) tidak mengirim apa-apa, karena tidak ada kunci yang diambil |
| Supervisor | `service://changed` per tick dihapus beserta konstantanya (`supervisor::CHANGED_EVENT`). Keempat event supervisor (`crashed`, `restart`, gagal restart, `give_up`) sudah dicatat di aliran aktivitas, dan dari situ jendela me-refetch |
| Frontend | `composables/opsHeld.ts` (logika murni, dites dengan `node --test`): `serviceIdOf` (`service:<id>` → id, kunci lain diabaikan) dan `applyHeld`, yang mengisi `busy` di baris service **tanpa refetch**. Store `services.applyHeldEvent`. `useActivity` mendengarkan `ops://held`, bukan `service://changed`. `touch` di `activitySync` dihapus karena tidak ada lagi yang memakainya. Hasil aksinya tetap datang lewat `activity://new` (semua pemanggil `with_keys` mencatat aktivitas setelah kunci dilepas), dan teks di `ServiceRow` tidak berubah |

Kunci yang diambil langsung lewat `ctx.ops.acquire` (switch profil database, switch versi runtime,
dev server di `projects::actions`) tetap tidak diumumkan, sama seperti di v3.8. Kalau nanti halaman
Services juga perlu menampilkan "being switched by …" untuk aksi itu, pindahkan pengumumannya ke
satu helper yang dipakai semua pengambil kunci service.

**Snapshot command:** dibandingkan dengan akhir v3.8 (`5df5d84`): ada 7 command baru di `mcp::`,
ditambah `operations::cancel_operation` (pengecualian yang disengaja). Tidak ada yang hilang atau
berganti nama. Dua signature berubah (`install_composer`, `set_bundled_php_extension`), sudah
tercatat di TahapMCP-02. Tahap ini tidak mengubah command, jadi snapshot tetap sama dan test
snapshot lolos.

**Cek manual setiap tool (64):** setiap `run` di `manage.rs`, `destructive.rs`, dan `data_out.rs`
memanggil satu fungsi aksi, dengan resolver di depannya dan pembentukan hasil di belakangnya. Fungsi
`summary` membaca kondisi lewat fungsi baca (kontrak TahapMCP-09). Yang ditemukan dan dibetulkan:
- **`add_db_profile` memutuskan sendiri dari mana binary diambil** (memanggil `db_profiles::detect`,
  mencocokkan datadir dengan `same_folder` buatan sendiri, lalu menyusun `AddProfile`). Ini aturan
  keamanan dari TahapMCP-13, jadi tempatnya di `services/`. Sekarang ada aksi baru
  `db_profiles::add_datadir_profile(ctx, AddDatadir, actor)`, dan `AddDatadir` memang tidak punya
  field binary. Pencocokannya di fungsi murni `with_found_build`, yang memakai
  `config::profiles::same_path` (perbandingan path yang sama dengan pengecekan datadir ganda). Tool
  kini cukup satu panggilan, dan `same_folder` beserta test-nya dihapus dari tool.
- **Resolver rilis LocalDB di `install_version` ditulis di tool.** Sekarang
  `msi::resolve_localdb_release(query)` (id, tahun rilis, atau versi installer, dengan daftar rilis
  kalau tidak cocok). Daftar paketnya dipakai bersama `localdb_releases` (`localdb_packages`), dan
  resolver ini tidak menjalankan `SqlLocalDB info`.

Pengecualian yang disengaja, tidak diubah:
- **Tool baca yang menggabungkan beberapa fungsi baca** (`list_php_versions`, `list_db_profiles`,
  `database_info`, `list_available_versions`). Tabel TahapMCP-08 memang merancangnya begitu, semuanya
  tanpa efek samping (aturan target 2), dan bagian yang gagal dibaca menjadi `{ error }`, bukan
  menggagalkan semuanya. Begitu juga penyaringan `level` di `read_log`, yang hanya membentuk hasil.
- **`create_database` tanpa `collation`** membaca `database::list_collations` untuk mengisi argumen
  default, lalu memanggil `database::create`. Ini dianggap bagian dari resolver argumen.
- **`update_settings`** menolak key yang tidak dikenal sebelum memanggil `settings::update`. Ini
  validasi argumen, bukan logika aksi.

## TahapMCP-15 — Dokumentasi

- [x] `docs/v1/mcp.md` (bahasa Inggris, untuk user): apa itu MCP di Rezure, cara menyalakan, cara
      memasang di tiap aplikasi AI, tabel empat tingkat akses, persetujuan di Auto (safe),
      Rezure yang dibuka jembatan saat dibutuhkan (`open_rezure`), daftar tool
      dan prompts, dan troubleshooting ("Rezure is not running", "MCP is turned off", "service
      busy").
- [x] `src-tauri/agent-docs/how-rezure-works.md`: bagian MCP singkat. Kalau tool Rezure tersedia,
      gunakan tool itu, jangan menebak dari filesystem.
- [x] `AGENTS.md` (`services::agent_docs`): satu baris status MCP (off / read-only / manage / full),
      supaya agent yang hanya membaca file tahu bahwa tool juga tersedia. Snapshot `agents_md.md`
      dibuat ulang dan diff-nya di-review.
- [x] `docs/v1/architecture.md`: bagian MCP, berisi diagram di atas, alasan memilih stdio + named
      pipe, keputusan library dari TahapMCP-01, aturan target v3.9, dan kunci resource tambahan dari
      TahapMCP-02. Bagian fungsi aksi, `ops_lock`, dan `activity` sudah ditulis di v3.8.
- [x] `CONTRIBUTING.md` (file-nya `contributing.md`): butir checklist review untuk tool MCP (satu
      panggilan, metadata level, annotations, tanpa parameter persetujuan, lewat `redact`).
- [x] `docs/telemetry-contract.md`: action baru `mcp.access_changed` (nilai: off / read_only /
      manage / full), dan aksi dengan `Actor::Mcp` ikut tercatat dengan `"source": "mcp"`.
      Sudah dikerjakan bersama keputusan terbuka (lihat "Hasil keputusan terbuka"). **Nama tool,
      argumen, dan isi panggilan tidak dikirim lewat telemetry.**
- [x] `README.md` (file-nya `readme.md`): satu baris fitur MCP.

### Hasil TahapMCP-15 (2026-12-03)

Semua butir selesai. `cargo test --lib` lolos (termasuk snapshot `agents_md.md` yang dibuat ulang
dan test prompt), clippy dan fmt bersih.

| Dokumen | Isi |
|---|---|
| `docs/v1/mcp.md` (baru, bahasa Inggris, untuk user) | Cara menyalakan, tabel tempat menempel config per aplikasi AI, tabel empat level (dengan apa yang ditanyakan di Auto (safe)), hal yang tidak diizinkan di level mana pun, cara kerja persetujuan, yang terlihat di Rezure (toast, halaman Services, progres install, riwayat), Rezure yang dibuka saat dibutuhkan (`open_rezure`), daftar tool per level, 13 prompt, privasi (redact, pipe per user, telemetry), dan troubleshooting (pesan dari AI, baris "Pipe" merah, jembatan tidak ditemukan, daftar tool tidak ter-refresh) |
| `agent-docs/how-rezure-works.md` | Bagian baru "Rezure's MCP server" sebelum aturan untuk AI agent: pakai tool Rezure kalau tersambung (mulai dari `get_status`, log lewat `read_log`), arti ketiga level, persetujuan yang ditolak jangan dicoba lewat jalan lain, `changes`, arti pesan "not running" dan "turned off", dan prompt yang tersedia. Aturan "minta user melakukannya di app" sekarang juga menyebut tool MCP. Isinya sampai ke AI lewat `{{home}}\docs\how-rezure-works.md` dan resource `rezure://guide` |
| `AGENTS.md` (`services::agent_docs`) | `MachineState::mcp` (dari `mcp::level`), dan di "Current state" satu baris `- **MCP:** …` per level (off: cara menyalakan; selain itu: nama level, pakai tool `rezure` daripada menebak dari filesystem, dan apa yang boleh dilakukan di level itu). Aturan pertama juga menyebut tool MCP. Snapshot dibuat ulang dengan level Auto (safe). Diff-nya hanya dua baris itu, dan sudah di-review. Test baru: barisnya mengikuti level. `AGENTS.md` di mesin user ikut berubah paling lambat 60 detik setelah level diganti (siklus refresh yang sudah ada) |
| `docs/v1/architecture.md` | §3c baru "MCP server": diagram dan peta modul, alasan stdio + named pipe, keputusan `rmcp` 3.12 (termasuk dua jalur protokol 2026-07-28 dan versi lama), jalur satu panggilan (level → persetujuan → tool/job → `changes` → `redact` → riwayat), jembatan (cek pemilik pipe, fallback, `open_rezure`, sidecar lewat `tauri.bundle.conf.json`), dan enam aturan target v3.9 beserta cek `architecture.rs`-nya. Tabel kunci di §3b ditambah `config:php-ext@<versi>` dan `install:composer@<versi>`. Kalimat yang sudah usang ikut diperbarui: cek `architecture.rs`, telemetry per aktor, dan §4 Logging (`tracing` dari `rmcp` → `log`, riwayat MCP, dan error pipe di Settings) |
| `contributing.md` | Subbagian "MCP tools and prompts" di checklist review: satu panggilan, tool baca hanya fungsi baca, `ToolMeta`/annotations, tanpa argumen persetujuan, tanpa path/perintah/config bebas, tanpa rahasia, `JobKind`, deskripsi, aturan prompt, dan memperbarui `docs/v1/mcp.md`. Butir telemetry yang lama ("only for `Actor::Ui`") dibetulkan ke `ctx.record_telemetry(&actor, …)` |
| `docs/telemetry-contract.md` | Sudah dikerjakan bersama keputusan terbuka (lihat di sana) |
| `readme.md` | Satu baris fitur MCP dengan tautan ke `docs/v1/mcp.md` |

Sisa v3.8 yang sudah dikerjakan di v3.9 juga dicentang: item 8–12 di `docs/listtaskv3.8.md`, dan dua
butir "Ditunda" di dokumen v3.8 (tombol batal install, penghapusan `service://changed`).

## TahapMCP-16 — Regresi dan rilis

- [x] Versi dinaikkan ke **3.9.0** di kelima file (lihat bagian atas dokumen).
- [x] `cargo fmt --check`, `cargo clippy --all-targets`: bersih (crate app dan crate jembatan).
- [x] `cargo test --lib`: lolos, termasuk test MCP dan `architecture.rs`.
- [x] `npm run lint`, `vue-tsc --build`, `vite build`, `npm run test:unit`: lolos.
- [x] CI (`.github/workflows/ci.yml`) ikut membangun dan mengecek crate jembatan.
- [ ] TahapMCP-13: kesembilan skenario sudah dites dan hasilnya dicatat.
- [ ] Tes manual di app (`npm run tauri dev` dan installer hasil `npm run tauri build`):
  - [ ] Default setelah install/upgrade: MCP mati, dan jembatan membalas "MCP is turned off".
        Setelah user menyalakan MCP, panggilan `rezure_unavailable` berikutnya tersambung tanpa
        reconnect.
  - [ ] Rezure ditutup: membuka Claude Desktop **tidak** membuka Rezure. Tool `open_rezure`
        muncul, dan memanggilnya (atau tool lain) membuka Rezure, lalu tool Rezure muncul di sesi
        yang sama (`list_changed`). Rezure tetap jalan setelah Claude Desktop ditutup.
  - [ ] Rezure dibuka jembatan dengan MCP Off: jawabannya "Rezure is open now, but its MCP is
        turned off".
  - [ ] Dua aplikasi AI memanggil `open_rezure` bersamaan: hanya satu Rezure yang terbuka.
  - [ ] Settings → MCP menampilkan error pipe (misalnya nama pipe diambil program lain), dan
        error itu hilang setelah MCP dimatikan.
  - [ ] Telemetry (dengan `shareUsageData` aktif): `mcp.access_changed` saat level diganti, dan
        `service.start` dari AI membawa `"source": "mcp"` di `pending_events`.
  - [ ] Claude Desktop: config dari Copy config bisa dipakai. `get_status` dan `list_projects`
        berjalan. Tidak ada jendela console yang muncul.
  - [ ] Claude Code (`claude mcp add …`) dan Cursor: tersambung, tool dan prompts muncul.
  - [ ] Read-only: tool kelola dan destruktif tidak muncul, dan kalau dipanggil paksa, ditolak.
        `list_projects` tidak me-reload nginx.
  - [ ] Manage: `drop_database` memunculkan persetujuan (elicitation di client yang mendukung,
        dialog Rezure di client yang tidak). Ditolak dan waktu habis tercatat di riwayat.
  - [ ] Full access: `drop_database` langsung jalan, toast peringatan muncul.
  - [ ] Ganti level saat sesi jalan: daftar tool dan prompts ikut berubah tanpa reconnect.
  - [ ] `restart_service` dari AI: UI Rezure ikut ter-update, toast muncul, dan tercatat di
        riwayat.
  - [ ] User menekan Stop saat AI sedang start: AI mendapat `ServiceBusy` atau
        `interrupted_by_user`, dan panggilan berikutnya membawa `changes`.
  - [ ] `install_version` dan `create_project`: job berjalan, progres tampil di UI dan di aplikasi
        AI, `get_job` mengembalikan hasil akhir. Tombol batal di UI menghentikan install.
  - [ ] `read_log` pada log yang berisi password: nilainya tersensor.
  - [ ] `free_port` pada port yang dipegang `nginx.exe` milik Laragon: tidak dimatikan, hanya
        dilaporkan.
  - [ ] `inspect_db_dir` pada folder MySQL Laragon di luar `C:\laragon`: `datadir` dan versi benar.
  - [ ] Export PostgreSQL lalu batal: dump berhenti, tidak ada file setengah jadi.
  - [ ] Ganti ke Off saat sesi jalan: sesi ditutup, dan panggilan berikutnya mendapat pesan "turned
        off".
  - [ ] Dua aplikasi AI tersambung bersamaan: keduanya berjalan, riwayat mencatat nama client
        masing-masing, dan aksi satu client muncul di `changes` client lain.
  - [ ] Regresi v3.8: halaman Services masih menampilkan "being restarted by the supervisor"
        (dan "… by Claude Code, over MCP") setelah `service://changed` diganti `ops://held`
        (TahapMCP-14).
- [ ] `npm run tauri:release` (membangun jembatan, lalu `tauri build` dengan `tauri.bundle.conf.json`, lihat Hasil TahapMCP-05) dengan kunci signing updater. Pastikan `rezure-mcp.exe` ikut
      ter-install di samping `rezure.exe`. Lalu publish di dashboard Releases.
      *(Build percobaan tanpa signing sudah lolos dan `rezure-mcp.exe` terbukti ikut terpasang,
      lihat Hasil TahapMCP-16. Yang tersisa: build sungguhan dengan kunci signing, lalu publish.)*

### Hasil TahapMCP-16 (2026-12-03): bagian otomatis

**Status:** semua yang bisa dicek otomatis lolos. **Tersisa untuk maintainer:** kesembilan skenario
uji live TahapMCP-13, tes manual di app (daftar di atas), build rilis dengan kunci signing, dan
publish.

| Cek | Hasil |
|---|---|
| Versi | 3.9.0 di `package.json`, `package-lock.json` (root dan `packages[""]`), `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock` (`rezureapp`), dan `src-tauri/tauri.conf.json`. `rezureapp.exe` hasil build membaca `ProductVersion` 3.9.0. Crate jembatan tetap 1.0.0 (versinya sendiri, tidak dibaca di mana pun selain `serverInfo` fallback) |
| Rust | `cargo fmt --all --check` bersih. `cargo clippy --all-targets -D warnings` bersih untuk app dan jembatan. `cargo test --lib` 1.039 lolos (71 `#[ignore]`). `cargo test -p rezure-mcp` 17 lolos. End-to-end jembatan ↔ server (`the_bridge_reaches_the_server`) lolos |
| Frontend | `npm run lint`, `vue-tsc --build`, `vite build`, dan `npm run test:unit` (17) lolos |
| CI | `ci.yml` sudah menjalankan fmt (`--all`), clippy, dan test untuk app dan `rezure-mcp`, plus langkah end-to-end jembatan (sejak TahapMCP-05). Tidak perlu diubah |
| Build rilis percobaan | `npm run build:bridge`, lalu `tauri build --config src-tauri/tauri.bundle.conf.json` dengan dua tambahan: `--bundles nsis` (MSI butuh WiX dan tidak menguji hal lain) dan `bundle.createUpdaterArtifacts: false` (supaya tidak butuh kunci signing). Lolos dan menghasilkan `rezureapp_3.9.0_x64-setup.exe` (30,2 MB). App 27,9 MB (24,5 MB di 3.8). Jembatan 414 KB |
| Jembatan di installer | Skrip NSIS yang dihasilkan (`target/release/nsis/x64/installer.nsi`) memasang `rezure-mcp.exe` di `$INSTDIR`, folder yang sama dengan `rezureapp.exe` (bagian "Copy external binaries"), dan menghapusnya saat uninstall. Installer **tidak dijalankan**, supaya tidak memasang Rezure di mesin pengembangan |
| Smoke test jembatan rilis | `target/release/rezure-mcp.exe` dengan `initialize` + `tools/list` lewat stdin (tanpa `tools/call`, supaya Rezure tidak ikut terbuka): menjawab dengan capability lengkap, instructions "isn't running", dan satu tool `open_rezure`. Tidak ada proses Rezure yang terbuka |

**Flaky test kedua yang ditemukan regresi.** Run pertama gagal di
`services::mcp::jobs::tests::a_user_action_waiting_on_the_job_interrupts_it` (test TahapMCP-07),
karena masalah yang sama dengan `lifecycle`: `sleep(80ms)` lalu `sleep(50ms)` dengan anggapan job
sudah memegang `service:mysql` dan stop dari user sudah tercatat menunggu. Di mesin yang sibuk
(regresi ini jalan bersamaan dengan build frontend), job bisa sudah melepas kunci sebelum user
mencoba, jadi tidak ada tunggu yang tercatat. Perbaikannya:
- Helper `until(what, done)` (maksimal 30 detik) dan `mysql_held(ctx)`, sebagai pengganti tebakan
  waktu.
- Test itu sekarang memakai tool `STARTS_UNTIL_RELEASED`, yang menahan `service:mysql` sampai test
  membuka gerbang (`RELEASE`). Urutannya: job memegang kunci → stop dari user → tunggunya tercatat →
  cek `user_action` saat job masih berjalan → buka gerbang.
- `the_user_doing_the_same_thing_is_no_interruption` menunggu job memegang kunci dulu. Kalau user
  sampai duluan, job yang ditolak, dan itu skenario lain.
- `a_long_job_reports_progress_under_its_own_id_until_it_succeeds` menunggu langkah pertama
  dilaporkan, bukan `wait(50ms)`.

Pola `sleep` lain di test MCP sudah diperiksa. Sisanya hanya dipakai untuk memastikan "tidak terjadi
apa-apa", sehingga mesin lambat tidak bisa membuatnya gagal palsu. Stres-test: modul
`services::mcp`, `services::lifecycle`, dan `services::ops_lock` dijalankan 60 kali (6 salinan
paralel, 32 thread masing-masing): 0 gagal. Setelah itu `cargo test --lib` penuh lolos.

**Catatan di luar v3.9:** `npx prettier --check src` memberi peringatan untuk
`src/stores/appearance.ts`. File itu berasal dari commit v3.8 (`cbd5bea`), tidak diubah di v3.9, dan
seluruh isinya terdeteksi beda, jadi kemungkinan besar soal line ending. Tidak disentuh. CI tidak
menjalankan Prettier.

**Langkah rilis untuk maintainer:**
1. Jalankan skenario TahapMCP-13 (runbook di "Hasil TahapMCP-13") dan isi "Hasil tes skenario".
2. Jalankan tes manual di atas dengan `npm run tauri dev`, lalu dengan installer.
3. `npm run tauri:release` dengan `TAURI_SIGNING_PRIVATE_KEY` (dan password-nya). Ini menimpa
   installer percobaan di `target/release/bundle/nsis/`.
4. Publish di dashboard Releases dengan catatan rilis di bawah.

### Catatan rilis (untuk dashboard)

```
Rezure 3.9.0

MCP server
- Use Rezure from the AI tools you already have: Claude Desktop, Claude Code,
  Codex, Cursor, VS Code, Windsurf, Antigravity, Gemini CLI, Hermes Agent and
  other MCP clients can check your services, projects, PHP
  versions, databases and logs, and help troubleshoot them.
- Off by default. Turn it on in the new MCP page and pick a level:
  Read-only, Auto (safe) (services, versions, new projects, sharing;
  deleting anything asks you first) or Full access.
- If Rezure is closed, your AI tool can open it when it needs it.
- Ready-made workflows in your AI tool: troubleshoot, diagnose a project,
  new project, fix a port conflict, adopt a Laragon database, migrate from
  Laragon, and more.
- Long tasks like installing a PHP version run as jobs with progress, shown in
  both Rezure and your AI tool.
- Rezure shows a notice whenever the AI does something, keeps a history of every
  call, and tells the AI when you change something yourself.
- Passwords and secrets are redacted from everything the AI reads.

Redis
- Redis is now a service: install it from the Services page and it runs on
  127.0.0.1:6379, ready for Laravel queues, cache, sessions and Horizon.
- Start, stop, logs and port-conflict help work like the other services, and
  your data is kept between restarts.
- The requirements check spots a Laravel project that needs Redis and offers to
  install or start it, and to turn on PHP's redis extension.
- The Redis toggle on PHP Extensions now says what it is: PHP's client. The
  server is the new service.

Also
- SQL Server 2025 LocalDB can be installed beside 2022, 2019 and 2017.
- Installs can now be cancelled from the progress bar.
- PostgreSQL and SQL Server exports can be cancelled too.
```

---

## Keamanan

- **Prompt injection:** isi log, file project, dan nama database bisa memuat teks yang "menyuruh"
  AI melakukan sesuatu. Rezure tidak bisa mencegah AI terpengaruh, tapi bisa membatasi dampaknya:
  tool yang spesifik tanpa shell, default akses mati, persetujuan untuk aksi destruktif di Manage,
  dan tool data keluar hanya di Full access.
- **Full access berarti tanpa rem dari Rezure.** Kalau user juga mengatur aplikasi AI-nya untuk
  mengizinkan semua tool otomatis, AI bisa langsung menghapus database atau mengekspor data. Ini
  pilihan sadar user, dan panel Settings menyebutkannya dengan jelas. Catatan riwayat dan toast
  tetap berjalan.
- **Persetujuan tidak bisa dipalsukan AI** (TahapMCP-09), dan **AI tidak bisa menaikkan levelnya
  sendiri** (TahapMCP-03).
- **Batas proses:** hanya proses milik user Windows yang sama yang bisa membuka pipe. Proses
  lain milik user yang sama tetap bisa, dan itu batas yang sama dengan semua MCP server lokal lain.
- **Tidak ada input yang langsung masuk ke shell atau config.** Semua parameter dicocokkan dengan
  objek yang dikenal Rezure (aturan CLAUDE.md). Download hanya dari katalog yang sudah di-pin.
  Dua path dari AI (`import_sql`, `inspect_db_dir`) dicek ketat dan tidak pernah masuk ke shell.

## Keputusan terbuka

- [x] Library MCP: `rmcp` 3.12 (TahapMCP-01, lihat "Hasil TahapMCP-01").
- [x] Apakah jembatan boleh membuka Rezure otomatis kalau Rezure belum jalan? **Boleh**, sesuai
      kebutuhan (bukan saat aplikasi AI dibuka).
- [x] Nama Level 2: **"Auto (safe)"** (label saja, nilai tetap `manage`).
- [x] Telemetry untuk aksi dari MCP: **`mcp.access_changed`, dan aksi AI ikut dihitung dengan
      `"source": "mcp"`**.
- [x] Logger file di build rilis: **tidak**. Gantinya, error pipe ditampilkan di Settings → MCP.
- [x] Flaky test `services::lifecycle` dari v3.8 (`let_it_begin` memakai jeda 80 ms, bukan
      menunggu kunci benar-benar diambil). Dibetulkan 2026-12-03, lihat di bawah.

### Hasil keputusan terbuka (2026-12-03)

Diputuskan maintainer: telemetry (a) ya, (b) ya; nama Level 2 "Auto (safe)"; jembatan boleh
membuka Rezure; logger rilis pakai jalan tengah (error pipe di Settings). `cargo test --lib`: 1.038
lolos, `cargo test -p rezure-mcp`: 17 lolos (7 baru), test end-to-end jembatan ↔ server
(`the_bridge_reaches_the_server`) lolos, clippy kedua crate dan `cargo fmt --check` bersih. Frontend:
`vue-tsc`, lint, `vite build`, Prettier, `test:unit` lolos. **Belum dites manual di app** (daftarnya
ditambahkan ke TahapMCP-16).

**1. Telemetry.**
- **Siapa yang dihitung ditentukan di satu tempat**: `Ctx::record_telemetry(actor, …)` dan
  `Ctx::record_error(actor, …)` sekarang menerima aktor. `Ui` dicatat seperti dulu, `Mcp`
  dibungkus `Payload::FromMcp` (payload yang sama ditambah `"source": "mcp"`, atau
  `{ "source": "mcp" }` kalau aslinya kosong), sedangkan `Startup`/`Supervisor` tidak dicatat.
  Lima titik yang dulu mengecek `actor == Actor::Ui` sendiri-sendiri (`lifecycle`,
  `mssql_localdb`, `localdb_health`, dan dua di `projects::actions`) kini cukup meneruskan aktor.
  Dev server tetap tidak pernah dilaporkan.
- **`ServiceBusy` dari AI tidak dilaporkan**: AI langsung ditolak (`Mode::Try`) selama service
  dipegang pihak lain, dan itu bukan kegagalan Rezure. `ServiceBusy` milik user (setelah menunggu
  16 menit) tetap dilaporkan.
- **`mcp.access_changed`** di `mcp::set_access`: `event_name` = level baru, payload
  `{ "previous": … }`, memakai id stabil `McpAccess::telemetry_id` (`off`/`read_only`/`manage`/`full`),
  bukan label. Hanya dikirim kalau level benar-benar berubah, dan di luar lock settings (pencatatan
  telemetry mengambil lock database).
- `docs/telemetry-contract.md` diperbarui: siapa yang dihitung, tabel pemicu, `mcp.access_changed`,
  bagian "Actions an AI app took", dan catatan untuk `laravel-api`: **chart aksi user perlu
  menyaring `payload.source = "mcp"`**. Sampai itu dikerjakan, start dari AI ikut terhitung di
  chart "service starts" dan "top stack combos".

**2. Label "Auto (safe)".** `McpAccess::label`, panel Settings (beserta penjelasan levelnya), pesan
penolakan (`denied_message` memakai label), pesan persetujuan di `server`, deskripsi 8 tool
destruktif ("At the Auto (safe) level the user approves each call."), `mcp-instructions.md`, dan
prompt `reset-database`. Render prompt menulis "access level is Auto (safe)".

**3. Jembatan membuka Rezure** (`mcp-bridge/src/launch.rs`, baru):
- **Sesuai kebutuhan, bukan saat jembatan start.** Aplikasi AI menjalankan semua MCP server saat
  aplikasinya dibuka, jadi membuka Rezure di saat itu berarti Rezure ikut terbuka setiap kali Claude
  Desktop dibuka. Kalau Rezure tidak jalan, fallback menawarkan tool `open_rezure`. Rezure baru
  dibuka oleh permintaan yang memang butuh Rezure (`tools/call`, `prompts/get`, `resources/read`).
  `initialize`, `ping`, dan list tidak membukanya.
- **Sesi diserahkan tanpa reconnect.** Fallback mengklaim capability yang sama dengan server Rezure
  sejak `initialize` (karena client hanya membacanya sekali). Setelah pipe muncul, jembatan
  mengulang `initialize` ke server Rezure (dengan versi protokol yang sudah dijawab fallback) dan
  menelan jawabannya, lalu meneruskan `notifications/initialized`. Panggilan `open_rezure` dijawab
  dengan instructions milik Rezure, karena client hanya pernah melihat instructions fallback.
  Panggilan ke tool Rezure lain diteruskan apa adanya. Setelah itu client dikirimi
  `tools`/`prompts`/`resources` `list_changed`, dan jembatan kembali hanya meneruskan byte. Sisa
  input di buffer stdin ikut diteruskan.
- **MCP Off juga memakai jalur ini**: kalau Rezure jalan tapi pipe tertutup, tool-nya
  `rezure_unavailable`. Setelah user menyalakan MCP, panggilan berikutnya langsung tersambung.
  Rezure yang sedang jalan dengan MCP Off **tidak** dibuka ulang dan levelnya tidak diubah (itu
  setting user).
- **Peluncuran:** hanya `rezureapp.exe` di folder jembatan (exe yang sama dengan yang dicek sebagai
  pemilik pipe), tanpa argumen dari AI. Stdio-nya null (supaya pipe aplikasi AI tidak ikut tertahan),
  dengan `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`, ditambah `CREATE_BREAKAWAY_FROM_JOB` kalau
  job aplikasi AI mengizinkannya, supaya Rezure tidak ikut tertutup bersama aplikasi AI. Menunggu
  pipe maksimal 30 detik (dicek setiap 250 ms) sambil mengirim `notifications/progress` per detik
  kalau request membawa `progressToken`. Kalau lewat waktu dan Rezure jalan, artinya MCP Off
  (`Unavailable::OpenedButOff`). Kalau Rezure tidak jalan, artinya gagal start.
- **Satu Rezure untuk banyak aplikasi AI:** cek-lalu-start dijalankan di bawah mutex bernama
  `Local\rezure-mcp-<user>-open`. Rezure tidak punya single-instance, jadi tanpa mutex ini dua
  aplikasi AI bisa membuka dua Rezure.
- Rezure tidak punya mode start tersembunyi, jadi jendelanya terbuka seperti biasa. Ini wajar,
  karena user sedang meminta sesuatu dari Rezure lewat AI.
- Ukuran jembatan rilis: 414 KB (sebelumnya 303 KB).

**4. Error pipe di Settings → MCP** (pengganti logger file):
`services::mcp::pipe::PipeHealth` (di `ctx.mcp.pipe`) menyimpan `PipeStatus { open, error,
failedAt }`. Error dicatat saat permission pipe gagal disiapkan, saat nama pipe sudah diambil proses
lain (pesannya menyebut nama pipe dan cara mengatasinya), dan saat pipe berhenti menerima koneksi
baru (sebelumnya `listen` hanya `break` lalu mencatat "closed" di log debug). Error hilang begitu
pipe terbuka atau level diganti ke Off. Setiap perubahan mengirim event `mcp://pipe`. `McpStatus`
membawa `pipe`, store `mcp` mendengarkan event itu, dan panel menampilkan baris "Pipe" berwarna merah
selama ada error dan MCP tidak Off. Prinsip no. 6 (logger hanya di build debug) tidak berubah.

**5. Flaky test `lifecycle`** (2026-12-03). Penyebabnya: `let_it_begin()` tidur 80 ms dengan
anggapan thread pertama sudah memegang kunci service. Di mesin yang sedang berat, aksi kedua bisa
mengambil kunci duluan, sehingga urutan yang diuji terbalik (misalnya stop jalan sebelum start, lalu
start membuat service berstatus Running). Perbaikannya:
- `until_held(ctx, id)` menunggu sampai `ctx.ops.holder("service:<id>")` terisi (maksimal 30
  detik), bukan berdasarkan waktu. Dipakai di keempat test yang dulu memakai jeda.
- `the_supervisor_is_turned_away_while_the_user_is_busy` punya celah kedua: walaupun kunci sudah
  dipegang, start user (300 ms) bisa selesai sebelum supervisor mencoba, dan `unwrap_err` gagal.
  Test ini sekarang memakai service palsu dengan **gerbang** (`Gate`): start user tertahan di dalam
  kuncinya sampai supervisor sudah ditolak, baru gerbang dibuka.
- Tiga test lain tetap benar, ke mana pun urutannya jatuh setelah kunci terlihat dipegang. Aksi
  kedua menunggu kunci, atau jalan setelah aksi pertama selesai, dan hasil akhirnya sama.

Diuji dengan menjalankan binary test `services::lifecycle` 90 kali, 6 salinan paralel per putaran
dengan 32 thread masing-masing supaya CPU sibuk: 0 gagal.

---

## Hasil per tahap

Diisi saat mengerjakan, sebagai catatan untuk rilis berikutnya.

| Tahap | Status | Catatan |
|---|---|---|
| TahapMCP-01 | Selesai | `rmcp` 3.12 dipilih. Revisi MCP 2026-07-28 mengubah desain 04, 07, 08, 09 (lihat "Dampak ke tahap lain") |
| TahapMCP-02 | Selesai (tes manual di app belum) | Sisa 8, 9, 12 + `doctor::machine`, `ports::free_owned`, `db_profiles::inspect_dir`, `support::submit` (aksi), `share::active`. SQL Server dibatalkan lewat `KILL` |
| TahapMCP-03 | Selesai (tes manual di app belum) | `McpAccess` di settings (default `Off`, lenient), `services::mcp::access` (`ToolMeta`, `check`), `mcp::set_access` hanya dari UI, pilihan level di Settings |
| TahapMCP-04 | Selesai (tes manual di app belum) | `rmcp` 3.12 di atas named pipe per user (DACL user saja), `Signal` level di `Ctx`, redact, riwayat SQLite (1.000 baris), resources guide/machine/status, tool contoh `storage_paths`. MSRV 1.88 |
| TahapMCP-05 | Selesai (cek jendela console di Claude Desktop/Cursor belum) | Crate workspace `mcp-bridge` (303 KB), overlapped I/O, cek pemilik pipe vs `rezureapp.exe`, fallback "not running"/"turned off", sidecar lewat `tauri.bundle.conf.json` + `npm run tauri:release` |
| TahapMCP-06 | Selesai (tes manual di app belum) | `Claim` (id job = `operation_id`), `Operations` + `cancel_operation`, `CancelToken` mencatat pembatal (`interrupted_by_user`), `operation://finished`, tool `get_job`/`list_jobs`/`cancel_job`, tunggu 5 detik / 25 detik dengan progres, tombol Cancel + label "by client" di UI install |
| TahapMCP-07 | Selesai | `changes` per sesi (kursor `seq`, maks 20 + hitungan), `status::summary` untuk `rezure://status` (dan nanti `get_status`), langganan lama + `subscriptions/listen` dengan jendela 750 ms, `interrupted_by_user` juga saat disusul aksi user (`OpsLock::waits_on`), `ServiceBusy` dalam kata-kata untuk AI |
| TahapMCP-08 | Selesai (tes manual di app belum) | 14 tool baca di `tools/read.rs` (plus `get_job`/`list_jobs`/`storage_paths`), `services::mcp::roots` (`pick`, hanya client `initialize` dengan capability roots, 3 detik), `read_log` dengan `level` minimum dan batas 300, argumen bertipe salah ditolak |
| TahapMCP-09 | Selesai (tes manual di app belum, menunggu tool destruktif di TahapMCP-10) | `approval` 3 jalur (MRTR dengan handle sekali pakai, `elicitation/create`, dialog Rezure + `ask_attention`), form kotak centang `approve`, 2 menit, `ToolDef::summary`, `pending_mcp_approvals`/`respond_mcp_approval`, `McpApprovalDialog.vue` |
| TahapMCP-10 | Selesai (tes manual di app belum) | 46 tool di `manage.rs`/`destructive.rs`/`data_out.rs`, ringkasan persetujuan dari kondisi nyata, `projects::footprint`, `database::localdb_databases`, cek ekstensi di `import_sql`, LocalDB tidak bisa di-install dari AI (lisensi), tanpa password di Level 2 |
| TahapMCP-11 | Selesai (cek slash command di Claude Code belum) | 13 prompt di `agent-docs/prompts/*.md` (di-embed), blok `<!-- if/unless manage/full -->` per level, rujukan tool/prompt dicek otomatis per level, completion project/database/framework/port |
| TahapMCP-12 | Selesai (tes manual di app belum) | `Sessions` di `ctx.mcp` + event `mcp://sessions`, status jembatan, `config_snippets` (4 aplikasi, JSON via `serde_json`), riwayat (hapus hanya dari UI), toast per aplikasi dengan jendela 3 detik, `McpSettingsPanel.vue` |
| TahapMCP-13 | Sebagian (tinjauan + perbaikan selesai, uji live belum) | Tinjauan kering 9 skenario: `port_holder` memberi `advice`, `add_db_profile` hanya memakai binary dari datadir yang dideteksi Rezure (celah keamanan dan fungsi), catatan PHP aktif di `diagnose_project`, skenario 4 sudah ditangani vhost (`[::1]` backup), arti verdict `localdb_health`, `match-php-version` memakai `stack.php`. Runbook uji live siap |
| TahapMCP-14 | Selesai (tes manual teks "being … by …" di app belum) | `architecture.rs`: `mcp_tools_are_doors` (dicoba dengan pelanggaran sungguhan) dan `mcp_registry` (level, annotations, persetujuan, argumen mirip persetujuan). `ops://held` menggantikan `service://changed` (sisa 11). Snapshot command sesuai. Cek 64 tool: `add_db_profile` → `db_profiles::add_datadir_profile`, resolver LocalDB → `msi::resolve_localdb_release` |
| TahapMCP-15 | Selesai | `docs/v1/mcp.md` (baru), bagian MCP di `how-rezure-works.md`, baris MCP di `AGENTS.md` (snapshot dibuat ulang), §3c di `architecture.md`, checklist MCP di `contributing.md`, satu baris di `readme.md`. Sisa v3.8 item 8–12 dicentang |
| TahapMCP-16 | Bagian otomatis selesai (2026-12-03). Uji live, tes manual, build bertanda tangan, dan publish belum (maintainer) | Versi 3.9.0 di kelima file. Regresi Rust dan frontend lolos (1.039 + 17 + 17, end-to-end jembatan). Build NSIS percobaan tanpa signing lolos, dan `rezure-mcp.exe` ikut terpasang di samping `rezureapp.exe`. Flaky test `jobs` (sleep → tunggu kunci + gerbang) dibetulkan, stres-test 60× lolos |

## Feedback dari pemakaian (2026-12-03)

Feedback pertama dari pemakaian sungguhan: Claude, lewat MCP, selama 3 sesi di level Auto (safe).
Setiap poin dicek ke kode dulu. Yang jelas bermanfaat dan tidak merusak dikerjakan. Yang berisiko
dibahas dulu dengan maintainer. `cargo test --lib`: 1.042 lolos (3 test baru), clippy bersih.

| # | Feedback | Dicek | Keputusan |
|---|---|---|---|
| 1 | `tools/list` berat (~37 KB, ~9 ribu token). Usul: saring per level, pangkas deskripsi terpanjang, gabung tool yang mirip | Diukur: Read-only 17 tool / 9,9 KB, Auto (safe) 58 / 35,1 KB, Full 64 / 38,8 KB. Deskripsi cuma 13,5 KB dari total. Sisanya schema, judul, dan annotations. **Penyaringan per level sudah ada** sejak TahapMCP-04, dan 58 tool itu memang isi Auto (safe). Terpanjang: `add_db_profile` 1,3 KB, `test_db_connection` 1,0 KB, `read_log` 1,0 KB | **Dibahas dulu.** Menggabung `stop_service`/`force_stop_service` akan menghapus beda `destructiveHint` (force stop destruktif, stop biasa tidak), dan itulah yang dipakai aplikasi AI untuk memutuskan apa yang perlu dikonfirmasi. Memangkas deskripsi berisiko mengulang kesalahan yang ditambal di TahapMCP-13 |
| 2 | Hasil `start_service` berisi data UI (`cpuHistory`, `workers`, `installId`, `webUrl: null`), dan tidak ada info "nginx jalan tapi PHP mati" atau URL project | Benar: tool mengembalikan `ServiceInfo` mentah dari halaman Services | **Dikerjakan.** `status::service_answer` (fungsi baca di `services/mcp/status.rs`, jadi tool tetap satu panggilan aksi): `service` hanya berisi `id`, `name`, `status`, `version`, `ports`, `endpoint` (LocalDB), dan `engine` (database). `notes` berisi arti status Nginx dan PHP untuk project: "Nginx is running but PHP isn't: PHP projects … fail to load until PHP is started (start_service php)…" atau "Nginx isn't running, so no project opens…". Saat Nginx jalan, `projectUrls` berisi maksimal 20 URL ditambah hitungan sisanya. Dipakai `start`/`stop`/`restart`/`force_stop_service`, `recreate_localdb_instance`, dan `switch_localdb_release`. `get_status` (dan `rezure://status`) juga membawa `notes` yang sama |
| 3 | Id `mariadb`, nama "MySQL", versi 8.4.3: AI mudah salah pilih. Usul: id netral (`database`) atau sebut engine | Benar: id tetap `mariadb` apa pun engine profil aktifnya, sedangkan nama mengikuti engine | **Dikerjakan tanpa rename id.** Baris service database di `get_status` dan di hasil tool membawa `engine` (dari `db_profiles::active`). Deskripsi `get_status` dan argumen `service` menyebut bahwa server MySQL/MariaDB ber-id `mariadb` apa pun engine-nya. **Rename id dibahas dulu**, karena id itu dipakai `hidden_services` di settings, UI, aktivitas, dan riwayat |
| 4 | "Don't look in C:\laragon" terlalu mutlak, padahal profil database aktif ("Laragon 8.4.3") memang tinggal di folder Laragon | Benar | **Dikerjakan.** Instruksi server (`mcp-instructions.md`) sekarang berbunyi: jangan menebak path, pakai `storage_paths`/`database_info`/`list_db_profiles`. Folder Laragon/XAMPP tidak menjelaskan cara Rezure melayani project, tapi profil database bisa sengaja memakai datadir Laragon/XAMPP, dan itu bukan kesalahan |
| 5 | `changes` tidak pernah terlihat, jadi AI tidak tahu fitur itu ada | Benar: field hanya dikirim kalau ada isinya | **Dikerjakan.** Setiap hasil sukses membawa `changes` (`{ "items": [] }` kalau tidak ada perubahan). Hasil error tetap hanya membawanya kalau ada isinya, supaya pesan error tidak bertambah panjang tanpa guna. Instruksi diperbarui ("Every tool result carries `changes` … `items` is empty when nothing did") |

**Test baru:** jawaban service tanpa field UI; Nginx jalan + PHP mati → catatan dan URL project,
PHP ikut jalan → catatan hilang, Nginx berhenti → catatan "isn't running"; service database
menyebut `engine` di jawaban tool dan di `get_status`. Test yang dulu memastikan `changes` tidak
ada sekarang memastikan isinya `{ "items": [] }`.

### MCP pindah ke menu sendiri (2026-12-03)

Atas permintaan maintainer, panel MCP keluar dari Settings dan jadi menu sendiri di sidebar, tepat
di bawah **PHP Extensions** (route `/mcp`). Alasannya: halaman ini dibuka saat menyambungkan atau
memeriksa aplikasi AI, dan riwayat panggilannya cukup panjang sampai menenggelamkan isi Settings
yang lain.

- `McpSettingsPanel.vue` → `src/views/McpView.vue` (isi sama, judul jadi `h1` seperti halaman
  lain). Settings tidak lagi memuatnya.
- Link "See the history" di toast MCP sekarang membuka `/mcp` lalu menggulir ke `#mcp-history`.
- Semua teks "Settings → MCP" diganti ke "the MCP page", termasuk pesan yang dibaca aplikasi AI
  (`access::denied_message`, fallback jembatan, `mcp-instructions.md`, `how-rezure-works.md`,
  baris MCP di `AGENTS.md`), supaya AI tidak menyuruh user mencarinya di Settings. Catatan rilis
  di atas ikut diperbarui. Riwayat tahap di atas dibiarkan apa adanya.
- `cargo test --lib` 1.042 lolos, test jembatan 17 lolos, clippy bersih, lint + `vite build` lolos.
- Kartu level akses diringkas: ikon dan satu kalimat per kartu. Penjelasan lengkap tiap level
  jadi tooltip kartu (deretan chip rincian sempat dibuat, lalu dibuang atas permintaan maintainer).

### Lebih banyak aplikasi AI di "Connect an AI app" (2026-12-03)

Dulu cuma 4 (Claude Desktop, Claude Code, Cursor, VS Code). Sekarang `config_snippets` juga
membuat snippet untuk **Codex** (`~/.codex/config.toml`, TOML `[mcp_servers.rezure]`),
**Windsurf** (`~/.codeium/windsurf/mcp_config.json`), **Antigravity** (`mcp_config.json` lewat
Manage MCP Servers → View raw config), **Gemini CLI** (`~/.gemini/settings.json`), **Hermes
Agent** (`~/.hermes/config.yaml`, YAML `mcp_servers:`, lalu `/reload-mcp`), dan **Other app**
(blok `mcpServers` yang dibaca kebanyakan aplikasi, ditambah catatan untuk aplikasi yang hanya
minta command). Format tiap aplikasi dicek ke dokumentasi resminya.

- TOML dan YAML tidak butuh crate baru: path ditulis sebagai string JSON (`serde_json`), yang juga
  string basic TOML dan scalar YAML kutip ganda yang sah. Test baru
  `toml_and_yaml_snippets_quote_the_bridge_path`.
- Panel menambah catatan "Already have other MCP servers there? Keep them and add only the
  `rezure` entry." untuk snippet berupa file config.
- `docs/v1/mcp.md`, `readme.md`, dan `how-rezure-works.md` memuat daftar baru.
  `cargo test --lib` 1.043 lolos, clippy bersih, lint + `vite build` lolos.
- **Ikon tiap aplikasi** di tab (`components/mcp/AiAppIcon.vue`), urutannya: ikon dari `.exe`
  aplikasi kalau terpasang (`ConfigSnippet.icon`, `mcp::app_icon`, cara yang sama dengan editor di
  Settings, editor dicari lewat `editors::exe`), lalu logo dari Simple Icons (CC0, v16.39.0) untuk
  Claude, Claude Code, Cursor, Windsurf, Gemini, dan MCP (tab "Other app"), lalu glyph (prompt
  terminal untuk aplikasi CLI, `</>` untuk editor). Simple Icons tidak punya logo Codex/OpenAI,
  VS Code, Antigravity, dan Hermes Agent ("Hermes" di sana perusahaan kurir), jadi keempatnya
  memakai ikon `.exe` atau glyph. Claude Desktop versi Microsoft Store ada di `WindowsApps` yang
  tidak bisa dibaca, jadi tampil dengan logo Simple Icons.

### LocalDB 2025 di katalog (2026-12-03)

SQL Server 2023 dan 2024 tidak ada: setelah 2022, rilis berikutnya 2025 (17.x). Microsoft tidak
punya halaman unduhan khusus untuk `SqlLocalDB.msi` 2025. File yang dipin adalah MSI yang diambil
installer SQL Server 2025 Express untuk "Download Media → LocalDB"
(`download.microsoft.com/download/dea8c210-…/ENU/SqlLocalDB.msi`).

- **Dicek di file unduhan:** SHA-256 `c8cf7455…894561`, tanda tangan Authenticode valid dari
  `CN=Microsoft Corporation`, ProductName "Microsoft SQL Server 2025 LocalDB", ProductVersion
  17.0.1000.7, properti lisensi `IACCEPTSQLLOCALDBLICENSETERMS` di sequence-nya sendiri, dan
  engine di `170\LocalDB\Binn` serta `SqlLocalDB.exe` di `170\Tools\Binn`. Jadi deteksi per
  folder (`Detect::LocalDb { folder: 170 }`) dan `release_for_major("17")` yang sudah ada langsung
  cocok.
- **Bukan default.** Ini build RTM, dan menurut laporan di Microsoft Q&A build ini kekurangan
  binary native untuk sebagian fitur baru 2025 (dibetulkan di CU3). `sqllocaldb` (2022) tetap
  rilis yang dipasang kartu Services. Di modal Install, 2025 tampil paling atas (urutan terbaru
  dulu) dengan catatan "Some features new in 2025 may not work in this LocalDB build yet."
  Teks tiap baris sekarang dipilih menurut id, bukan posisi.
- Daftar rilis di `databases.md`, `how-rezure-works.md`, dan deskripsi tool MCP
  `switch_localdb_release` ikut diperbarui. `cargo test --lib` 1.043 lolos, clippy bersih,
  lint + `vite build` lolos.
- **Belum:** install sungguhan (`REZURE_TEST_MSI=sqllocaldb-2025`, test `installs_for_real`), lalu
  pindahkan instance ke 2025 dari halaman Switch dan buat database di sana.

### Toggle Redis: "cuma client" (2026-12-03)

Feedback klien: toggle **Redis** di PHP Extensions dikira memasang Redis, padahal cuma ekstensi
klien PHP. Horizon gagal karena tidak ada server di 6379. Server Redis sebagai service dikerjakan
di **v3.9.1** (`docs/v3/rezure-app-v3.9.1-phases-tasks.md`). Untuk 3.9.0:

- `php_ext_toggle::note` + field `note` di `ExtensionToggle` (ikut di tool MCP). Baris `redis`
  menampilkan, tanpa terpotong: "Only PHP's Redis client. Rezure doesn't run a Redis server yet:
  start one yourself (Redis, Memurai, Valkey or Garnet) on 127.0.0.1:6379, or Laravel queues,
  cache and Horizon can't connect." Deskripsi `redis` diganti jadi "PHP's client for a Redis
  server (phpredis)…".
- Catatan yang sama di `docs/v1/php-versions.md` dan `how-rezure-works.md` (dibaca aplikasi AI).
- Test `redis_says_it_is_only_the_client`. `cargo test --lib` lolos, clippy bersih, lint +
  `vite build` lolos.

**Update (2026-12-03): server Redis ikut 3.9.0.** Maintainer memutuskan rencana v3.9.1 dikerjakan
sekarang dan dirilis bersama 3.9.0, karena user membutuhkannya. Versi app tetap 3.9.0. Rincian
dan hasil per tahap ada di `docs/v3/rezure-app-v3.9.1-phases-tasks.md` (TahapRDS-01..10).
Ringkasnya: service `redis` (Redis 8.12.0 build redis-windows msys2, `127.0.0.1:6379`, data di
`data\redis\dump.rdb`, stop = `SHUTDOWN SAVE`), pengecekan Redis di requirements check, Redis
di MCP (`install_version`, `start_service`, catatan `get_status`), `redis_version` di telemetry,
halaman `docs/v1/redis.md`. Catatan toggle di atas diganti jadi "Only PHP's Redis client. The
Redis server is its own service: install or start it on the Services page (127.0.0.1:6379)."
Catatan rilis 3.9.0 di atas sudah memuat bagian Redis.

## Hasil tes skenario

Diisi di TahapMCP-13 dari uji live (runbook di "Hasil TahapMCP-13"). **Belum ada yang
dijalankan.** Perbaikan dari tinjauan kering sudah tercatat di sana.

| # | Level | Tool yang dipanggil | Diagnosis benar? | Jumlah panggilan | Perbaikan yang dilakukan |
|---|---|---|---|---|---|
| 1 | | Belum dijalankan | | | |
| 2 | | Belum dijalankan | | | |
| 3 | | Belum dijalankan | | | |
| 4 | | Belum dijalankan | | | |
| 5 | | Belum dijalankan | | | |
| 6 | | Belum dijalankan | | | |
| 7 | | Belum dijalankan | | | |
| 8 | | Belum dijalankan | | | |
| 9 | | Belum dijalankan | | | |

## Ditunda

- [ ] Jalur HTTP (Streamable HTTP di `127.0.0.1`) sebagai jalur masuk kedua, kalau ada aplikasi AI
      yang tidak mendukung stdio.
- [ ] Panel chat AI di dalam Rezure (user pakai API key sendiri), memakai tool yang sama.
- [ ] Wizard yang mendeteksi aplikasi AI yang ter-install, dan menampilkan config yang relevan saja.
- [ ] Hapus versi Node, PostgreSQL, MariaDB, dan Composer. Belum bisa dari UI juga. Kalau
      ditambahkan, lewat `installs::remove` dulu di UI, baru ikut ke `remove_version`.
- [ ] Cek update Rezure lewat MCP (updater ada di frontend, belum ada fungsinya di `services/`).
