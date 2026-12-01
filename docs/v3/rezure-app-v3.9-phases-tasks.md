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
| Tingkat akses | **Off / Level 1 Read-only / Level 2 Manage / Level 3 Full access**. Detailnya di bagian "Tingkat akses" |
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
| 2 | **Manage** | Pemakaian sehari-hari | Level 1 + mengelola service, versi, project, dan share. Aksi destruktif bisa dipanggil **dengan persetujuan per panggilan** |
| 3 | **Full access** | User yang percaya penuh pada AI-nya | Semua tool tanpa persetujuan dari Rezure, termasuk aksi destruktif dan tool yang mengeluarkan data |

Nama Level 2 "Manage" dipilih karena langsung menjelaskan isinya: mengelola. "Standard" terlalu
samar, dan "Operator" terdengar teknis. Bisa diganti kalau ada nama yang lebih pas.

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

- [ ] Cek SDK resmi `rmcp` (`modelcontextprotocol/rust-sdk`): versi terbaru, versi spesifikasi MCP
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
- [ ] Cek dependensinya: runtime `tokio` (Rezure sudah memakainya lewat Tauri), ukuran tambahan di
      binary, dan apakah ada yang bentrok dengan versi crate di `Cargo.lock`.
- [ ] Bandingkan dengan menulis JSON-RPC sendiri untuk subset yang dipakai. Perkirakan jumlah baris
      dan apa yang harus diuji sendiri.
- [ ] Putuskan, lalu catat alasannya di dokumen ini (di bawah tahap ini) dan nanti di
      `docs/v1/architecture.md` (TahapMCP-15). Kalau memilih `rmcp`, tulis fitur yang tidak
      didukung dan cara menutupnya (misalnya elicitation tidak ada → dialog Rezure selalu dipakai
      untuk persetujuan).

**Selesai bila:** keputusan library dan tabel dukungan fitur tercatat di dokumen ini, dan
`Cargo.toml` belum diubah kecuali untuk spike yang langsung dibuang.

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
- [ ] **(Sisa 8)** `php_ext_toggle::set_enabled(ctx, php_version, id, enabled, actor)`: resolver
      versi PHP (`php::resolve_installed`) dan id extension (`find`, error dengan daftar id yang
      valid), kunci `config:php-ext@<versi>`, aktivitas `Php` `set_extension` dengan detail
      `<id> on/off`. Perilakunya tetap sama: hanya menulis file override, dan perubahan berlaku saat
      PHP start berikutnya. Command `set_bundled_php_extension` menjadi satu panggilan. Hasilnya
      menyebut apakah PHP perlu di-restart, supaya tool MCP bisa menyampaikannya.
- [ ] **(Sisa 9)** `install_composer` menjadi aksi:
      - `composer::install` lewat `installs::run` (kunci `install:composer@<versi>`, `Progress`,
        aktivitas `Composer`), lalu `php_path::relink_tool(ctx, Tool::Composer, actor)` setelah
        kunci install dilepas, seperti install Node/Composer versi tertentu di TahapFND-14.
      - Pisahkan "pastikan Composer ada" dari `projects::create`. `ensure_composer` dipanggil
        **sebelum** kunci `project:<nama>` diambil, sehingga `php_path` tidak pernah diambil sambil
        memegang kunci project (aturan target v3.8 nomor 8). Di dalam kunci project, scaffold hanya
        memakai `composer::active_exe()`.
      - Command `install_composer` menjadi satu panggilan.
- [ ] **(Sisa 12)** Export PostgreSQL dan SQL Server bisa dibatalkan:
      - PostgreSQL: `pg_dump` dijalankan sebagai proses yang handle-nya disimpan, lalu di-poll dan
        dibunuh saat `CancelToken` dibatalkan, sama seperti dump MySQL/MariaDB di TahapFND-05. File
        dump yang setengah jadi dihapus.
      - SQL Server: `BACKUP DATABASE` dijalankan lewat proses `sqlcmd` yang bisa dibunuh, atau
        query dibatalkan lewat koneksi kedua (`KILL`). Pilih yang paling sederhana, dan catat
        alasannya. Kalau dua-duanya tidak aman, catat dan biarkan tidak bisa dibatalkan.
      - `cancel_export` berfungsi untuk ketiga engine.
- [ ] `doctor::machine(ctx) -> MachineReport` (fungsi baca baru, tanpa efek samping) untuk tool
      `run_doctor`: status service, port bawaan beserta pemegangnya (`ports::holder`), TLS PHP aktif
      (`check_active_tls`), kesehatan LocalDB (`localdb_health`), status PATH, dan profil database
      aktif. Setiap bagian yang gagal dibaca menjadi temuan, bukan error untuk seluruh laporan.
- [ ] `ports::free_owned(ctx, port, actor)` untuk tool `free_port`: hanya mematikan pemegang dengan
      `HolderKind::Rezure`. Pemegang `Foreign`, `Service`, dan `System` tidak disentuh. Hasilnya
      berupa `PortHolder` beserta penjelasan cara menghentikannya, misalnya "port 80 dipegang IIS
      (`w3svc`), matikan manual". Aktivitas dicatat seperti `ports::free`. `ports::free` (untuk
      UI) tidak berubah.
