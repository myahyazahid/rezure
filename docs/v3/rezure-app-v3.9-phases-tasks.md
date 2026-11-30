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
| Buffer log di Rust (TahapFND-12) | `read_log` |
| Sinkron UI dari aktivitas (TahapFND-13) | UI Rezure ikut ter-update saat AI bertindak |

Tidak ada logika aksi yang ditulis ulang di layer MCP.

**Versi:** dinaikkan dari 3.8.x ke **3.9.0** di semua tempat yang menyimpan versi app:
`package.json`, `package-lock.json` (root dan `packages[""]`), `src-tauri/Cargo.toml`,
`src-tauri/Cargo.lock` (entri `rezureapp`), dan `src-tauri/tauri.conf.json`.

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
| Tingkat akses | **Off / Level 1 Read-only / Level 2 Manage / Level 3 Full access**. Detailnya di Fase 3.9.3 |
| Tidak ada tool yang ditutup total | Setiap command bisa diakses di salah satu level. Yang membedakan hanya level minimal, dan apakah perlu persetujuan |
| Konfirmasi aksi biasa | Diserahkan ke aplikasi AI, sama seperti MCP lain. Setiap tool diberi *tool annotations* (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) |
| Aksi destruktif di Level 2 | Bisa dipanggil, tapi **wajib persetujuan user** untuk setiap panggilan (Fase 3.9.3) |
| Toast | Rezure menampilkan pemberitahuan setiap kali AI bertindak. Ini bukan konfirmasi |
| Catatan riwayat | Setiap panggilan tool dicatat dan bisa dilihat di Rezure |
| Aksi yang lama | Pola job ditambah notifikasi progres MCP (Fase 3.9.6) |
| Aksi user di UI | Diteruskan ke AI, supaya AI tahu apa yang berubah dan tidak bekerja dengan data yang sudah basi (Fase 3.9.7) |
| Transport | stdio ke jembatan `rezure-mcp.exe`, lalu named pipe ke Rezure. **Tidak ada port TCP** |
| Lokasi logika | Logika protokol MCP ada di dalam Rezure yang sedang jalan. Logika aksi ada di `services/` (v3.8). Jembatannya hanya meneruskan byte |
| Tool "bisa apa saja" | **Tidak ada.** Tidak ada shell bebas, tidak ada baca/tulis file bebas, dan tidak ada edit config dalam bentuk teks bebas. Pola `use_figma` (Figma) dan `execute_blender_code` (Blender MCP) sengaja tidak ditiru: Rezure menyentuh OS langsung, tanpa sandbox dan tanpa undo |
| Pendaftaran ke aplikasi AI | Lewat tombol **Copy config** saja. Rezure tidak menulis ke file config aplikasi AI, sama seperti aturan `agent_docs` |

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

---

## Fase 3.9.1 — Inti MCP dan named pipe

- [ ] Pilih library MCP untuk Rust. Kandidat utama: SDK resmi `rmcp`
      (`modelcontextprotocol/rust-sdk`). Cek dulu versinya dan dukungannya untuk: transport kustom
      (stream named pipe), tool annotations, `notifications/tools/list_changed` dan
      `prompts/list_changed`, `notifications/progress`, langganan resource
      (`resources/subscribe`), *elicitation*, *roots*, dan *completion*. Kalau tidak cocok,
      implementasi JSON-RPC sendiri cukup kecil untuk subset yang dipakai.
- [ ] `services::mcp::pipe`: listener `\\.\pipe\rezure-mcp-<username>` dengan
      `FILE_FLAG_FIRST_PIPE_INSTANCE` untuk instance pertama, supaya proses lain tidak bisa
      mendahului membuat pipe dengan nama yang sama. Security descriptor hanya mengizinkan SID user
      yang sedang login. Beberapa koneksi sekaligus didukung, satu sesi MCP per koneksi.
- [ ] Pipe hanya dibuka kalau akses ≠ Off. Kalau akses diubah ke Off, semua sesi yang sedang
      jalan ditutup.
- [ ] `initialize` mengembalikan `instructions` tingkat server. Isinya pendek: Rezure bukan
      Laragon/XAMPP, panggil `get_status` dulu sebelum troubleshooting, jangan mencari di
      `C:\laragon` atau `C:\xampp`, jangan mematikan proses sendiri tapi gunakan tool Rezure,
      perhatikan field `changes` di setiap hasil tool (Fase 3.9.7), dan baca resource panduan untuk
      detail.
