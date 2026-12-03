# Rezure (Desktop App) — v3.9.1: Redis sebagai service

> **Update 2026-12-03: ikut rilis 3.9.0.** Maintainer memutuskan Redis tidak menunggu rilis
> terpisah karena user membutuhkannya sekarang. Semua tahap di bawah dikerjakan di branch
> `V3.9` dan dirilis sebagai bagian dari **3.9.0**. Nama "3.9.1" dan kode TahapRDS dipertahankan
> sebagai nama rencana kerja saja. Hasilnya ada di "Hasil per tahap".

Rencana awalnya rilis kecil sesudah 3.9.0. Rezure bisa menjalankan **server Redis** sendiri, di halaman Services,
di `127.0.0.1:6379`, dikelola seperti MariaDB atau Mailpit: download yang dipin dan dicek
checksum-nya, start/stop/restart, log, deteksi port bentrok, dan bisa dipakai dari MCP.

**Prasyarat:** v3.9.0 (MCP) sudah dirilis. Redis dipanggil lewat fungsi aksi yang sama dengan
service lain (`lifecycle::start/stop/restart`, `Actor::Ui` atau `Actor::Mcp`), jadi MCP, toast,
riwayat, dan telemetry ikut tanpa kode baru di layer MCP.

**Versi:** ~~dinaikkan ke 3.9.1~~. **Tetap 3.9.0**: Redis ikut rilis 3.9.0, jadi kelima file
versi (`package.json`, `package-lock.json`, `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock`,
`src-tauri/tauri.conf.json`) tidak diubah.

Pekerjaan dibagi menjadi 10 tahap dengan kode **TahapRDS-01** sampai **TahapRDS-10**, disusun
menurut urutan ketergantungan.

---

## Latar belakang

Dulu Redis ada di rencana v3.5 (Fase 3.5.2), lalu dipindah ke v4 (Fase 4.6) atas permintaan
maintainer. Sekarang **dimajukan ke 3.9.1** karena feedback klien (2026-12-03):

> Proyek Laravel 13 dengan Horizon, PHP 8.5, Rezure 3.7.0. Toggle **Redis** di PHP Extensions
> sudah dinyalakan, tapi itu ternyata cuma ekstensi klien PHP (phpredis). Rezure tidak punya
> server Redis, jadi tidak ada yang mendengarkan di 6379, dan `php artisan horizon` berhenti
> dengan `exited with code 1` (`Redis::connect("127.0.0.1", "6379")` di
> `PhpRedisConnector.php:189`). Solusi sementara: `redis-server.exe` dijalankan manual di luar
> Rezure.

Laravel (queue, cache, session, Horizon) adalah alur kerja inti pengguna Rezure, jadi server
Redis layak jadi service bawaan, bukan sesuatu yang harus dipasang user sendiri.

**Sudah dikerjakan di 3.9.0 (sementara):** baris `redis` di PHP Extensions memberi catatan yang
tidak terpotong: "Only PHP's Redis client. Rezure doesn't run a Redis server yet: start one
yourself (Redis, Memurai, Valkey or Garnet) on 127.0.0.1:6379…" (`php_ext_toggle::note`,
field `note` di `ExtensionToggle`, ikut terbaca oleh tool MCP). Catatan yang sama ada di
`docs/v1/php-versions.md` dan `how-rezure-works.md`. Di 3.9.1 teks ini diganti (TahapRDS-06).

## Keputusan desain