- [ ] `db_profiles::inspect_dir(path) -> DbDirInspection` (fungsi baca baru) untuk tool
      `inspect_db_dir` dan prompt `adopt-database`/`migrate-from-laragon`: diberi folder instalasi
      MySQL/MariaDB (misalnya `D:\laragon\bin\mysql\mysql-8.0.30`), mencari `my.ini`/`my.cnf` di
      folder itu dan di `bin`, membaca `datadir=` dengan parser yang sudah ada, membaca versi
      binary, dan mengecek apakah datadir ada. Tidak menulis apa pun. Path harus folder yang ada.
      File di luar `my.ini`/`my.cnf` tidak dibaca.
- [ ] Cek ulang setiap baris di tabel tool TahapMCP-08 dan 10 terhadap kode: fungsi yang dirujuk
      ada, menerima `Ctx` + `Actor` (untuk aksi), dan memakai resolver. Fungsi yang ternyata belum
      ada ditambahkan di tahap ini, dan tabelnya dibetulkan.
- [ ] Unit test: toggle extension memegang kunci dan mencatat aktivitas, toggle ke versi yang tidak
      ada ditolak sebelum menulis, `create` project tidak mengambil `php_path` sambil memegang
      kunci project, `free_owned` menolak pemegang `Foreign`, dan `inspect_dir` pada folder contoh
      (dengan `my.ini`, tanpa `my.ini`, dan `datadir` yang tidak ada). Pembatalan export PostgreSQL
      diuji dengan test `#[ignore]` (butuh PostgreSQL sungguhan), sama seperti test PostgreSQL lain.

**Selesai bila:** semua fungsi di atas ada dengan test-nya, `cargo test --lib` lolos (termasuk
`architecture.rs`), dan di app toggle extension, install Composer, buat project Laravel di mesin
tanpa Composer, dan batal export PostgreSQL berjalan seperti biasa.

## TahapMCP-03 — Setting `mcp_access` dan metadata level

**Tujuan:** sumber kebenaran untuk level akses, dibuat sebelum ada kode MCP yang membacanya.

- [ ] `Settings::mcp_access`: `Off` (default) / `ReadOnly` / `Manage` / `Full`. Disimpan di config
      dan dimuat ke `AppState` seperti setting lain. Upgrade dari 3.8 (field tidak ada) menjadi
      `Off`.
- [ ] **AI tidak bisa menaikkan levelnya sendiri.** `mcp_access` ditambahkan ke daftar
      `protected_from` untuk `Actor::Mcp` di `services::settings`, di samping `shareUsageData`.
      Field itu diabaikan dan dilaporkan sebagai ditolak.
- [ ] `services::mcp::access`: enum `Level`, metadata `ToolMeta { min_level, needs_approval_below,
      annotations }` dan `PromptMeta { min_level }`, dan fungsi `visible(meta, level)` serta
      `check(meta, level) -> Allow | NeedsApproval | Deny`. Belum ada tool. Yang ada baru tipe dan
      aturannya.
- [ ] Aksi `mcp::set_access(ctx, level, actor)`: hanya menerima `Actor::Ui` (selain itu ditolak),
      menyimpan setting, dan mencatat aktivitas `Settings` `mcp_access`. Membuka/menutup pipe dan
      mengirim `list_changed` dipasang di TahapMCP-04.
- [ ] `commands/mcp.rs` (tipis): `mcp_status` (untuk sekarang hanya level) dan `set_mcp_access`.
- [ ] Pilihan level sederhana di halaman Settings (Off / Read-only / Manage / Full access), supaya
      tahap berikutnya bisa dites manual. Penjelasan per level, status, dan Copy config dilengkapi
      di TahapMCP-12. Store Pinia `mcp`.
- [ ] Unit test: default `Off`, upgrade tanpa field, `settings::update` dari `Actor::Mcp` tidak
      bisa mengubah `mcp_access`, `set_access` dari `Actor::Mcp` ditolak, dan tabel
      `check()` untuk keempat level × tiga jenis tool (baca, kelola, destruktif, data keluar).

**Selesai bila:** level bisa diganti dari Settings, tersimpan setelah Rezure dibuka ulang, dan test
`check()` lolos.

## TahapMCP-04 — Inti MCP, named pipe, redact, dan riwayat

**Tujuan:** server MCP yang bisa diajak bicara lewat named pipe, belum dengan tool sungguhan.

- [ ] `services::mcp::pipe`: listener `\\.\pipe\rezure-mcp-<username>` dengan
      `FILE_FLAG_FIRST_PIPE_INSTANCE` untuk instance pertama, supaya proses lain tidak bisa
      mendahului membuat pipe dengan nama yang sama. Security descriptor hanya mengizinkan SID user
      yang sedang login. Beberapa koneksi sekaligus didukung, satu sesi MCP per koneksi. Feature
      `windows-sys` yang dibutuhkan (`Win32_System_Pipes`, dan lainnya) ditambahkan.