- [ ] Resources:
      - `rezure://guide`: `how-rezure-works.md` yang sudah ada (embed yang sama dengan
        `agent_docs`, `{{home}}`/`{{version}}` diisi).
      - `rezure://machine`: isi `AGENTS.md` saat itu (render yang sama dengan `agent_docs`).
      - `rezure://status`: ringkasan status yang bisa dilanggan (Fase 3.9.7).
- [ ] Semua error tool dikembalikan sebagai hasil tool dengan `isError: true` dan pesan dari
      `AppError`, bukan dengan memutus koneksi.
- [ ] Logging lewat `tracing` (sesi dibuka/ditutup, tool dipanggil). Argumen tool tidak di-log
      mentah, harus lewat `redact` dulu.
- [ ] Unit test: handshake `initialize`, `tools/list` dan `prompts/list` per tingkat akses,
      panggilan tool di atas level ditolak, dan `list_changed` terkirim saat akses diganti.

## Fase 3.9.2 — Jembatan `rezure-mcp.exe`

- [ ] Crate kecil terpisah, misalnya `src-tauri/mcp-bridge/`, sebagai anggota workspace atau crate
      sendiri. Crate ini **tidak** bergantung pada `rezureapp_lib`, supaya tidak ikut membawa Tauri.
      Dependensinya cukup std dan API named pipe Windows. Subsystem console.
- [ ] Didaftarkan sebagai Tauri sidecar (`bundle.externalBin`), sehingga ter-install di samping
      `rezure.exe`. Ini binary buatan sendiri berukuran ratusan KB, bukan binary pihak ketiga, jadi
      tidak melanggar aturan "jangan bundle binary besar".
- [ ] Perilakunya **hanya meneruskan byte**: stdin ke pipe, dan pipe ke stdout. Tidak mem-parse
      MCP, sehingga jembatan tidak perlu di-update saat tool berubah.
- [ ] Sebelum meneruskan, cek bahwa proses pemilik pipe memang Rezure: ambil PID-nya lewat
      `GetNamedPipeServerProcessId`, lalu bandingkan path exe-nya dengan `rezure.exe` di folder
      yang sama dengan jembatan. Kalau tidak cocok, tolak.
- [ ] Kalau pipe tidak ada, jembatan tetap menjawab `initialize` dengan server minimal yang
      mengembalikan error jelas di setiap panggilan. Pesannya dibedakan:
      - Rezure tidak jalan: "Rezure is not running. Open Rezure and try again."
      - MCP mati: "MCP is turned off in Rezure (Settings → MCP)."
      Pengecualian ini satu-satunya bagian jembatan yang mengerti MCP, dan sengaja dibuat sekecil
      mungkin.
- [ ] Tidak ada jendela console yang muncul saat dijalankan oleh aplikasi AI. Cek di Claude
      Desktop dan Cursor.

## Fase 3.9.3 — Tingkat akses dan persetujuan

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
| Baca (Fase 3.9.4) | ✓ | ✓ | ✓ |
| Kelola: service, versi, install, project, share, `free_port` terbatas (Fase 3.9.5) | — | ✓ | ✓ |
| Destruktif: drop/hapus/remove/recreate (Fase 3.9.5) | — | ✓ dengan persetujuan | ✓ |
| Data keluar dan rahasia: export/import, password, kirim tiket (Fase 3.9.5) | — | — | ✓ |

- [ ] Level 1 **tidak** bisa memanggil aksi destruktif, bahkan dengan persetujuan. Kalau bisa, nama
      "Read-only" tidak lagi bisa dipercaya.
- [ ] Mekanisme persetujuan di Level 2 (`services::mcp::approval`):
      1. Kalau aplikasi AI mendukung **elicitation MCP** (terlihat dari capabilities saat
         `initialize`), Rezure mengirim `elicitation/create`. Isinya ringkasan aksi dan dampaknya
         (misalnya "Drop database `shop_dev` (124 MB, 38 tabel)"). Pertanyaannya muncul di
         aplikasi AI.
      2. Kalau aplikasi AI tidak mendukung elicitation, dialog persetujuan muncul di Rezure (jendela
         dibawa ke depan, ditambah notifikasi Windows). Ini satu-satunya dialog konfirmasi Rezure
         untuk MCP, dan hanya muncul untuk aksi destruktif di Level 2.
      3. Tidak dijawab dalam 2 menit berarti ditolak. Hasil tool menyatakan "ditolak user" atau
         "waktu habis", supaya AI tidak mencoba ulang terus-menerus.