| Topik | Keputusan |
|---|---|
| Arsitektur | Varian baru di `ProcessService` (`ProcessService::redis`, `Launch::Redis`), seperti Mailpit. **Tidak ada sistem baru** dan tidak ada kasus khusus di luar `services/process.rs` (prinsip 1 di `CLAUDE.md`) |
| Binary | **Build komunitas `redis-windows/redis-windows`** (Redis asli, dikompilasi untuk Windows di GitHub Actions). Lihat "Pilihan binary" di bawah |
| Download | On-demand lewat `binaries::MANIFEST`, versi dan SHA-256 dipin, seperti Mailpit. Tidak di-commit ke repo |
| Port | `6379`, hanya `127.0.0.1` (`--bind 127.0.0.1 --protected-mode yes`). Tidak pernah didengarkan di jaringan |
| Opsional | Seperti Mailpit dan PostgreSQL: kartu tampil sebelum terpasang, dengan tombol Install (`install_id: "redis"`) |
| Data | `C:\rezure\data\redis\` (`dump.rdb`). Snapshot RDB default Redis, **tanpa AOF**: ini cache/queue untuk development |
| Stop | Stateful seperti database: diminta `SHUTDOWN` dulu supaya snapshot tersimpan, baru dimatikan paksa kalau tidak berhenti |
| Config | Lewat argumen command line, tanpa `redis.conf` buatan Rezure. File override user menyusul kalau ada permintaan (lihat "Keputusan terbuka") |

### Pilihan binary

Redis resmi tidak menerbitkan build Windows. Dicek 2026-12-03:

| Pilihan | Status | Keputusan |
|---|---|---|
| **`redis-windows/redis-windows`** | Aktif (rilis 8.12.0 tanggal 2026-11-28, push terakhir hari yang sama), repo Apache-2.0, build di GitHub Actions. Tiap rilis punya 4 zip: `cygwin`/`msys2`, masing-masing dengan atau tanpa `-with-Service`. GitHub mencantumkan digest SHA-256 tiap file | **Dipilih.** Redis asli, jadi Lua/`EVAL` (dipakai queue Laravel dan Horizon) pasti jalan |
| Garnet (Microsoft, MIT) | Native Windows, mendukung Lua. Distribusi lewat NuGet/.NET tool; zip standalone belum ditemukan | Bukan Redis asli, dan kecocokan dengan Horizon belum terbukti. Cadangan kalau redis-windows berhenti dirawat |
| Memurai | Komersial. Installer + Windows service (butuh admin). Gratis hanya untuk development | Tidak cocok dengan model portable tanpa admin |
| `tporadowski/redis` | Diarsipkan, Redis 5.0.14 | Terlalu tua |
| Valkey | Tidak ada build Windows resmi | — |

**Kandidat pin:** `Redis-8.12.0-Windows-x64-msys2.zip` (tanpa `-with-Service`, karena Rezure
menjalankan prosesnya sendiri), digest GitHub
`sha256:867e67057399f016ca836379cfffba4f7ba6aeb410227f85c465071235f83140`. Final setelah
TahapRDS-01.

**Lisensi:** Redis 8 memakai lisensi tiga pilihan (RSALv2 / SSPLv1 / AGPLv3). Menjalankannya di
mesin sendiri untuk development diperbolehkan oleh ketiganya. Rezure tidak mendistribusikan
binary-nya: user mengunduhnya langsung dari rilis GitHub saat menekan Install, sama seperti
MariaDB dan Mailpit. Tidak perlu `LicenseConsentModal`: modal itu hanya untuk installer
Microsoft (MSI dengan properti lisensi yang harus diterima).

---

## TahapRDS-01 — Verifikasi dan pilih build

- [ ] Unduh kandidat `msys2` dan `cygwin` (tanpa `-with-Service`) ke folder scratch. Cocokkan
      SHA-256 dengan digest GitHub
- [ ] Periksa isi zip: `redis-server.exe`, `redis-cli.exe`, DLL runtime (`msys-2.0.dll` /
      `cygwin1.dll`) ada di folder yang sama, tidak butuh install atau PATH
- [ ] Jalankan `redis-server.exe` dari folder dengan spasi dan tanda hubung (seperti
      `C:\Users\- LENOVO -\…`) dengan `--dir` yang juga berspasi. Build Cygwin/MSYS2 kadang
      salah membaca path Windows: pastikan `dump.rdb` benar-benar tertulis di folder itu
- [ ] `PING`, `SET`/`GET`, `EVAL "return 1" 0`, `SHUTDOWN SAVE` dari `redis-cli.exe`
- [ ] Pilih `msys2` atau `cygwin` berdasarkan hasil di atas (default: `msys2`), dan versi
      (default: rilis terbaru saat dikerjakan). Tulis hasilnya di "Hasil TahapRDS-01"

## TahapRDS-02 — Pin di `binaries::MANIFEST`

- [ ] Entri `BinaryPackage` `redis` (family `redis`, name `Redis`) di `services/binaries.rs`:
      URL rilis GitHub yang berversi (bukan `latest`), SHA-256, `exe_relative_path` ke
      `redis-server.exe`. Komentar asal build dan tanggal verifikasi, seperti entri Mailpit
- [ ] `every_pinned_build_matches_its_download` (test `#[ignore]`) ikut mencakup Redis
- [ ] Ekstraksi: cek apakah zip punya folder teratas; `exe_relative_path` mengikutinya