- [ ] Pipe hanya dibuka kalau akses ≠ Off. Kalau akses diubah ke Off, semua sesi yang sedang
      jalan ditutup. Saat level berganti antara L1/L2/L3, sesi yang jalan menerima
      `notifications/tools/list_changed` dan `prompts/list_changed`. Dipicu dari
      `mcp::set_access` (TahapMCP-03).
- [ ] `services::mcp::server`: `initialize` menyimpan `clientInfo` dan capability client
      (elicitation, roots), lalu mengembalikan `instructions` tingkat server. Isinya pendek:
      Rezure bukan Laragon/XAMPP, panggil `get_status` dulu sebelum troubleshooting, jangan mencari
      di `C:\laragon` atau `C:\xampp`, jangan mematikan proses sendiri tapi gunakan tool Rezure,
      perhatikan field `changes` di setiap hasil tool dan jangan mengulang aksi yang baru dibatalkan
      user tanpa bertanya (TahapMCP-07), dan baca resource panduan untuk detail. Teksnya di file
      Markdown yang di-embed (`src-tauri/agent-docs/mcp-instructions.md`).
- [ ] Resources:
      - `rezure://guide`: `how-rezure-works.md` yang sudah ada (embed yang sama dengan
        `agent_docs`, `{{home}}`/`{{version}}` diisi).
      - `rezure://machine`: isi `AGENTS.md` saat itu (render yang sama dengan `agent_docs`).
      - `rezure://status`: didaftarkan di sini, isinya dan langganannya di TahapMCP-07.
- [ ] Kerangka tool: registry tool dengan `ToolMeta` (TahapMCP-03). `tools/list` disaring per level,
      dan panggilan di atas level ditolak saat dipanggil dengan pesan yang menyebut level yang
      dibutuhkan. Satu tool contoh (`storage_paths`) untuk test.
- [ ] Semua error tool dikembalikan sebagai hasil tool dengan `isError: true` dan pesan dari
      `AppError`, bukan dengan memutus koneksi.
- [ ] `services::mcp::redact`: sensor nilai yang mirip password, token, dan connection string.
      Baris `.env` dengan key `*PASSWORD*`, `*SECRET*`, `*KEY*`, dan `*TOKEN*` ditampilkan dengan
      nilai `[redacted]`. DSN (`mysql://user:pass@…`) disensor bagian password-nya. Dipasang di
      satu titik di `server`, sehingga semua hasil tool, pesan error, dan isi resource lewat sini.
- [ ] `services::mcp::audit`: catatan riwayat di SQLite lewat migration baru (`rusqlite_migration`,
      `src-tauri/src/db/`). Isinya: waktu, nama client (dari `clientInfo`), id sesi, tool, ringkasan
      argumen yang sudah disensor, persetujuan (tidak perlu / disetujui / ditolak / waktu habis),
      hasil (ok/error dan pesannya), dan durasi. Disimpan maksimal 1.000 baris terakhir. Dicatat di
      satu titik di `server`, jadi tidak ada tool yang lupa.
- [ ] Logging lewat crate `log` (sesi dibuka/ditutup, tool dipanggil). Argumen tool tidak di-log
      mentah, harus lewat `redact` dulu. Di build rilis logger tidak terpasang, jadi riwayat SQLite
      yang jadi rekaman.
- [ ] Unit test (lewat stream di memori, tanpa pipe sungguhan): handshake `initialize`,
      `tools/list` per tingkat akses, panggilan tool di atas level ditolak, `list_changed` terkirim
      saat akses diganti, sesi ditutup saat Off, error tool menjadi `isError: true`, redaction
      (password di log, `.env`, DSN), dan baris riwayat tercatat dengan argumen tersensor dan
      dipangkas di 1.000.

**Selesai bila:** test di atas lolos, dan di app pipe muncul saat level ≠ Off dan hilang saat Off
(cek dengan `[System.IO.Directory]::GetFiles("\\.\pipe\")`).

## TahapMCP-05 — Jembatan `rezure-mcp.exe`

- [ ] Crate kecil terpisah, misalnya `src-tauri/mcp-bridge/`, sebagai anggota workspace atau crate
      sendiri. Crate ini **tidak** bergantung pada `rezureapp_lib`, supaya tidak ikut membawa Tauri.
      Dependensinya cukup std dan API named pipe Windows. Subsystem console.
- [ ] Didaftarkan sebagai Tauri sidecar (`bundle.externalBin`), sehingga ter-install di samping
      `rezure.exe`. Ini binary buatan sendiri berukuran ratusan KB, bukan binary pihak ketiga, jadi
      tidak melanggar aturan "jangan bundle binary besar". Build crate jembatan dijalankan sebelum
      `tauri build` (dan di CI).
- [ ] Perilakunya **hanya meneruskan byte**: stdin ke pipe, dan pipe ke stdout. Tidak mem-parse
      MCP, sehingga jembatan tidak perlu di-update saat tool berubah.