- [ ] **Persetujuan tidak bisa diberikan oleh AI sendiri.** Tidak ada parameter seperti
      `confirm: true` di tool. Persetujuan hanya datang dari elicitation (dijawab manusia) atau dari
      dialog Rezure.
- [ ] **AI tidak bisa menaikkan levelnya sendiri.** `services::settings::update` dengan
      `Actor::Mcp` tidak bisa mengubah `mcp_access` dan pengaturan telemetry, memakai penanda field
      yang disiapkan di v3.8. Field itu diabaikan dan dilaporkan sebagai ditolak.
- [ ] Setiap tool punya metadata `min_level` dan `needs_approval_below`. Penyaringan `tools/list`
      dan pengecekan saat dipanggil sama-sama membaca metadata ini, supaya keduanya tidak bisa
      berbeda.

## Fase 3.9.4 — Tool Level 1 (baca)

Semua tool di bagian ini memakai `readOnlyHint: true`, dan hanya memanggil fungsi baca tanpa efek
samping (aturan target v3.8 nomor 4). Contohnya, `list_projects` memanggil
`services::projects::list`, bukan `refresh_and_list`, supaya AI di Read-only tidak me-reload nginx.

| Tool | Isi | Sumber |
|---|---|---|
| `get_status` | Ringkasan: service dan statusnya (termasuk siapa yang sedang mengoperasikannya), versi aktif PHP/Node/Composer/PostgreSQL, profil database aktif, dev server yang jalan, status share, job yang sedang jalan | `ServiceManager`, `dev_servers`, `share`, `db_profiles`, `ops_lock` |
| `list_projects` | Project, domain, path, framework, docroot, versi PHP yang melayani | `services::projects::list` |
| `diagnose_project` | Diagnosis per project, berupa temuan plus saran langkah | `services::php::diagnose_project` |
| `run_doctor` | Pemeriksaan menyeluruh | `services::doctor` |
| `list_php_versions` | Versi PHP ter-install, versi aktif, extension, status PATH, status TLS | `services::php`, `php_ext`, `php_path`, `ca_bundle` |
| `list_available_versions` | Versi yang bisa di-install (PHP, MariaDB, Node, PostgreSQL, Composer, LocalDB) | `*_catalog`, `msi` |
| `list_db_profiles` | Profil database, profil aktif, datadir milik tool lain yang terdeteksi | `services::db_profiles::{list, detect}` |
| `database_info` | Info server database, daftar database, dan collation | `services::database` |
| `localdb_health` | Kesehatan SQL Server LocalDB | `services::localdb_health` |
| `port_holder` | Proses yang memegang port tertentu, dan apakah proses itu milik Rezure | `services::ports` |
| `list_db_connections` | Koneksi tersimpan, **tanpa password** | `services::connections` |
| `list_project_templates` | Template untuk project baru | `services::scaffold`, `frameworks` |
| `read_log` | Bagian akhir log service atau dev server (nginx, php, mysql/mariadb, postgres, dev server per project), dengan level per baris | `services::logs` (TahapFND-12) |
| `get_job`, `list_jobs` | Status job (Fase 3.9.6) | baru |
| `storage_paths` | Lokasi folder Rezure | `utils::paths` |

- [ ] Implementasi setiap tool di `services::mcp::tools`. Output berupa JSON terstruktur yang sudah
      diolah, bukan dump mentah, supaya AI tidak perlu menebak.
- [ ] Parameter `project` di semua tool bersifat opsional kalau aplikasi AI mengirim *roots*.
      `services::mcp::roots` mencocokkan folder workspace dengan path project Rezure (termasuk
      project yang di-link dari luar Rezure home). Kalau tidak ada yang cocok, atau ada lebih dari
      satu yang cocok, tool menjawab dengan daftar pilihan, bukan menebak.
- [ ] `read_log`: parameter `source` diambil dari daftar sumber `services::logs` (bukan path
      bebas), `project` (harus project yang terdaftar), `lines` (maksimal 300, default 100), dan
      `level` opsional (misalnya hanya error). Yang dibaca ditentukan Rezure, bukan oleh AI.
- [ ] `services::mcp::redact`: sensor nilai yang mirip password, token, dan connection string di
      setiap output tool, termasuk log. Baris `.env` dengan key `*PASSWORD*`, `*SECRET*`, `*KEY*`,
      dan `*TOKEN*` ditampilkan dengan nilai `[redacted]`. Password dari `services::secrets` tidak
      pernah keluar lewat tool baca. Tool Level 3 yang memang mengurus password (Fase 3.9.5) hanya
      *menyetel* password, tidak *membacanya*.