## TahapRDS-03 — `ProcessService::redis`

- [ ] `Launch::Redis` dan `ProcessService::redis(log_sink)` di `services/process.rs`:
      id `redis`, name `Redis`, port `REDIS_PORT = 6379`, `install_id: Some("redis")`
- [ ] Command: `redis-server.exe --port <port> --bind 127.0.0.1 --protected-mode yes
      --dir <data>\redis --dbfilename dump.rdb --appendonly no --logfile ""` (log ke stdout,
      ditangkap log sink yang sama dengan service lain), `current_dir` folder binary-nya,
      jendela tersembunyi (`HiddenWindow`)
- [ ] `is_stateful()` mencakup `Launch::Redis`. `request_shutdown`: kirim `SHUTDOWN SAVE`
      lewat RESP di TCP langsung dari Rust (tanpa `redis-cli.exe`, tanpa shell). Kalau tidak
      berhenti dalam batas waktu yang sama dengan database, dimatikan paksa
- [ ] `readiness`: TCP connect lalu `PING` → `+PONG` (bukan cuma port terbuka: Redis yang masih
      memuat `dump.rdb` membalas `-LOADING`)
- [ ] Didaftarkan di `real_services` setelah Mailpit. Urutan kartu: database dulu, lalu Redis,
      lalu Mailpit
- [ ] Test: `info()` (id, port, `install_id`), command line yang dibangun (argumen dan path
      berspasi sebagai satu argv), parse balasan `PING`/`SHUTDOWN`. Test `#[ignore]`
      `a_real_redis_runs_a_lua_script`: start di port cadangan, `EVAL`, stop, `dump.rdb` ada

## TahapRDS-04 — Halaman Services dan sekitarnya

- [ ] `src/types/service.ts`, `stores/services.ts`, `ServiceRow.vue`: Redis tampil seperti
      service opsional lain, dengan tombol Install sebelum terpasang
- [ ] `TechIcon.vue`: ikon Redis. Simple Icons (CC0) punya `redis.svg`, seperti yang dipakai
      untuk ikon AI app di halaman MCP
- [ ] `InstallVersionModal.vue`: `redis` masuk `PINNED` (satu build, seperti Nginx/Mailpit)
- [ ] `service_visibility`, `start_on_launch`: Redis bisa disembunyikan dan bisa ikut start saat
      Rezure dibuka, sama seperti service lain
- [ ] `services/logs.rs`: level log Redis (`# ` = warning, selain itu info) masuk filter level
      dan hitungan error di sidebar
- [ ] Port bentrok: `port_holder` sudah generik. Tambahkan saran untuk pemegang 6379 yang umum:
      Memurai (Windows service), Redis lain yang dijalankan manual (solusi sementara klien),
      WSL. Pesannya menyebut cara menghentikannya, bukan cuma "port in use"

## TahapRDS-05 — Pengecekan project (doctor)

- [ ] Seperti pengecekan mail ke Mailpit (`doctor::mail`): baca `.env` Laravel. Project memakai
      Redis kalau `QUEUE_CONNECTION`, `CACHE_STORE` (atau `CACHE_DRIVER` lama), atau
      `SESSION_DRIVER` bernilai `redis`, atau `horizon` ada di `composer.json`