- [ ] Sebelum meneruskan, cek bahwa proses pemilik pipe memang Rezure: ambil PID-nya lewat
      `GetNamedPipeServerProcessId`, lalu bandingkan path exe-nya dengan `rezure.exe` di folder
      yang sama dengan jembatan. Kalau tidak cocok, tolak. Di `npm run tauri dev`, exe-nya ada di
      `target/debug/`. Tentukan cara jembatan dev menemukannya (misalnya variabel lingkungan yang
      hanya berlaku di build debug jembatan).
- [ ] Kalau pipe tidak ada, jembatan tetap menjawab `initialize` dengan server minimal yang
      mengembalikan error jelas di setiap panggilan. Pesannya dibedakan:
      - Rezure tidak jalan: "Rezure is not running. Open Rezure and try again."
      - MCP mati: "MCP is turned off in Rezure (Settings → MCP)."
      Cara membedakannya ditentukan di tahap ini (misalnya Rezure menulis penanda kecil di
      `%LOCALAPPDATA%` saat jalan, atau jembatan mencari proses `rezure.exe` milik user yang sama).
      Pengecualian ini satu-satunya bagian jembatan yang mengerti MCP, dan sengaja dibuat sekecil
      mungkin.
- [ ] Tidak ada jendela console yang muncul saat dijalankan oleh aplikasi AI. Cek di Claude
      Desktop dan Cursor.
- [ ] Test: penerusan byte dua arah lewat pipe palsu, pesan "not running" dan "turned off", dan
      penolakan saat pemilik pipe bukan Rezure.

**Selesai bila:** `rezure-mcp.exe` yang dijalankan manual dari terminal bisa melakukan handshake
dengan Rezure yang level-nya ≠ Off, dan membalas dua pesan error di dua kondisi lainnya.

## TahapMCP-06 — Job dan progres untuk aksi yang lama

**Tujuan:** aksi yang lebih lama dari batas waktu panggilan tool di aplikasi AI (install versi,
`create_project`, export/import, start database) tetap bisa dipakai dan diikuti. Sisa nomor 10 dari
`docs/listtaskv3.8.md` ada di sini.

- [ ] `services::mcp::jobs` di atas `Progress` dan `CancelToken` dari v3.8 (TahapFND-05). Id job
      sama dengan `operation_id` milik `Progress`, sehingga UI dan AI melihat operasi yang sama.
      Tool yang bisa lama menunggu sampai ±5 detik. Kalau sudah selesai, hasilnya langsung
      dikembalikan. Kalau belum, tool mengembalikan `{ "job_id": …, "status": "running" }`.
- [ ] Kalau aplikasi AI mengirim `progressToken`, Rezure mengirim `notifications/progress`
      (persentase download, langkah `composer create-project`, dan sebagainya) dari
      `Progress::step` selama job berjalan. Kedua mekanisme dipakai bersamaan, karena tidak semua
      aplikasi AI memakai progres untuk memperpanjang batas waktu.
- [ ] `get_job(job_id)`: status (`running` / `succeeded` / `failed` / `cancelled` /
      `interrupted_by_user`), progres, hasil akhir atau error. `list_jobs`: job milik sesi ini.
      `cancel_job(job_id)`: hanya untuk job yang bisa dibatalkan (download, export).
- [ ] Job disimpan di memori saja. Hasil job yang sudah selesai disimpan 30 menit, lalu dibuang.
- [ ] Job tampil di UI Rezure sama seperti progres install yang sudah ada, dengan label "oleh <nama
      client>" (dari `actor` di payload progres, yang sudah ada sejak TahapFND-05).
- [ ] **(Sisa 10)** Tombol batal install di UI, memanggil `CancelToken` yang sama. Job yang
      dibatalkan dari UI terlihat di `get_job` sebagai `interrupted_by_user` (TahapMCP-07).
- [ ] Unit test: job selesai cepat (tanpa `job_id`), job lama, progres terkirim, job dibatalkan
      lewat `cancel_job`, job dibatalkan dari UI, dan hasil dibuang setelah 30 menit (jam palsu).

**Selesai bila:** test lolos, dan di app tombol batal install PHP/MariaDB menghentikan download
tanpa sisa file.

## TahapMCP-07 — Laporan perubahan ke AI

**Tujuan:** AI tahu apa yang diubah pihak lain sejak terakhir ia melihat, supaya tidak bertindak
dengan data basi. Antrean operasi, `Actor`, dan aliran aktivitas sudah tersedia dari v3.8. Tahap ini
meneruskannya ke AI.

- [ ] **Field `changes` di setiap hasil tool** (`services::mcp::changes`). Isinya aktivitas oleh
      pelaku *lain* (user, supervisor, atau aplikasi AI lain) sejak panggilan terakhir sesi ini,
      diambil dengan `activity.after(seq)` (setiap sesi menyimpan `seq` terakhir, bukan waktu, lihat
      TahapFND-03). Contoh: "user menghentikan MySQL dari Rezure 12 detik lalu" atau "supervisor
      me-restart php-cgi setelah crash". Ini yang paling bisa diandalkan, karena langsung masuk ke
      konteks model. Maksimal 20 entri, sisanya diringkas. Ditambahkan di satu titik di `server`,
      jadi berlaku untuk semua tool.