- [ ] Semua parameter yang merujuk ke objek Rezure (project, profil, service, versi) melewati
      resolver dari TahapFND-06. Nilai yang tidak dikenal ditolak dengan pesan yang menyebut
      pilihan yang valid. Pesan ini diteruskan apa adanya ke AI.
- [ ] Unit test: redaction (password di log, `.env`, DSN), pencocokan roots (cocok, tidak cocok,
      ganda), `read_log` menolak project tidak dikenal, `lines` dibatasi, dan `list_projects`
      tidak memicu reload nginx.

## Fase 3.9.5 — Tool Level 2 dan Level 3

Semua tool di bagian ini memanggil fungsi aksi v3.8 dengan `Actor::Mcp { client }`, sehingga
resolver, `ops_lock`, aktivitas, telemetry, dan sinkron UI (TahapFND-13) berjalan sama seperti dari
UI. Hasilnya
berupa kondisi setelah aksi (misalnya status service setelah restart), bukan sekadar "ok". Kalau
service sedang dioperasikan pihak lain, hasilnya `ServiceBusy` dari v3.8, lengkap dengan siapa dan
sejak kapan.

### Kelola (Level 2 dan 3, tanpa persetujuan)

| Tool | Annotations | Fungsi aksi | Catatan |
|---|---|---|---|
| `start_service`, `stop_service`, `restart_service` | `destructiveHint: false`, `idempotentHint: true` | `services::lifecycle` | |
| `force_stop_service` | `destructiveHint: true` | `services::lifecycle::force_stop` | Hanya service milik Rezure. Untuk database, hasilnya menyebut bahwa datadir akan butuh crash recovery |
| `start_dev_server`, `stop_dev_server` | `destructiveHint: false`, `idempotentHint: true` | `services::dev_servers` | |
| `free_port` | `destructiveHint: true` | `services::ports` | **Terbatas:** hanya mematikan proses yang dikenal Rezure (nginx, php-cgi, mysqld/mariadbd, postgres, dev server Rezure). Proses lain cuma dilaporkan, misalnya "port 80 dipegang IIS (`w3svc`), matikan manual" |
| `set_active_version` | `destructiveHint: false`, `idempotentHint: true` | `services::{php, node, postgres}::switch_active`, Composer | Parameter `runtime` berupa enum |
| `set_project_php_version`, `set_project_node_version`, `set_project_framework` | `destructiveHint: false`, `idempotentHint: true` | `services::projects` | |
| `set_php_extension` | `destructiveHint: false`, `idempotentHint: true` | `services::php_ext_toggle` | |
| `install_php_extension` | `destructiveHint: false` | `services::php_ext` | Job |
| `install_version` | `destructiveHint: false`, `openWorldHint: true` | `services::binaries::install` dan sejenisnya | Job. Download dari katalog yang sudah di-pin, bukan URL bebas |
| `create_project` | `destructiveHint: false`, `openWorldHint: true` | `services::scaffold` / `projects` | Job. Nama project disanitasi seperti di UI |
| `link_project`, `unlink_project` | `destructiveHint: false` | `services::projects` | `unlink` tidak menghapus file |
| `sync_hosts` | `destructiveHint: false`, `idempotentHint: true` | `services::hosts` | UAC tetap muncul. Kalau UAC dibatalkan, hasilnya error yang jelas |
| `create_database` | `destructiveHint: false` | `services::database` | |
| `create_postgres_role` | `destructiveHint: false` | `services::postgres_roles` | |
| `switch_db_profile`, `use_local_db_profile`, `add_db_profile` | `destructiveHint: false` | `services::db_profiles` | Termasuk rollback dan pengecekan versi datadir dari v3.8 |
| `use_db_connection`, `add_db_connection`, `test_db_connection` | `destructiveHint: false` | `services::connections` | `add` tanpa password. Password disetel lewat tool Level 3 |
| `enable_php_path`, `disable_php_path` | `destructiveHint: false`, `idempotentHint: true` | `services::php_path` | |
| `share_project`, `stop_sharing` | `openWorldHint: true` | `services::share` | Hasilnya menyebut URL publik dan bahwa situs bisa diakses siapa saja yang punya link |
| `install_dev_dependencies`, `stop_all_dev_servers` | `destructiveHint: false` | `services::dev_servers` | Job untuk install |
| `cancel_job` | `destructiveHint: false` | `services::mcp::jobs` → `CancelToken` (TahapFND-05) | Hanya untuk job yang bisa dibatalkan (download, export) |