- [ ] Laporkan: `REDIS_HOST` lokal (`127.0.0.1`/`localhost`; `redis` = nama service Docker
      Sail, diberi saran ganti), `REDIS_PORT` cocok dengan 6379, Redis terpasang, Redis
      berjalan
- [ ] `REDIS_CLIENT` `phpredis` (default Laravel) butuh ekstensi `redis`: sambungkan ke
      pengecekan ekstensi yang sudah ada (Install di requirements check). `predis` tidak butuh
- [ ] UI di `ProjectDoctorModal.vue`, dengan tombol Start Redis kalau terpasang tapi berhenti
- [ ] Test parse `.env` (nilai berkutip, komentar, Sail)

## TahapRDS-06 — Catatan di toggle ekstensi `redis`

- [ ] Ganti teks `php_ext_toggle::note("redis")` dari 3.9.0: "Only PHP's Redis client. The
      Redis server is its own service: install or start it on the Services page."
- [ ] Ganti juga catatan di `docs/v1/php-versions.md` dan `how-rezure-works.md`
- [ ] Update test `redis_says_it_is_only_the_client`

## TahapRDS-07 — MCP dan dokumen untuk AI

- [ ] `start_service`/`stop_service`/`restart_service` dengan `redis` jalan lewat
      `ServiceManager::resolve` tanpa perubahan: tambahkan test di `mcp/tools/tests.rs`
- [ ] `install_version` dan `list_available_versions` mencakup `redis` sebagai build yang
      dipin, seperti Mailpit
- [ ] `status::service_answer` dan `notes` di `get_status`: kalau ada project yang memakai Redis
      (TahapRDS-05) dan Redis mati, catatan "Redis isn't running: Laravel queues, cache and
      Horizon fail to connect until it's started (start_service redis)"
- [ ] `how-rezure-works.md`: bagian Redis (port, data dir, bukan untuk jaringan, beda ekstensi
      vs server). Snapshot `AGENTS.md` dibuat ulang kalau berubah
- [ ] Prompt `health-check`/`troubleshoot` menyebut Redis kalau relevan

## TahapRDS-08 — Telemetry

- [ ] `service.start` dengan nama `Redis` tercatat lewat jalur yang sudah ada (tidak ada kode
      baru)
- [ ] `stack_context`: key `redis_version` (`"Redis 8.12.0"`) kalau Redis terpasang, seperti
      `postgres_version`
- [ ] `docs/telemetry-contract.md`: tabel key `service.start`. Kompatibilitas `laravel-api`:
      `payload` divalidasi `nullable|array`, jadi key baru diterima tanpa perubahan backend.
      Menampilkannya di dashboard adalah pekerjaan `laravel-api` terpisah

## TahapRDS-09 — Dokumentasi

- [ ] `readme.md`: Redis di daftar service
- [ ] `docs/v1`: halaman atau bagian Redis (tempat data, cara menyambungkan Laravel, perbedaan
      ekstensi `redis` dan server Redis, cara pakai Redis lain kalau user sudah punya)
- [ ] `docs/v4/rezure-app-v4-phases-tasks.md`: Fase 4.6 ditandai pindah ke 3.9.1 (sudah dicatat
      saat dokumen ini dibuat). Mini Redis viewer tetap di v4
- [ ] Catatan rilis (di bawah)

## TahapRDS-10 — Regresi dan rilis

- [ ] Versi 3.9.1 di kelima file
- [ ] `cargo fmt`, `cargo clippy --all-targets`, `cargo test --lib`, `npm run lint`,
      `vue-tsc`, `vite build`
- [ ] Tes manual (di bawah) dengan `npm run tauri dev`, lalu dengan installer
- [ ] Build bertanda tangan dan publish (maintainer)

---

## Tes manual

1. Install Redis dari kartu Services. Checksum dicek, kartu jadi Stopped.
2. Start. Kartu Running di 6379, log tampil.
3. Proyek Laravel 13 + Horizon, `.env` `QUEUE_CONNECTION=redis`, `REDIS_HOST=127.0.0.1`:
   `php artisan horizon` jalan, satu job di-dispatch dan selesai. Ini skenario klien.