- [ ] **Resource `rezure://status`** (ringkasan yang sama dengan `get_status`) dan langganannya.
      Rezure mengirim `notifications/resources/updated` saat aliran aktivitas mencatat perubahan
      status, untuk aplikasi AI yang mendukungnya. Digabung per jendela pendek supaya tidak
      membanjiri client.
- [ ] **Job yang dihentikan user** (misalnya user menekan Stop saat AI sedang start, atau batal
      install di UI) berstatus `interrupted_by_user`, lengkap dengan aksi user-nya.
- [ ] `AppError::ServiceBusy` dari v3.8 diterjemahkan menjadi pesan yang jelas untuk AI, memakai
      `by` dan `since`, misalnya "MySQL sedang di-stop oleh user dari Rezure (3 detik lalu). Tunggu,
      atau tanyakan ke user."
- [ ] Unit test: `changes` hanya berisi pelaku lain, tidak dobel di dua panggilan berturut-turut,
      dipangkas di 20, aksi client A muncul di `changes` client B, dan `ServiceBusy` → pesan AI.

**Selesai bila:** test lolos.

## TahapMCP-08 — Tool Level 1 (baca)

Semua tool di bagian ini memakai `readOnlyHint: true`, dan hanya memanggil fungsi baca tanpa efek
samping (aturan target v3.8 nomor 4, dan aturan target v3.9 nomor 2).

| Tool | Isi | Sumber |
|---|---|---|
| `get_status` | Ringkasan: service dan statusnya (termasuk siapa yang sedang mengoperasikannya), versi aktif PHP/Node/Composer/PostgreSQL, profil database aktif, dev server yang jalan, status share, job yang sedang jalan | `lifecycle::list_visible` (dengan `busy` dari `ops_lock`), `runtime`, `dev_servers::statuses`, `share`, `db_profiles`, `mcp::jobs` |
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

- [ ] Implementasi setiap tool di `services::mcp::tools`. Output berupa JSON terstruktur yang sudah
      diolah, bukan dump mentah, supaya AI tidak perlu menebak.
- [ ] `services::mcp::roots`: parameter `project` di semua tool bersifat opsional kalau aplikasi AI
      mengirim *roots*. Folder workspace dicocokkan dengan path project Rezure (termasuk project
      yang di-link dari luar Rezure home), memakai normalisasi path dari `projects::resolve`. Kalau
      tidak ada yang cocok, atau ada lebih dari satu yang cocok, tool menjawab dengan daftar
      pilihan, bukan menebak.
- [ ] `read_log`: parameter `source` diambil dari daftar sumber `logs::sources` (bukan path
      bebas), `project` (harus project yang terdaftar), `lines` (maksimal 300, default 100), dan
      `level` opsional (misalnya hanya error). Yang dibaca ditentukan Rezure, bukan oleh AI.
- [ ] `inspect_db_dir`: path harus folder yang ada. Yang dibaca hanya `my.ini`/`my.cnf`, dan isinya
      tidak dikembalikan utuh, hanya nilai yang relevan. Tetap lewat `redact` (`my.ini` bisa memuat
      `password=`).
- [ ] Password dari `services::secrets` tidak pernah keluar lewat tool baca. Tool Level 3 yang
      memang mengurus password (TahapMCP-10) hanya *menyetel* password, tidak *membacanya*.
- [ ] Semua parameter yang merujuk ke objek Rezure (project, profil, service, versi) melewati
      resolver dari TahapFND-06. Nilai yang tidak dikenal ditolak dengan pesan yang menyebut
      pilihan yang valid. Pesan ini diteruskan apa adanya ke AI.
- [ ] Unit test: pencocokan roots (cocok, tidak cocok, ganda, project link), `read_log` menolak
      project dan sumber tidak dikenal, `lines` dibatasi, `list_projects` tidak memicu reload nginx
      (lewat `Hosting` palsu di `Ctx::for_test`), `list_db_connections` tanpa password, dan semua
      tool di tabel punya `readOnlyHint: true` dan `min_level` L1.

**Selesai bila:** test lolos, dan di app (lewat `rezure-mcp.exe` dari Claude Code) `get_status`,
`list_projects`, dan `read_log` mengembalikan data yang benar di Read-only.

## TahapMCP-09 — Persetujuan aksi destruktif

**Tujuan:** aksi destruktif di Level 2 hanya jalan kalau manusia menyetujuinya, untuk setiap
panggilan.