### Destruktif (Level 3 langsung, Level 2 dengan persetujuan)

| Tool | Annotations | Fungsi aksi | Isi ringkasan persetujuan |
|---|---|---|---|
| `drop_database` | `destructiveHint: true` | `services::database` | Nama, ukuran, jumlah tabel |
| `delete_project` | `destructiveHint: true` | `services::projects::delete` | Path, ukuran folder, apakah ada `.git` |
| `drop_postgres_role` | `destructiveHint: true` | `services::postgres_roles` | Nama role, database yang dimilikinya |
| `remove_version` | `destructiveHint: true` | `services::php` dan sejenisnya | Versi, project yang masih memakainya |
| `remove_db_profile`, `remove_db_connection` | `destructiveHint: true` | `services::db_profiles`, `connections` | Profil/koneksi. Datadir tidak dihapus |
| `recreate_localdb_instance`, `switch_localdb_release` | `destructiveHint: true` | `services::mssql_localdb` | Database yang akan di-detach |

### Data keluar dan rahasia (hanya Level 3)

| Tool | Annotations | Fungsi aksi |
|---|---|---|
| `export_database` | `destructiveHint: false` | `services::database` (job) |
| `import_sql` | `destructiveHint: true` | `services::database` (job). Hanya file `.sql` yang path-nya diberikan user lewat AI. Rezure memastikan file ada dan ekstensinya `.sql` |
| `set_db_connection_password`, `set_postgres_role_password` | `destructiveHint: true` | `services::secrets`, `postgres_roles` |
| `submit_ticket` | `openWorldHint: true` | `services::support` |
| `update_settings` | `destructiveHint: false` | `services::settings::update`, kecuali `mcp_access` dan pengaturan telemetry |

- [ ] Implementasi semua tool di atas dengan metadata `min_level` / `needs_approval_below` dari
      Fase 3.9.3.
- [ ] Ringkasan persetujuan untuk tool destruktif dihitung dari kondisi nyata (ukuran database,
      ukuran folder, versi yang masih dipakai), bukan teks generik.
- [ ] `free_port`: daftar proses milik Rezure diambil dari PID yang dicatat `ServiceManager`/dev
      server, bukan dari nama exe saja. `nginx.exe` milik Laragon tidak boleh ikut dimatikan.
- [ ] Kalau ada tool yang ternyata belum punya fungsi aksi di `services/` (terlewat di v3.8),
      fungsi aksinya dibuat dulu dengan aturan v3.8, baru tool-nya. Tool tidak boleh berisi logika
      aksi.

## Fase 3.9.6 — Job dan progres untuk aksi yang lama

Aplikasi AI memberi batas waktu untuk setiap panggilan tool. Install versi, `create_project`,
export/import, dan start database bisa lebih lama dari batas itu.

- [ ] `services::mcp::jobs` di atas `Progress` dan `CancelToken` dari v3.8 (TahapFND-05). Id job
      sama dengan `operation_id` milik `Progress`, sehingga UI dan AI melihat operasi yang sama.
      Tool yang bisa lama menunggu sampai ±5
      detik. Kalau sudah selesai, hasilnya langsung dikembalikan. Kalau belum, tool mengembalikan
      `{ "job_id": …, "status": "running" }`.
- [ ] Kalau aplikasi AI mengirim `progressToken`, Rezure mengirim `notifications/progress`
      (persentase download, langkah `composer create-project`, dan sebagainya) selama job berjalan.
      Kedua mekanisme dipakai bersamaan, karena tidak semua aplikasi AI memakai progres untuk
      memperpanjang batas waktu.
- [ ] `get_job(job_id)`: status (`running` / `succeeded` / `failed` / `cancelled` /
      `interrupted_by_user`), progres, hasil akhir atau error. `list_jobs`: job milik sesi ini.
- [ ] Job juga tampil di UI Rezure sama seperti progres install yang sudah ada, dengan label
      "oleh <nama client>".
- [ ] Job disimpan di memori saja. Hasil job yang sudah selesai disimpan 30 menit, lalu dibuang.
- [ ] Unit test: job selesai cepat (tanpa `job_id`), job lama, progres terkirim, dan job dibatalkan.

## Fase 3.9.7 — Laporan perubahan ke AI

Antrean operasi, `Actor`, dan aliran aktivitas sudah tersedia dari v3.8. Fase ini meneruskannya ke
AI.