4. Stop. `C:\rezure\data\redis\dump.rdb` ada. Start lagi: key yang tadi masih ada.
5. Jalankan `redis-server.exe` lain di 6379 lebih dulu, lalu Start dari Rezure: pesan port
   bentrok menyebut pemegangnya.
6. Requirements check proyek tadi dengan Redis mati: menyarankan Start Redis.
7. Dari aplikasi AI (MCP, level Auto (safe)): `start_service redis`, toast muncul, kartu ikut
   berubah.
8. Folder data atau binary di path berspasi (TahapRDS-01): Redis tetap start dan menyimpan
   `dump.rdb` di tempat yang benar.

## Catatan rilis (untuk dashboard)

Digabung ke catatan rilis 3.9.0, sebagai bagian sendiri:

```
Redis
- Redis is now a service: install it from the Services page and it runs on
  127.0.0.1:6379, ready for Laravel queues, cache, sessions and Horizon.
- Start, stop, logs and port-conflict help work like the other services, and
  your data is kept between restarts.
- The requirements check spots a Laravel project that needs Redis and offers to
  start it.
- The Redis toggle on PHP Extensions now says what it is: PHP's client. The
  server is the new service.
```

## Keputusan terbuka

| Topik | Pilihan | Usulan |
|---|---|---|
| `msys2` atau `cygwin` | Dua-duanya Redis yang sama, beda lapisan POSIX | `msys2`, kecuali TahapRDS-01 menemukan masalah path |
| File override user | `etc\redis\redis.conf` yang di-`include` kalau ada | Belum di 3.9.1. Argumen command line cukup untuk development |
| Persistensi | RDB default / AOF / tanpa simpan | RDB default Redis. AOF menulis terus ke disk tanpa manfaat untuk development |
| Banyak versi Redis | Satu build dipin / katalog per versi | Satu build, seperti Mailpit. Katalog versi kalau ada permintaan |
| Mini Redis viewer | 3.9.1 / v4 | Tetap v4 (bagian opsional Fase 4.6) |

## Hasil per tahap