- [ ] `services::mcp::approval`:
      1. Kalau aplikasi AI mendukung **elicitation MCP** (dari capability saat `initialize`),
         Rezure mengirim `elicitation/create`. Isinya ringkasan aksi dan dampaknya (misalnya "Drop
         database `shop_dev` (124 MB, 38 tabel)"). Pertanyaannya muncul di aplikasi AI.
      2. Kalau aplikasi AI tidak mendukung elicitation, dialog persetujuan muncul di Rezure (jendela
         dibawa ke depan, ditambah notifikasi Windows). Ini satu-satunya dialog konfirmasi Rezure
         untuk MCP, dan hanya muncul untuk aksi destruktif di Level 2.
      3. Tidak dijawab dalam 2 menit berarti ditolak. Hasil tool menyatakan "ditolak user" atau
         "waktu habis", supaya AI tidak mencoba ulang terus-menerus.
- [ ] **Persetujuan tidak bisa diberikan oleh AI sendiri.** Tidak ada parameter seperti
      `confirm: true` di tool. Persetujuan hanya datang dari elicitation (dijawab manusia) atau dari
      dialog Rezure. Persetujuan berlaku untuk satu panggilan saja, tidak disimpan.
- [ ] Ringkasan persetujuan dihitung dari kondisi nyata lewat fungsi baca (ukuran database, ukuran
      folder, versi yang masih dipakai), bukan teks generik. Kontrak: setiap tool destruktif
      memberi fungsi `summary(ctx, args) -> ApprovalSummary`. Isinya diisi di TahapMCP-10.
- [ ] Command `respond_mcp_approval(id, allow)` dan dialog di frontend: nama client, aksi, ringkasan
      dampak, tombol Allow/Deny, hitung mundur 2 menit. Kalau Rezure tertutup ke tray, jendelanya
      dibuka.
- [ ] Hasil persetujuan dicatat di riwayat (TahapMCP-04): tidak perlu / disetujui / ditolak / waktu
      habis.
- [ ] Unit test (dengan client palsu): elicitation diterima/ditolak, fallback dialog saat client
      tidak mendukung, waktu habis setelah 2 menit (jam palsu), L1 tetap `Deny` tanpa menanyakan
      persetujuan, L3 langsung `Allow`, dan argumen `confirm` dari AI diabaikan.

**Selesai bila:** test lolos, dan dialog Rezure muncul dan bekerja untuk tool destruktif contoh.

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
| `install_version` | `destructiveHint: false`, `openWorldHint: true` | `installs::run` (PHP, MariaDB, Node, PostgreSQL, Composer), `msi` (LocalDB) | Job. Download dari katalog yang sudah di-pin, bukan URL bebas |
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
| `set_db_connection_password`, `set_postgres_role_password` | `destructiveHint: true` | `connections::set_connection_password`, `postgres_roles` |
| `submit_ticket` | `openWorldHint: true` | `support::submit` |
| `update_settings` | `destructiveHint: false` | `settings::update`, kecuali `mcp_access` dan pengaturan telemetry (`protected_from`, TahapMCP-03) |

- [ ] Implementasi semua tool di atas dengan metadata `min_level` / `needs_approval_below` dari
      TahapMCP-03.
- [ ] Fungsi `summary` untuk setiap tool destruktif (kontrak dari TahapMCP-09), dihitung dari
      kondisi nyata lewat fungsi baca.
- [ ] Tool yang ternyata belum punya fungsi aksi di `services/` (terlewat di v3.8 dan TahapMCP-02)
      tidak boleh ditulis dulu. Fungsi aksinya dibuat dengan aturan v3.8, baru tool-nya. Tool tidak
      boleh berisi logika aksi.
- [ ] Unit test: setiap tool memanggil fungsi aksinya dengan `Actor::Mcp` (lewat
      `Ctx::for_test`), annotations dan `min_level` sesuai tabel, `free_port` tidak mematikan
      pemegang `Foreign`, `remove_version` menolak runtime selain PHP dengan pesan yang jelas,
      `update_settings` tidak bisa mengubah `mcp_access`, dan ringkasan persetujuan berisi angka
      nyata.

**Selesai bila:** test lolos, dan di app `restart_service` dari Claude Code di level Manage
membuat UI Rezure ikut ter-update dan tercatat di riwayat.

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

- [ ] Implementasi prompts di `services::mcp::prompts`. Teks alurnya di file Markdown yang di-embed
      saat build (`src-tauri/agent-docs/prompts/`), supaya mudah dirawat bersama
      `how-rezure-works.md`.
- [ ] Setiap prompt hanya merujuk ke tool yang ada di level-nya. Prompt Level 2 yang dipanggil di
      Level 1 tidak muncul.
- [ ] Argumen prompt mendukung *completion* MCP (`completion/complete`) untuk `project`,
      `database`, `framework`, dan `port`, kalau library yang dipilih mendukungnya (TahapMCP-01).
- [ ] Setiap prompt menyebutkan bentuk laporan akhir: apa yang ditemukan, apa yang sudah dilakukan,
      apa yang perlu dilakukan user.
- [ ] Unit test: `prompts/list` per level, setiap nama tool yang disebut di teks prompt ada di
      registry dengan `min_level` ≤ level prompt (dicek otomatis dari file Markdown), dan completion
      `project` mengembalikan project yang ada.

**Selesai bila:** test lolos, dan prompt `troubleshoot` muncul sebagai slash command di Claude Code.

## TahapMCP-12 — Panel Settings → MCP, toast, dan Copy config

- [ ] `commands/mcp.rs` dilengkapi (tipis, sesuai aturan v3.8): `mcp_status` (akses, sesi aktif
      beserta nama client-nya, path jembatan dan apakah file-nya ada), `list_mcp_calls`,
      `clear_mcp_calls`, dan `mcp_config_snippets`. `set_mcp_access` sudah ada sejak TahapMCP-03,
      `respond_mcp_approval` sejak TahapMCP-09.
- [ ] **Toast** saat AI bertindak, dari event `activity://new` (v3.8) dengan `Actor::Mcp`. Hanya
      untuk aksi yang mengubah kondisi, bukan untuk tool baca. Contoh: "Claude Code me-restart
      MySQL", dengan link ke riwayat. Aksi beruntun dalam beberapa detik digabung menjadi satu toast
      ("Claude Code melakukan 4 aksi"). Toast untuk aksi destruktif dan share memakai gaya
      peringatan.
- [ ] Panel **Settings → MCP** di frontend (`<script setup>`, store Pinia `mcp` dari TahapMCP-03):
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
- [ ] Tidak ada yang ditulis ke config aplikasi AI. User sendiri yang menempelkan config-nya.
- [ ] Unit test: snippet config untuk path dengan spasi dan backslash menghasilkan JSON yang valid,
      dan toast tidak muncul untuk aktivitas `Actor::Ui`. Jalankan `vite build`, karena handler
      inline berisi lebih dari satu statement lolos dari `vue-tsc` tapi gagal di build.

**Selesai bila:** config dari Copy config bisa langsung dipakai di Claude Desktop, dan toast serta
riwayat muncul saat AI me-restart service.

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

## TahapMCP-14 — Penegakan dan pembersihan

- [ ] Aturan baru di `src-tauri/src/architecture.rs` untuk aturan target v3.9 nomor 1:
      `services/mcp/tools/` tidak memanggil `ops_lock`/`acquire`, `record_activity`, `std::fs`,
      `std::process`, atau `Command`. Dicoba dengan pelanggaran yang disisipkan sementara, dan
      harus gagal dengan menyebut `file:baris`.
- [ ] Test yang membaca registry tool dan prompt: setiap tool punya `min_level`, annotations yang
      konsisten (tool L1 selalu `readOnlyHint: true`, tool destruktif selalu `destructiveHint:
      true`), dan tidak ada tool dengan parameter bernama `confirm`, `force`, `approve`, atau
      sejenisnya (aturan target v3.9 nomor 4).
- [ ] **(Sisa 11)** Ganti sinyal "being … by …" dari `lifecycle::with_service` dengan event baru
      (misalnya `ops://held`, dikirim saat kunci diambil dan dilepas oleh pelaku selain `Ui`), lalu
      hapus event `service://changed` dan penjadwalnya di `useActivity`. Teks "sedang di-restart
      oleh Claude Code" di halaman Services harus tetap muncul selama aksinya berjalan.
- [ ] Daftar command dibandingkan dengan snapshot `commands.txt`: command baru hanya yang di
      `commands/mcp.rs`, dan tidak ada yang hilang atau berganti nama. Snapshot dibuat ulang.
- [ ] Setiap tool dicek manual: satu panggilan ke fungsi aksi atau fungsi baca.

**Selesai bila:** cek otomatis berjalan di `cargo test --lib` dan CI, dan lolos.

## TahapMCP-15 — Dokumentasi

- [ ] `docs/v1/mcp.md` (bahasa Inggris, untuk user): apa itu MCP di Rezure, cara menyalakan, cara
      memasang di tiap aplikasi AI, tabel empat tingkat akses, persetujuan di Manage, daftar tool
      dan prompts, dan troubleshooting ("Rezure is not running", "MCP is turned off", "service
      busy").
- [ ] `src-tauri/agent-docs/how-rezure-works.md`: bagian MCP singkat. Kalau tool Rezure tersedia,
      gunakan tool itu, jangan menebak dari filesystem.
- [ ] `AGENTS.md` (`services::agent_docs`): satu baris status MCP (off / read-only / manage / full),
      supaya agent yang hanya membaca file tahu bahwa tool juga tersedia. Snapshot `agents_md.md`
      dibuat ulang dan diff-nya di-review.
- [ ] `docs/v1/architecture.md`: bagian MCP, berisi diagram di atas, alasan memilih stdio + named
      pipe, keputusan library dari TahapMCP-01, aturan target v3.9, dan kunci resource tambahan dari
      TahapMCP-02. Bagian fungsi aksi, `ops_lock`, dan `activity` sudah ditulis di v3.8.
- [ ] `CONTRIBUTING.md` (file-nya `contributing.md`): butir checklist review untuk tool MCP (satu
      panggilan, metadata level, annotations, tanpa parameter persetujuan, lewat `redact`).
- [ ] `docs/telemetry-contract.md`: action baru `mcp.access_changed` (nilai: off / read_only /
      manage / full). Putuskan juga apakah aksi dengan `Actor::Mcp` ikut tercatat seperti aksi UI
      (misalnya `service.start`), dan kalau iya, apakah ditandai sumbernya. **Nama tool, argumen,
      dan isi panggilan tidak dikirim lewat telemetry.**
- [ ] `README.md` (file-nya `readme.md`): satu baris fitur MCP.

## TahapMCP-16 — Regresi dan rilis

- [ ] Versi dinaikkan ke **3.9.0** di kelima file (lihat bagian atas dokumen).
- [ ] `cargo fmt --check`, `cargo clippy --all-targets`: bersih (crate app dan crate jembatan).
- [ ] `cargo test --lib`: lolos, termasuk test MCP dan `architecture.rs`.
- [ ] `npm run lint`, `vue-tsc --build`, `vite build`, `npm run test:unit`: lolos.
- [ ] CI (`.github/workflows/ci.yml`) ikut membangun dan mengecek crate jembatan.
- [ ] TahapMCP-13: kesembilan skenario sudah dites dan hasilnya dicatat.
- [ ] Tes manual di app (`npm run tauri dev` dan installer hasil `npm run tauri build`):
  - [ ] Default setelah install/upgrade: MCP mati, dan jembatan membalas "MCP is turned off".
  - [ ] Rezure ditutup: jembatan membalas "Rezure is not running".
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
        setelah `service://changed` dihapus (TahapMCP-14).
- [ ] `npm run tauri build` dengan kunci signing updater. Pastikan `rezure-mcp.exe` ikut
      ter-install di samping `rezure.exe`. Lalu publish di dashboard Releases.

### Catatan rilis (untuk dashboard)

```
Rezure 3.9.0

MCP server
- Use Rezure from the AI tools you already have: Claude Desktop, Claude Code,
  Cursor, VS Code and other MCP clients can check your services, projects, PHP
  versions, databases and logs, and help troubleshoot them.
- Off by default. Turn it on in Settings → MCP and pick a level:
  Read-only, Manage (services, versions, new projects, sharing; deleting
  anything asks you first) or Full access.
- Ready-made workflows in your AI tool: troubleshoot, diagnose a project,
  new project, fix a port conflict, adopt a Laragon database, migrate from
  Laragon, and more.
- Long tasks like installing a PHP version run as jobs with progress, shown in
  both Rezure and your AI tool.
- Rezure shows a notice whenever the AI does something, keeps a history of every
  call, and tells the AI when you change something yourself.
- Passwords and secrets are redacted from everything the AI reads.

Also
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

- [ ] Library MCP: `rmcp` atau JSON-RPC sendiri (TahapMCP-01).
- [ ] Apakah jembatan boleh membuka Rezure otomatis kalau Rezure belum jalan? Default v3.9:
      tidak, cukup menampilkan pesan "Open Rezure".
- [ ] Nama Level 2: "Manage" (usulan saat ini).
- [ ] Telemetry untuk aksi dari MCP (TahapMCP-15).
- [ ] Logger file di build rilis. Sekarang log backend hanya ada di build debug. Riwayat SQLite
      sudah cukup untuk panggilan MCP, tapi troubleshooting masalah pipe/jembatan di mesin user akan
      lebih mudah dengan log file.

---

## Hasil per tahap

Diisi saat mengerjakan, sebagai catatan untuk rilis berikutnya.

| Tahap | Status | Catatan |
|---|---|---|
| TahapMCP-01 | Belum | |
| TahapMCP-02 | Belum | |
| TahapMCP-03 | Belum | |
| TahapMCP-04 | Belum | |
| TahapMCP-05 | Belum | |
| TahapMCP-06 | Belum | |
| TahapMCP-07 | Belum | |
| TahapMCP-08 | Belum | |
| TahapMCP-09 | Belum | |
| TahapMCP-10 | Belum | |
| TahapMCP-11 | Belum | |
| TahapMCP-12 | Belum | |
| TahapMCP-13 | Belum | |
| TahapMCP-14 | Belum | |
| TahapMCP-15 | Belum | |
| TahapMCP-16 | Belum | |

## Hasil tes skenario

Diisi di TahapMCP-13.

| # | Level | Tool yang dipanggil | Diagnosis benar? | Jumlah panggilan | Perbaikan yang dilakukan |
|---|---|---|---|---|---|
| 1 | | | | | |
| 2 | | | | | |
| 3 | | | | | |
| 4 | | | | | |
| 5 | | | | | |
| 6 | | | | | |
| 7 | | | | | |
| 8 | | | | | |
| 9 | | | | | |

## Ditunda

- [ ] Jalur HTTP (Streamable HTTP di `127.0.0.1`) sebagai jalur masuk kedua, kalau ada aplikasi AI
      yang tidak mendukung stdio.
- [ ] Panel chat AI di dalam Rezure (user pakai API key sendiri), memakai tool yang sama.
- [ ] Wizard yang mendeteksi aplikasi AI yang ter-install, dan menampilkan config yang relevan saja.
- [ ] Hapus versi Node, PostgreSQL, MariaDB, dan Composer. Belum bisa dari UI juga. Kalau
      ditambahkan, lewat `installs::remove` dulu di UI, baru ikut ke `remove_version`.
- [ ] Cek update Rezure lewat MCP (updater ada di frontend, belum ada fungsinya di `services/`).