- [ ] **Field `changes` di setiap hasil tool** (`services::mcp::changes`). Isinya aktivitas oleh
      pelaku *lain* (user, supervisor, atau aplikasi AI lain) sejak panggilan terakhir sesi ini,
      diambil dari `services::activity`. Contoh: "user menghentikan MySQL dari Rezure 12 detik lalu"
      atau "supervisor me-restart php-cgi setelah crash". Ini yang paling bisa diandalkan, karena
      langsung masuk ke konteks model. Maksimal 20 entri, sisanya diringkas.
- [ ] **Langganan resource `rezure://status`.** Rezure mengirim `notifications/resources/updated`
      saat aliran aktivitas mencatat perubahan status, untuk aplikasi AI yang mendukungnya.
- [ ] **Job yang dihentikan user** (misalnya user menekan Stop saat AI sedang start) berstatus
      `interrupted_by_user`, lengkap dengan aksi user-nya.
- [ ] `ServiceBusy` dari v3.8 diterjemahkan menjadi pesan yang jelas untuk AI, misalnya "MySQL
      sedang di-stop oleh user dari Rezure (3 detik lalu). Tunggu, atau tanyakan ke user."
- [ ] Instruksi server (Fase 3.9.1) meminta AI membaca `changes` sebelum melanjutkan rencana, dan
      tidak mengulang aksi yang baru saja dibatalkan user tanpa bertanya.

## Fase 3.9.8 — Prompts (slash command)

MCP *prompts* muncul sebagai slash command di aplikasi AI (format namanya tergantung aplikasi,
misalnya `/mcp__rezure__troubleshoot` di Claude Code). Setiap prompt berisi alur kerja baku:
urutan tool yang dipanggil, apa yang dicek, dan bentuk laporan akhir. Dengan begitu kualitas hasil
tidak bergantung pada AI yang kebetulan memilih urutan yang benar. Prompts disaring per level sama
seperti tools.