| Tahap | Status | Catatan |
|---|---|---|
| TahapRDS-01 | Selesai | `msys2` dan `cygwin` 8.12.0 dicoba dari folder berspasi (port 16391/16392, `--dir` berspasi): `PING`, `SET`/`GET`, `EVAL`, `SHUTDOWN SAVE` jalan, `dump.rdb` tertulis di folder yang benar. Dipilih **msys2**. Isi zip: satu folder teratas `Redis-8.12.0-Windows-x64-msys2\` berisi `redis-server.exe`, `redis-cli.exe` dan DLL `msys-*.dll` |
| TahapRDS-02 | Selesai | Entri `redis` di `binaries::MANIFEST` (URL rilis berversi, SHA-256 `867e6705…f83140`, dicek ulang dengan `sha256sum`). Repo tidak punya test `every_pinned_build_matches_its_download`, jadi checksum dicek manual. Ekstraksi biasa (`binaries::extract` tidak membuang folder teratas), `exe_relative_path` ikut folder zip |
| TahapRDS-03 | Selesai | Modul baru `services/redis.rs` (id, port, `is_ready` = `PING` → `+PONG`, `request_shutdown` = `SHUTDOWN SAVE` lewat RESP di TCP). `Launch::Redis` + `ProcessService::redis` di `process.rs`, kategori "Cache", stateful (ditunggu siap, diminta save sebelum dimatikan). Argumen tambahan `--maxclients 1000`: default 10000 butuh lebih banyak file descriptor dari batas MSYS2 (3200), dan tiap start menulis 3 baris `#` soal itu. Didaftarkan setelah PostgreSQL. Gotcha Windows: koneksi ke port tertutup baru gagal sesudah timeout (`TimedOut`, bukan `ConnectionRefused`), jadi `connect` dipisah dari `exchange` supaya `TimedOut` saat menunggu balasan `SHUTDOWN` tidak tertukar dengan "tidak ada server". Test: `redis_is_stateful_loopback_only_and_its_card_can_install_it`, test RESP di `redis.rs`, dan test `#[ignore]` `redis_keeps_its_data_across_a_clean_restart` (port 16399, `REZURE_HOME` scratch berspasi): start, `SET`, `EVAL`, stop menulis `dump.rdb`, start lagi membaca key-nya. **Lolos.** Mesin dev punya Windows service "Redis" di 6379: pesan port bentrok menyebutnya dengan benar |
| TahapRDS-04 | Selesai | Ikon Redis (Simple Icons, CC0) di `TechIcon.vue`. `redis` di `PINNED` dan daftar runtime `InstallVersionModal.vue`, baris Redis di halaman Switch, `redis` di filter Logs. `ServiceRow.vue`: Force stop Redis minta konfirmasi dengan teks sendiri (data sejak snapshot terakhir hilang). `service_visibility` dan `start_on_launch` sudah generik, tidak perlu diubah. `logs.rs`: `redis_declared` membaca tanda `#`/`*`/`-`/`.` sesudah timestamp Redis; `#` = warning, `#` yang menyebut gagal = error, dua baris rutin (tanpa password, "ready to exit") = info. Saran port: `wslrelay.exe` (Redis di WSL) dapat saran sendiri; Memurai/Redis sebagai Windows service sudah ditangani saran service yang ada. `dev_servers`: 6379 masuk port milik Rezure |
| TahapRDS-05 | Selesai | `doctor::redis_setup`: project memakai Redis kalau `QUEUE_CONNECTION`, `CACHE_STORE`/`CACHE_DRIVER`, `SESSION_DRIVER`, `BROADCAST_CONNECTION`/`BROADCAST_DRIVER` = `redis`, atau `composer.json` me-require `laravel/horizon`. `REDIS_HOST` di mesin lain = tidak dicek. Field `redis` di `ProjectDiagnosis` (host Sail, port, client, ekstensi termuat, Redis terpasang/berjalan). `ProjectDoctorModal.vue`: tombol Install Redis / Start Redis / Install atau Turn on ekstensi `redis`, saran `REDIS_HOST`/`REDIS_PORT`, alternatif `predis`. 4 test parse |
| TahapRDS-06 | Selesai | Catatan toggle: "Only PHP's Redis client. The Redis server is its own service: install or start it on the Services page (127.0.0.1:6379)." Diganti juga di `docs/v1/php-versions.md` dan `how-rezure-works.md`. Test diperbarui |
| TahapRDS-07 | Selesai | `install_version` dan `list_available_versions` menerima `redis` (satu build; versi lain ditolak dengan menyebut yang ada). Deskripsi tool `get_status`/`read_log`/`start_service` menyebut redis. `get_status` memberi catatan kalau Redis tidak jalan padahal ada project yang memakainya (`doctor::project_uses_redis`), dengan tool untuk memperbaikinya. Test `redis_is_started_and_stopped_like_any_other_service` dan `install_version_offers_redis_as_its_one_pinned_build`. `how-rezure-works.md`: bagian Redis, baris tabel service, `.env`. `AGENTS.md`: baris Redis kalau terpasang (snapshot diperbarui). Prompt `configure-env`, `diagnose-project`, `troubleshoot` menyebut Redis |
| TahapRDS-08 | Selesai | `stack_context` mengirim `redis_version` (`"Redis 8.12.0"`) kalau Redis terpasang. `docs/telemetry-contract.md` diperbarui. `laravel-api` tidak perlu diubah (`payload` `nullable|array`) |
| TahapRDS-09 | Selesai | `readme.md`, halaman baru `docs/v1/redis.md`, catatan rilis digabung ke 3.9.0 |
| TahapRDS-10 | Sebagian | Versi tetap 3.9.0. `cargo fmt`, `cargo clippy --all-targets` bersih, `cargo test --lib` 1056 lolos (72 ignored), `npm run lint`, `vue-tsc --build`, `vite build`, `npm run test:unit` 17 lolos. **Belum:** tes manual di app (`npm run tauri dev`) dan skenario Horizon klien (Tes manual 1–7) |