| Prompt | Argumen | Level | Alur |
|---|---|---|---|
| `troubleshoot` | `symptom` (opsional) | 1 | `get_status` → `run_doctor` → `read_log` pada service yang bermasalah → diagnosis berurutan dari yang paling mungkin → saran langkah. Di Level 2+, tawarkan perbaikan |
| `diagnose-project` | `project` (opsional, roots) | 1 | `diagnose_project` → cek versi PHP vs `composer.json` → cek database di `.env` vs profil aktif → cek log dev server/nginx |
| `health-check` | — | 1 | Laporan kesehatan menyeluruh: service, port, versi, disk LocalDB, sertifikat/TLS PHP, update yang tersedia |
| `explain-setup` | — | 1 | Orientasi untuk user baru: apa yang berjalan, di mana foldernya, project apa saja dan URL-nya, cara kerja php.ini tiga lapis |
| `configure-env` | `project` (opsional), `framework` (opsional) | 1 | Menghasilkan nilai `.env` yang benar (`DB_HOST`, `DB_PORT`, `DB_USERNAME`, `APP_URL`, mail ke Mailpit) dari kondisi Rezure. AI di workspace yang menulis file `.env`, Rezure hanya memberi nilainya |
| `fix-port-conflict` | `port` | 2 | `port_holder` → kalau proses milik Rezure, `free_port`. Kalau bukan, jelaskan cara menghentikannya atau tawarkan ganti port |
| `match-php-version` | `project` (opsional) | 2 | Baca constraint PHP dari `composer.json` → bandingkan dengan versi ter-install → `install_version` kalau perlu → `set_project_php_version` |
| `new-project` | `framework`, `name`, `php` (opsional) | 2 | `list_project_templates` → cek versi PHP/Node yang dibutuhkan → `create_project` (job) → `sync_hosts` → `configure-env` → buka URL |
| `adopt-database` | `path` (opsional) | 2 | `detect_db_profiles` → kalau datadir ada di luar lokasi standar (misalnya Laragon di `D:\`), cari `my.ini` dan baris `datadir=` → pastikan versi binary cocok → `add_db_profile` → `switch_db_profile` |
| `migrate-from-laragon` | `laragon_path` (opsional) | 2 | Inventaris project, versi PHP, dan datadir Laragon → `link_project` per project → `adopt-database` → `match-php-version` per project → laporan apa yang sudah dan belum dipindah |
| `share-project` | `project` (opsional) | 2 | Pastikan project berjalan → peringatkan bahwa situs akan publik → `share_project` → berikan URL dan cara menghentikannya |
| `backup-database` | `database` | 3 | `database_info` → `export_database` (job) → laporkan lokasi file dump |
| `reset-database` | `database` | 2 (persetujuan) / 3 | Tawarkan `backup-database` dulu (Level 3) → `drop_database` → `create_database`. Di Level 2, persetujuan berlaku untuk drop |

- [ ] Implementasi prompts di `services::mcp::prompts`. Teks alurnya di file Markdown yang di-embed
      saat build (`src-tauri/agent-docs/prompts/`), supaya mudah dirawat bersama
      `how-rezure-works.md`.
- [ ] Argumen prompt mendukung *completion* MCP (`completion/complete`) untuk `project`,
      `database`, `framework`, dan `port`, kalau library yang dipilih mendukungnya.
- [ ] Setiap prompt menyebutkan bentuk laporan akhir: apa yang ditemukan, apa yang sudah dilakukan,
      apa yang perlu dilakukan user.

## Fase 3.9.9 — Settings, toast, catatan riwayat, dan Copy config

- [ ] `Settings::mcp_access`: `Off` (default) / `ReadOnly` / `Manage` / `Full`. Disimpan di config
      dan dimuat ke AppState seperti setting lain. Saat berubah, pipe dibuka atau ditutup, dan sesi
      yang sedang jalan menerima `notifications/tools/list_changed` dan `prompts/list_changed`.
- [ ] `commands/mcp.rs` (tipis, sesuai aturan v3.8): `mcp_status` (akses, sesi aktif beserta nama
      client-nya, path jembatan), `set_mcp_access`, `list_mcp_calls`, `clear_mcp_calls`,
      `mcp_config_snippets`, `respond_mcp_approval`.
- [ ] Catatan riwayat di SQLite lewat migration baru (`rusqlite_migration`, `src-tauri/src/db/`).
      Isinya: waktu, nama client (dari `clientInfo` saat `initialize`), id sesi, tool, ringkasan
      argumen yang sudah disensor, persetujuan (tidak perlu / disetujui / ditolak / waktu habis),
      hasil (ok/error dan pesannya), dan durasi. Disimpan maksimal 1.000 baris terakhir.
- [ ] **Toast** saat AI bertindak, dari event `activity://new` (v3.8) dengan `Actor::Mcp`. Hanya
      untuk aksi yang mengubah kondisi, bukan untuk tool baca. Contoh: "Claude Code me-restart
      MySQL", dengan link ke riwayat. Aksi beruntun dalam beberapa detik digabung menjadi satu toast
      ("Claude Code melakukan 4 aksi"). Toast untuk aksi destruktif dan share memakai gaya
      peringatan.
- [ ] Dialog persetujuan (cadangan kalau aplikasi AI tidak mendukung elicitation, Fase 3.9.3):
      nama client, aksi, ringkasan dampak, tombol Allow/Deny, hitung mundur 2 menit.
- [ ] Panel **Settings → MCP** di frontend (`<script setup>`, store Pinia `mcp`):
      - Pilihan Off / Read-only / Manage / Full access, dengan penjelasan singkat per level. Manage
        menyebut bahwa aksi destruktif meminta persetujuan. Full access menyebut bahwa semua aksi,
        termasuk hapus database dan export data, bisa langsung dijalankan AI tanpa persetujuan dari
        Rezure.
      - Status: jembatan ditemukan atau tidak, sesi aktif beserta nama client-nya.
      - **Copy config** per aplikasi: Claude Desktop (`claude_desktop_config.json`), Claude Code
        (`claude mcp add rezure -- "<path>\rezure-mcp.exe"`), Cursor (`.cursor/mcp.json`), dan VS
        Code (`.vscode/mcp.json`). Path jembatan diisi otomatis dan di-escape dengan benar untuk
        JSON.
      - Tabel riwayat panggilan, dengan tombol hapus riwayat.
- [ ] Tidak ada yang ditulis ke config aplikasi AI. User sendiri yang menempelkan config-nya.

## Fase 3.9.10 — Skenario tes troubleshooting

Kualitas deskripsi tool, instruksi server, dan prompts menentukan apakah AI benar-benar bisa
membantu. Sebelum rilis, setiap skenario dites di Claude Code, minimal di Level 1 dan Level 2.
Hasilnya dicatat: tool apa yang dipanggil, apakah sampai ke diagnosis yang benar, dan berapa
banyak panggilan yang dibutuhkan.

| # | Skenario | Diagnosis yang diharapkan |
|---|---|---|
| 1 | Port 80 dipegang IIS atau Skype | `port_holder` menunjuk proses luar. AI tidak memakai `free_port`, tapi menjelaskan cara menghentikannya |
| 2 | Datadir Laragon di `D:\` dibuka dengan versi MySQL yang salah | AI menemukan `my.ini`, membaca `datadir=`, dan memperingatkan soal versi sebelum `add_db_profile` |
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

## Fase 3.9.11 — Dokumentasi dan panduan agent

- [ ] `docs/v1/mcp.md` (bahasa Inggris, untuk user): apa itu MCP di Rezure, cara menyalakan, cara
      memasang di tiap aplikasi AI, tabel empat tingkat akses, persetujuan di Manage, daftar tool
      dan prompts, dan troubleshooting ("Rezure is not running", "MCP is turned off", "service
      busy").
- [ ] `src-tauri/agent-docs/how-rezure-works.md`: bagian MCP singkat. Kalau tool Rezure tersedia,
      gunakan tool itu, jangan menebak dari filesystem.
- [ ] `AGENTS.md` (`services::agent_docs`): satu baris status MCP (off / read-only / manage / full),
      supaya agent yang hanya membaca file tahu bahwa tool juga tersedia.
- [ ] `docs/architecture.md`: bagian MCP, berisi diagram di atas dan alasan memilih stdio + named
      pipe. Bagian fungsi aksi, `ops_lock`, dan `activity` sudah ditulis di v3.8.
- [ ] `docs/telemetry-contract.md`: action baru `mcp.access_changed` (nilai: off / read_only /
      manage / full). Putuskan juga apakah aksi dengan `Actor::Mcp` ikut tercatat seperti aksi UI
      (misalnya `service.start`), dan kalau iya, apakah ditandai sumbernya. **Nama tool, argumen,
      dan isi panggilan tidak dikirim lewat telemetry.**
- [ ] `README.md`: satu baris fitur MCP.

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
- **Persetujuan tidak bisa dipalsukan AI** (Fase 3.9.3), dan **AI tidak bisa menaikkan levelnya
  sendiri**.
- **Batas proses:** hanya proses milik user Windows yang sama yang bisa membuka pipe. Proses
  lain milik user yang sama tetap bisa, dan itu batas yang sama dengan semua MCP server lokal lain.
- **Tidak ada input yang langsung masuk ke shell atau config.** Semua parameter dicocokkan dengan
  objek yang dikenal Rezure (aturan CLAUDE.md). Download hanya dari katalog yang sudah di-pin.

## Keputusan terbuka

- [ ] Apakah jembatan boleh membuka Rezure otomatis kalau Rezure belum jalan? Default v3.9:
      tidak, cukup menampilkan pesan "Open Rezure".
- [ ] Nama Level 2: "Manage" (usulan saat ini).
- [ ] Telemetry untuk aksi dari MCP (Fase 3.9.11).

---

## Persiapan rilis

- [ ] `cargo fmt --check`, `cargo clippy --all-targets`: bersih (crate app dan crate jembatan).
- [ ] `cargo test --lib`: lolos, termasuk test MCP.
- [ ] `npm run lint`, `vue-tsc --build`, `vite build`: lolos.
- [ ] Cek: tidak ada logika aksi di `services/mcp/tools/`. Setiap tool memanggil satu fungsi aksi.
- [ ] Fase 3.9.10: kesembilan skenario sudah dites dan hasilnya dicatat.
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
        AI, `get_job` mengembalikan hasil akhir.
  - [ ] `read_log` pada log yang berisi password: nilainya tersensor.
  - [ ] `free_port` pada port yang dipegang `nginx.exe` milik Laragon: tidak dimatikan, hanya
        dilaporkan.
  - [ ] Ganti ke Off saat sesi jalan: sesi ditutup, dan panggilan berikutnya mendapat pesan "turned
        off".
  - [ ] Dua aplikasi AI tersambung bersamaan: keduanya berjalan, riwayat mencatat nama client
        masing-masing, dan aksi satu client muncul di `changes` client lain.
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
```

## Ditunda

- [ ] Jalur HTTP (Streamable HTTP di `127.0.0.1`) sebagai jalur masuk kedua, kalau ada aplikasi AI
      yang tidak mendukung stdio.
- [ ] Panel chat AI di dalam Rezure (user pakai API key sendiri), memakai tool yang sama.
- [ ] Wizard yang mendeteksi aplikasi AI yang ter-install, dan menampilkan config yang relevan saja.
