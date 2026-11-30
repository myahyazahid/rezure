# Rezure (Desktop App) — v3.8: Fondasi

Rilis perapian internal sebagai persiapan MCP server di v3.9
(`docs/v3/rezure-app-v3.9-phases-tasks.md`). Hampir tidak ada yang berubah di mata user.
Pengecualiannya kecil dan semuanya perbaikan: race saat start/stop/restart service, halaman log yang
menampilkan baris dari sebelum halaman itu dibuka, dan UI yang ikut ter-update saat sesuatu berubah
di belakang layar.

**Versi:** dinaikkan dari 3.7.x ke **3.8.0** di semua tempat yang menyimpan versi app:
`package.json`, `package-lock.json` (root dan `packages[""]`), `src-tauri/Cargo.toml`,
`src-tauri/Cargo.lock` (entri `rezureapp`), dan `src-tauri/tauri.conf.json`.

Pekerjaan dibagi menjadi 16 tahap dengan kode **TahapFND-01** sampai **TahapFND-16**, disusun
menurut urutan ketergantungan. Lihat bagian "Urutan pengerjaan".

---

## Latar belakang

MCP di v3.9 menambahkan **pintu masuk kedua** ke Rezure, selain UI. Agar dua pintu itu menjalankan
aksi yang sama persis, logika setiap aksi harus berada di satu tempat (`services/`), dan bisa
dipanggil siapa saja: UI, MCP, supervisor, startup, dan unit test. Saat ini sebagian logika penting
masih ada di `commands/`, sehingga hanya UI yang bisa menjalankannya dengan benar.

Akibatnya kalau MCP dibangun tanpa fondasi ini:

- **Logika tersalin dan lama-lama berbeda.** Contohnya rollback `switch_db_profile`. Kalau bug
  diperbaiki di satu salinan, salinan lain tetap salah. Karena ini menyangkut datadir, taruhannya
  data user.
- **Aksi cuma terlaksana setengah.** `set_active_php_version` mengerjakan empat hal (ganti versi,
  simpan settings, sinkron link PATH, restart PHP), tapi yang ada di service hanya yang pertama.
  Pintu lain yang memanggil service langsung akan membuat versi balik lagi setelah Rezure dibuka
  ulang, dan PHP di terminal tetap versi lama, tanpa error apa pun.
- **Susah di-test.** Logika di command butuh runtime Tauri. Padahal `services/mod.rs` sudah punya
  `Service` palsu untuk test.
- **Hal yang berlaku untuk semua aksi** (antrean operasi, info pelaku, telemetry, dan nanti toast
  serta catatan riwayat MCP) harus dipasang di setiap pintu, dan pasti ada yang terlewat.

Ini juga menegakkan aturan yang sudah ada di `CLAUDE.md`: *"`commands/` should stay thin. Real
logic belongs in `services/`."*

## Temuan audit (2026-11-30)

### A. Ukuran command

139 command. 28 di antaranya ≥12 baris dan berisi logika (urutan langkah, efek samping, atau
gabungan data), bukan sekadar meneruskan panggilan.

| Baris | Command | Isi yang seharusnya di service |
|---|---|---|
| 66 | `db_profiles::switch_db_profile` | Cek → stop → ganti profil → start → rollback, dan membersihkan koneksi aktif |
| 63 | `projects::list_projects` | Sinkron vhost + reload nginx, scan, gabungan riwayat/pin dari SQLite, anotasi stack |
| 47 | `php::set_active_php_version` | Ganti versi, simpan settings, sinkron link PATH, restart PHP |
| 43 | `settings::update_settings` | Simpan settings dan efek sampingnya |
| 40 | `connections::test_db_connection` | Uji koneksi |
| 36 | `connections::add_db_connection` | Simpan koneksi dan password |
| 33 | `php::diagnose_project` | Diagnosis project dari SQLite + service |
| 31 | `binaries::install_binary` | Install dan pendaftaran binary |
| 29 | `services::switch_localdb_release` | Ganti rilis LocalDB + telemetry |
| 29 | `projects::delete_project` | Stop dev server, hapus, SQLite, sinkron nginx |
| 28 | `postgres::set_active_postgres_version` | Ganti versi, simpan settings, restart |
| 27 | `support::submit_ticket` | Susun dan kirim tiket |
| 23 | `services::recreate_localdb_instance` | Recreate + telemetry |
| 23 | `node::set_active_node_version` | Ganti versi, simpan settings, sinkron PATH |
| 22 | `services::start_service` | Start + telemetry |
| 22 | `projects::link_project` | Link, SQLite, sinkron nginx, telemetry |
| 22 | `dev_servers::stop_all_dev_servers` | Stop semua dev server |
| 20 | `services::set_service_shown` | Visibilitas service |
| 20 | `dev_servers::install_dev_dependencies` | Install dependency + event progres |
| 19 | `projects::set_project_framework` | SQLite, sinkron nginx, telemetry |
| 17 | `projects::open_project_site` | Sinkron nginx sebelum membuka situs |
| 17 | `dev_servers::set_dev_server_config` | Simpan config dev server |
| 16 | `services::stop_service` | Stop + telemetry |
| 16 | `projects::set_project_node_version` | SQLite, sinkron nginx |
| 15 | `services::restart_service` | Restart + telemetry |
| 13 | `services::open_service_ui` | Membuka UI service |
| 13 | `db_profiles::add_db_profile` | Mapping request → service (sudah hampir tipis) |
| 12 | `projects::set_project_php_version` | SQLite, sinkron nginx |

### B. Arah ketergantungan yang terbalik

- `lib.rs:492` (startup) memanggil `commands::projects::sync_vhosts_and_reload`. Logika inti
  (sinkron vhost, PHP pool, dev server, reload nginx) tinggal di modul command, dan layer lain
  bergantung padanya.
- Helper berisi logika di `commands/`: `projects::sync_vhosts_and_reload`,
  `projects::reload_nginx_if_running`, `projects::terminal_pins`, `projects::mark_opened`,
  `dev_servers::start_and_wait`, `dev_servers::dev_spec`.
- Dokumentasi di service sendiri menyerahkan urutan aksi ke command, misalnya
  `services/db_profiles.rs:407` ("Restarting the server is the caller's job — see
  `commands::db_profiles`"), `services/php.rs:19`, `services/process.rs:2383`,
  `services/projects.rs:169/229/237` ("Filled in by `commands::projects::list_projects`"), dan
  `services/vhosts.rs:423`.

### C. Logika yang sudah terduplikasi

- `services::agent_docs::gather` menulis ulang gabungan `list_projects` (`scan_projects` +
  `fetch_php_versions`) dan resolusi versi PHP "the way `php_pool` does". Ini contoh nyata masalah
  yang akan berlipat ganda kalau MCP ditambahkan tanpa fondasi.

### D. Lifecycle service

Hanya ada dua implementasi `Service`: `ProcessService` (`services/process.rs`) dan
`LocalDbService` (`services/mssql_localdb.rs`).

- `ProcessService::start` punya penjaga fase (`Phase::try_enter`). Start kedua saat service sedang
  starting atau stopping **diam-diam mengembalikan status saat itu tanpa error**.
- **Stop di tengah start diabaikan (terbukti di TahapFND-01).** Untuk service yang ditunggu sampai
  siap (database dan dev server), `start_missing` menyimpan proses yang baru di-spawn di daftar
  lokal `spawned`, dan baru memasukkannya ke `children` setelah server menjawab. Stop yang datang di
  jendela itu menemukan `children` kosong, tidak mematikan apa pun, dan langsung kembali. Start lalu
  selesai menunggu dan mendaftarkan prosesnya sebagai Running. Hasil test dengan dev server Node:
  `stop returned Ok(Starting), start returned Ok(Running), final: Running`.
- `restart` adalah implementasi default trait (stop lalu start). Operasi lain bisa terselip di
  antara keduanya.
- `LocalDbService` belum dicek.

### E. Perlindungan tersembunyi lewat main thread

Di Tauri, command yang tidak `async` dijalankan di main thread, sehingga otomatis antre satu per
satu. Rezure punya **60 command sync** dan 79 command async. Antrean main thread inilah yang selama
ini, tanpa disengaja, melindungi resource bersama dari diubah dua pihak sekaligus:

- penulisan file vhost dan reload nginx (`sync_vhosts_and_reload`),
- file `hosts`,
- junction PHP/Node/Composer dan PATH user,
- file config JSON (koneksi, dev server, framework),
- urutan baca-ubah-tulis di SQLite project.

Tidak ditemukan lock khusus untuk resource-resource ini (`services/vhosts.rs`, `hosts.rs`,
`php_path.rs`, `binaries.rs`, `projects.rs`). Perlindungan ini **hilang** begitu ada pemanggil dari
thread lain (MCP), atau begitu sebuah command sync diubah menjadi async saat refactor.

### F. UI tidak tahu perubahan dari pihak lain

Dari semua store Pinia, hanya `services` yang mendengarkan event perubahan dari backend
(`service://changed`, `src/stores/services.ts:43`). Store PHP, Node, PostgreSQL, Composer, project,
profil database, dan settings hanya ter-update setelah UI sendiri yang memanggil. Perubahan dari
supervisor, startup, atau (nanti) MCP tidak muncul sampai halaman dibuka ulang.

### G. Log service hanya ada di frontend

Baris log dikirim lewat event `service://log` (`services/process.rs:1729`), lalu disimpan sebagai
buffer 1.000 baris di store Pinia (`src/stores/logs.ts`). Klasifikasi level (error/warn) juga
dilakukan di frontend. Backend hanya menyimpan tail untuk dev server
(`ProcessService::dev_server`). Akibatnya:
- log yang terjadi sebelum halaman Logs dibuka bisa hilang,
- tidak ada sumber log di backend untuk pintu lain (`read_log` di v3.9),
- logika klasifikasi level ada di frontend, bertentangan dengan prinsip "business logic stays in
  Rust".

### H. Input tidak divalidasi di backend

Banyak command mengandalkan UI yang hanya menawarkan pilihan valid. Contoh:
`set_project_php_version` langsung menulis `id` dan `version` ke SQLite tanpa mengecek apakah
project-nya ada atau versinya ter-install (`commands/projects.rs:173`). Pintu lain yang mengirim
teks bebas akan menyimpan data yang tidak masuk akal. Contoh yang sudah benar:
`services::scaffold::validate_name`.

### I. Lain-lain

- **Telemetry dicatat di command** (10 di `commands/services.rs`, 2 di `commands/projects.rs`), dan
  butuh `AppHandle` (`telemetry::record(&app, …)`).
- **Progres terikat ke event Tauri.** `services::binaries::emit_progress` memanggil
  `AppHandle.emit` langsung, dan satu event `binary://install-progress` dipakai bersama oleh store
  PHP, Node, PostgreSQL, dan Composer. Payload-nya tidak membawa id operasi maupun pelaku.
- **Pembatalan hanya ada untuk export database** (`services::database::cancel_export`). Install
  versi tidak bisa dibatalkan.
- **State di-`manage` langsung, bukan sebagai `Arc`:** `ServiceManager`, `SettingsState(Mutex<…>)`,
  `DbState(Mutex<Connection>)`. Referensi ke state ini tidak bisa dibawa ke `spawn_blocking` atau
  task async yang hidup lama.
- **±74 `lock().unwrap()`** (termasuk di test). Kalau satu thread panic saat memegang lock, semua
  pemanggil berikutnya ikut panic.

### J. Yang sudah benar

- `update_settings` memakai *patch* (`SettingsPatch`), bukan menimpa seluruh settings, sehingga
  tidak ada risiko perubahan dari satu pintu ditimpa pintu lain.
- `ServiceManager::new(Vec<ServiceHandle>)` sudah bisa diisi service palsu untuk test.
- Nama project sudah divalidasi di backend (`scaffold::validate_name`).

---

## Aturan target

Ini definisi "selesai" untuk rilis ini, dan akan ditulis di `CONTRIBUTING.md`:

1. **Command = pintu, bukan otak.** Isinya cukup mengambil argumen dari frontend, memanggil **satu**
   fungsi aksi di `services/`, lalu mengembalikan hasilnya. Command tidak menyimpan settings, tidak
   mengurutkan start/stop, tidak menggabungkan data SQLite, dan tidak mencatat telemetry.
2. **`services/` tidak pernah bergantung pada `commands/`.** Begitu juga `lib.rs`, yang memanggil
   fungsi service, bukan helper command.
3. **Setiap fungsi aksi menerima `Ctx` dan `Actor`** (siapa yang meminta), dan mencatat
   aktivitasnya sendiri.
4. **Fungsi baca tidak punya efek samping.** Kalau sebuah alur UI memang butuh sinkron dulu,
   gunakan fungsi gabungan yang namanya menyebut efek sampingnya (misalnya `refresh_and_list`).
5. **Perilaku di mata user tidak berubah,** kecuali perbaikan yang disebut di bagian atas dokumen
   ini.
6. **Fungsi aksi memvalidasi semua inputnya sendiri.** Jangan mengandalkan dropdown UI. Id project,
   versi, profil, dan nama lain dicocokkan dengan objek yang benar-benar ada. Kalau tidak cocok,
   pesan error menyebut pilihan yang valid.
7. **Resource bersama hanya diubah di bawah `ops_lock`.** Jangan mengandalkan main thread sebagai
   antrean. Command sync boleh diubah menjadi async hanya kalau semua resource yang disentuhnya
   sudah dilindungi `ops_lock`.
8. **Lock diambil di batas fungsi aksi, sekali, untuk semua resource yang dibutuhkan.** Helper di
   dalamnya menganggap lock sudah dipegang dan tidak mengambilnya lagi (lock-nya tidak reentrant).

Command yang isinya sudah satu panggilan (misalnya `open_project_folder`, `list_php_catalog`)
dibiarkan apa adanya.

---

## Urutan pengerjaan

```
FND-01 Baseline & lock tahan panic
   │
FND-02 Ctx (bisa di-clone, Send + 'static)
   │
FND-03 Actor & aliran aktivitas
   │
FND-04 ops_lock per resource + perbaikan race ──┬── FND-05 Progres & pembatalan
   │                                            └── FND-06 Validasi input & resolver
   │
FND-07 … FND-11  Pindah logika per domain (satu PR per tahap)
   │
FND-12 Buffer log di Rust      FND-13 Sinkron UI dari aktivitas
   │                                   │
   └──────────────┬────────────────────┘
FND-14 Penegakan & pembersihan
   │
FND-15 Dokumentasi
   │
FND-16 Regresi & rilis
```

| Kode | Nama | Bergantung pada | Perubahan yang terlihat user |
|---|---|---|---|
| TahapFND-01 | Baseline & lock tahan panic | — | Tidak ada |
| TahapFND-02 | `Ctx` | 01 | Tidak ada |
| TahapFND-03 | `Actor` & aliran aktivitas | 02 | Tidak ada |
| TahapFND-04 | `ops_lock` per resource + perbaikan race | 03 | Race service hilang, teks "sedang di-… oleh …" |
| TahapFND-05 | Progres & pembatalan | 03 | Tidak ada |
| TahapFND-06 | Validasi input & resolver | 02 | Pesan error lebih jelas untuk input tidak valid |
| TahapFND-07 | Domain: services & LocalDB | 04, 06 | Tidak ada |
| TahapFND-08 | Domain: projects & vhost | 04, 06 | Tidak ada |
| TahapFND-09 | Domain: versi runtime aktif | 04, 05, 06 | Tidak ada |
| TahapFND-10 | Domain: profil database & koneksi | 04, 06 | Tidak ada |
| TahapFND-11 | Domain: dev server, settings, install, lain-lain | 04, 05, 06 | Tidak ada |
| TahapFND-12 | Buffer log di Rust | 02, 03 | Log sebelum halaman dibuka ikut tampil |
| TahapFND-13 | Sinkron UI dari aktivitas | 07–11 | UI ikut ter-update saat ada perubahan di belakang layar |
| TahapFND-14 | Penegakan & pembersihan | 07–13 | Tidak ada |
| TahapFND-15 | Dokumentasi | 14 | Tidak ada |
| TahapFND-16 | Regresi & rilis | 15 | — |

Setiap tahap dikerjakan sebagai satu PR (TahapFND-07 sampai 11 boleh dipecah lagi kalau terlalu
besar). Setiap tahap punya test-nya sendiri, dan baru dianggap selesai kalau `cargo test --lib`,
`cargo clippy --all-targets`, dan tes manual singkat di bagian "Selesai bila" lolos.

---

## TahapFND-01 — Baseline dan lock tahan panic

**Tujuan:** punya pembanding sebelum refactor dimulai, dan menghilangkan risiko panic berantai
dari lock yang ter-poison.

- [x] Helper `utils::sync::lock(&Mutex<T>)` (`src-tauri/src/utils/sync.rs`) yang memulihkan lock
      yang ter-poison, mencatat peringatan beserta lokasi pemanggilnya lewat `log` (crate logging
      yang dipakai Rezure), lalu membersihkan status poison supaya peringatannya hanya muncul
      sekali. Empat unit test.
- [x] Ganti `lock().unwrap()` di kode non-test dengan helper ini di empat file prioritas
      (`services/process.rs`, `services/mod.rs`, `commands/projects.rs`, `services/telemetry.rs`):
      tidak ada yang tersisa. Total di repo turun dari ±74 menjadi 38 (termasuk di test). Sisanya
      diselesaikan di TahapFND-14.
- [x] Snapshot pembanding di `src-tauri/snapshots/`, dicek oleh `utils::snapshot::assert_snapshot`
      (`src-tauri/src/utils/snapshot.rs`). Kalau tidak cocok, test gagal dan output baru ditulis ke
      `<nama>.new`. Perubahan yang disengaja dibuat ulang dengan
      `REZURE_UPDATE_SNAPSHOTS=1 cargo test --lib`, lalu diff-nya di-review.
      - `agents_md.md`: render `AGENTS.md` dari data contoh (pin ter-install dan tidak, project
        link, proxy dengan dan tanpa port, database adopsi, LocalDB, PostgreSQL). Test:
        `services::agent_docs::tests::agents_md_matches_the_baseline`.
      - `list_projects.json`: scan folder `www` contoh (Laravel, PHP, PHP `public/`, static, Vue,
        WordPress, nama tidak valid, folder tersembunyi dan file lepas yang harus dilewati),
        digabung dengan pin dan riwayat dari SQLite in-memory, lalu anotasi stack. Test:
        `commands::projects::tests::list_projects_matches_the_baseline`. Untuk itu ada dua
        pemisahan kecil tanpa perubahan perilaku: `services::projects::scan_dir` (isi `scan_www`
        dengan folder sebagai parameter) dan `commands::projects::merge_saved_state` (gabungan
        SQLite dari `list_projects`), supaya test menjalankan kode produksi yang sama.
      - `commands.txt`: 139 command beserta signature-nya, dibaca dari source `src/commands/`.
        Test: `commands::tests::command_signatures_match_the_baseline`.
- [x] Test race stop-saat-start:
      `services::process::tests::a_stop_during_start_leaves_the_service_stopped`, memakai dev
      server Node yang baru menjawab setelah 4 detik. **Race terbukti** (lihat temuan D). Test
      ditandai `#[ignore]` (juga karena butuh Node, sama seperti test dev server lain), dan
      `#[ignore]`-nya dicabut di TahapFND-04 setelah perbaikan.

**Selesai bila:** helper terpasang di file prioritas, snapshot tersimpan, dan hasil test race
tercatat di dokumen ini. ✅ Selesai 2026-11-30.

## TahapFND-02 — Ctx

**Tujuan:** satu objek konteks untuk semua fungsi aksi, yang bisa dibawa ke thread mana pun dan
bisa diisi versi palsu di test.

**Syarat:**
- bisa di-clone dengan murah, dan `Send + 'static`, supaya bisa dibawa ke `spawn_blocking` dan
  task async MCP yang hidup lama,
- bisa dibuat di test tanpa runtime Tauri,
- perubahan signature di command seminimal mungkin.

**Usulan:** state yang sekarang di-`manage` langsung diubah menjadi *handle* yang di dalamnya
`Arc`, sehingga bisa di-clone: `ServiceManager` (field-nya dipindah ke `Arc<Inner>`),
`SettingsState(Arc<Mutex<Settings>>)`, dan `DbState(Arc<Mutex<Connection>>)`. Satu clone tetap
di-`manage` seperti sekarang, jadi command yang memakai `State<'_, ServiceManager>` tidak berubah.
`Ctx` memegang clone lainnya:

```rust
#[derive(Clone)]
pub struct Ctx {
    pub services: ServiceManager,
    pub settings: SettingsState,
    pub db: DbState,
    pub events: Arc<dyn EventSink>,   // di app: AppHandle; di test: penampung palsu
    pub ops: OpsLock,                 // TahapFND-04
    pub activity: Activity,           // TahapFND-03
}
```

Alternatif yang ditolak:
- **`&AppHandle` di semua fungsi:** di test harus memakai `tauri::test` dengan runtime mock, dan
  fungsinya harus generik terhadap `Runtime`.
- **Parameter satu-satu:** daftar argumennya panjang dan berubah setiap kali ada kebutuhan baru.
- **`Ctx` berisi referensi:** tidak bisa dibawa ke thread lain (temuan I).

### Tasks
- [ ] Ubah `ServiceManager`, `SettingsState`, dan `DbState` menjadi handle yang bisa di-clone,
      tanpa mengubah perilakunya.
- [ ] `services::ctx::{Ctx, EventSink}`, `Ctx::from_app(&AppHandle)` untuk command dan startup,
      dan `Ctx::for_test(...)` dengan `EventSink` palsu yang merekam event.
- [ ] `telemetry::record` dan `record_error` bisa dipanggil lewat `Ctx` (meneruskan ke
      `AppHandle` di app, merekam di test).
- [ ] Catat keputusan dan alasannya di `docs/architecture.md`.

**Selesai bila:** satu fungsi contoh (misalnya `lifecycle::start`) bisa dipanggil dari test dengan
`Ctx::for_test`, dan app berjalan seperti biasa.

## TahapFND-03 — Actor dan aliran aktivitas

**Tujuan:** setiap perubahan tahu siapa pelakunya, dan ada satu tempat untuk melihat "apa yang
baru saja terjadi".

- [ ] `services::activity::Actor`: `Ui`, `Supervisor`, `Startup`, dan (disiapkan untuk v3.9)
      `Mcp { client: String }`.
- [ ] `services::activity::Activity`: aliran aktivitas di memori (buffer, misalnya 500 entri
      terakhir). Setiap entri berisi waktu, `Actor`, `domain`, aksi, target, dan hasil.
- [ ] `Domain`: `Services`, `Php`, `Node`, `Postgres`, `Composer`, `Projects`, `DevServers`,
      `DbProfiles`, `Connections`, `Databases`, `Settings`, `Hosts`, `Share`, `LocalDb`. Ini yang
      dipakai frontend untuk tahu store mana yang perlu di-refetch (TahapFND-13).
- [ ] API `since(timestamp)` untuk mengambil aktivitas setelah waktu tertentu. Nanti dipakai field
      `changes` di MCP.
- [ ] Setiap entri dikirim ke frontend sebagai event `activity://new` lewat `EventSink`.
- [ ] Supervisor mencatat crash, restart, dan give-up ke aliran ini. Event `service://changed` yang
      sudah ada tetap dikirim (frontend belum berubah sampai TahapFND-13).

**Selesai bila:** crash yang dipulihkan supervisor tercatat dengan `Actor::Supervisor`, dan unit
test `since()` lolos.

## TahapFND-04 — ops_lock per resource dan perbaikan race

**Tujuan:** menggantikan perlindungan tersembunyi dari main thread (temuan E) dengan lock yang
eksplisit, dan memperbaiki race lifecycle (temuan D).

### Kunci resource

| Kunci | Melindungi |
|---|---|
| `service:<id>` | Lifecycle satu service: start, stop, restart, force_stop |
| `vhosts` | Penulisan file vhost, sinkron PHP pool dan dev server, reload nginx |
| `hosts` | File `hosts` |
| `php_path` | Junction `current\*` dan PATH user |
| `runtime:<php\|node\|postgres\|composer>` | Ganti versi aktif |
| `install:<paket>@<versi>` | Install atau hapus satu versi |
| `project:<id>` | Operasi pada satu project (link, delete, pin, framework) |
| `db_profile` | Ganti profil database aktif |
| `config:<nama>` | File config JSON (koneksi, dev server, framework) |
| `localdb` | Instance LocalDB (recreate, ganti rilis) |

### Tasks
- [ ] `services::ops_lock::OpsLock` (di dalam `Ctx`): `acquire(keys, actor, operation)` mengambil
      **semua** kunci yang dibutuhkan sekaligus, diurutkan berdasarkan nama kunci supaya tidak
      pernah deadlock. Mengembalikan guard yang melepas semuanya saat di-drop.
- [ ] Mode `try` (langsung gagal kalau sibuk) dan mode `wait` (menunggu dengan batas waktu).
- [ ] Setiap kunci yang dipegang mencatat `operation`, `actor`, dan `since`, dan bisa ditanya
      (`holder(key)`), untuk pesan error dan `get_status` di v3.9.
- [ ] `AppError::ServiceBusy { resource, operation, by, since }` untuk mode `try` yang gagal, dan
      untuk mode `wait` yang melewati batas waktu.
- [ ] Lifecycle service lewat `ops_lock`:
      - start kedua saat service sedang starting tidak lagi mengembalikan sukses palsu. Dari UI,
        tombolnya menunggu (mode `wait`). Pemanggil lain mendapat `ServiceBusy`.
      - stop di tengah start menunggu start selesai, lalu stop. Race di TahapFND-01 hilang, dan
        test-nya diaktifkan.
      - `restart` memegang `service:<id>` dari awal stop sampai akhir start.
      - "Start all" memakai mode `wait` per service.
- [ ] Supervisor memakai mode `try`. Kalau service sedang dioperasikan pihak lain, supervisor
      melewatkan tick itu.
- [ ] Cek `LocalDbService` untuk masalah yang sama, lalu lindungi dengan kunci yang sama.
- [ ] UI menampilkan pelaku dari `ServiceBusy` atau `holder()`, misalnya "sedang di-restart oleh
      supervisor".
- [ ] Unit test: dua start bersamaan, stop di tengah start, restart vs stop, supervisor vs user,
      urutan kunci (tidak deadlock walau dua operasi meminta kunci yang sama dalam urutan berbeda),
      dan batas waktu mode `wait`.

**Selesai bila:** semua test di atas lolos, dan klik Start/Stop cepat berulang di app tidak pernah
menghasilkan dua server.

## TahapFND-05 — Progres dan pembatalan

**Tujuan:** satu cara melaporkan progres dan membatalkan operasi yang lama, yang bisa dipakai UI
sekarang dan job MCP di v3.9.

- [ ] `services::progress::Progress`: dibuat per operasi, membawa `operation_id`, `Actor`, dan
      `CancelToken`. Melaporkan persen, langkah, dan pesan lewat `EventSink`.
- [ ] Payload event progres yang sudah ada (`binary://install-progress`,
      `database://export-progress`) ditambah `operation_id` dan `actor`. Nama event tetap. Tipe TS
      di frontend diperbarui, dan store yang sekarang menyaring berdasarkan paket tetap bekerja.
- [ ] `CancelToken`: install binary mengeceknya di sela-sela chunk download dan saat ekstrak, lalu
      membersihkan file setengah jadi. Export database memakai token yang sama, menggantikan flag
      `cancelled` miliknya sendiri. Tombol batal di UI untuk install **tidak** termasuk rilis ini.
- [ ] `binaries::emit_progress`, progres export, dan `install_dev_dependencies` pindah ke
      `Progress`.
- [ ] Unit test: progres terekam di `EventSink` palsu, dan pembatalan install menghapus file
      sementara.

**Selesai bila:** progres install dan export di UI tampil sama seperti v3.7, dan test pembatalan
lolos.

## TahapFND-06 — Validasi input dan resolver

**Tujuan:** setiap fungsi aksi bisa menerima input dari pintu yang tidak punya dropdown (temuan H).

- [ ] Resolver di service masing-masing. Semuanya mengembalikan objeknya, atau error dengan daftar
      pilihan yang valid:
      - `projects::resolve(ctx, id)`: berdasarkan id, dengan nama dan path sebagai cadangan.
      - `php::resolve_installed(version)`, dan yang setara untuk Node, PostgreSQL, dan Composer.
      - `db_profiles::resolve(id)`, `connections::resolve(id)`, `ServiceManager::resolve(id)`.
      - Pilihan berupa enum di Rust (runtime, sumber log, framework), bukan string bebas.
- [ ] Variant `AppError` yang belum ada (misalnya `ProjectNotFound`, `VersionNotInstalled`)
      ditambahkan dengan field `available`. Pakai variant yang sudah ada kalau ada
      (`ProfileNotFound`).
- [ ] Fungsi aksi yang dibuat di TahapFND-07 sampai 11 wajib memanggil resolver sebelum menulis
      apa pun.
- [ ] Unit test per resolver: cocok, tidak cocok (pesan menyebut pilihan), dan ambigu.

**Selesai bila:** semua resolver dan test-nya ada, dan contoh
`set_project_php_version("tidak-ada", "9.9")` ditolak dengan pesan yang jelas.

## TahapFND-07 — Domain: services dan LocalDB

- [ ] `services::lifecycle::{start, stop, restart, force_stop}(ctx, id, actor)`: resolver, kunci
      `service:<id>`, aktivitas, dan telemetry (lewat `Ctx`, payload sama seperti sekarang).
      Command `start_service`/`stop_service`/`restart_service`/`force_stop_service` menjadi satu
      panggilan.
- [ ] `switch_localdb_release`, `recreate_localdb_instance` (kunci `localdb`), `set_service_shown`,
      dan `open_service_ui` pindah ke service masing-masing.
- [ ] Test: start/stop/restart memakai `Ctx::for_test`, aktivitas tercatat, dan telemetry terekam.

**Selesai bila:** halaman Services bekerja seperti v3.7, dan semua command di domain ini tipis.

## TahapFND-08 — Domain: projects dan vhost

- [ ] `services::projects::sync(ctx, actor)`: pindahan `sync_vhosts_and_reload` dan
      `reload_nginx_if_running`, di bawah kunci `vhosts`. `lib.rs:492` memanggil fungsi ini.
- [ ] `services::projects::list(ctx)`: gabungan scan + riwayat + pin + anotasi stack, **tanpa**
      sinkron dan tanpa reload.
- [ ] `services::projects::refresh_and_list(ctx, actor)`: `sync` lalu `list`, untuk command
      `list_projects`, sehingga perilaku UI tetap sama.
- [ ] `services::projects::{link, delete, set_framework, set_php_version, set_node_version,
      open_site}` dengan resolver, kunci `project:<id>` + `vhosts` (dan `service:dev-<id>` untuk
      delete), serta `Actor`.
- [ ] Helper `terminal_pins` dan `mark_opened` pindah ke service.
- [ ] `services::agent_docs::gather` memakai `projects::list` dan resolusi versi yang sama dengan
      `php_pool`. Salinan logikanya dihapus. Output `AGENTS.md` dibandingkan dengan snapshot
      TahapFND-01.
- [ ] Doc comment di `services/projects.rs` dan `services/vhosts.rs` yang merujuk ke
      `commands::projects` diperbarui.
- [ ] Test: `list` tidak memanggil reload nginx, `refresh_and_list` memanggilnya, `delete`
      menghentikan dev server dulu, dan pin versi yang tidak ter-install ditolak.

**Selesai bila:** hasil `list_projects` sama dengan snapshot TahapFND-01, dan `AGENTS.md` tidak
berubah.

## TahapFND-09 — Domain: versi runtime aktif

- [ ] `services::php::switch_active(ctx, version, actor)`: resolver, kunci `runtime:php` +
      `php_path` + `service:php`, lalu ganti versi, simpan settings, sinkron link PATH, dan restart
      PHP kalau sedang jalan.
- [ ] `services::node::switch_active`, `services::postgres::switch_active`, dan Composer: pola
      yang sama.
- [ ] Install dan hapus versi (`binaries::install`, `remove_php_version`, dan sejenisnya) dengan
      kunci `install:<paket>@<versi>` dan `Progress` dari TahapFND-05.
- [ ] Doc comment `services/php.rs:19` dan `services/process.rs:2383` diperbarui.
- [ ] Test: settings tersimpan, link PATH ikut pindah kalau aktif, restart hanya kalau sedang
      jalan, dan versi yang tidak ter-install ditolak.

**Selesai bila:** ganti versi PHP/Node/PostgreSQL di app bekerja seperti v3.7, termasuk `php -v`
di terminal baru.

## TahapFND-10 — Domain: profil database dan koneksi

- [ ] `services::db_profiles::switch(ctx, id, actor)`: seluruh urutan `switch_db_profile`
      termasuk rollback dan `connections::clear_active`, di bawah kunci `db_profile` +
      `service:<db>`.
- [ ] Doc comment `services/db_profiles.rs:407` diperbarui (bukan lagi "caller's job").
- [ ] `add_db_profile`: mapping request tetap di command, validasi path dan engine di service.
- [ ] `connections::{test, add, remove, use}` pindah ke service, dengan kunci `config:connections`.
- [ ] Test `switch`: sukses; profil tujuan gagal start dengan rollback ke profil lama; gagal start
      tanpa server sebelumnya (profil tetap dipilih); cek gagal sebelum apa pun dihentikan.

**Selesai bila:** keempat skenario `switch` lolos di test, dan ganti profil di app (termasuk datadir
Laragon) bekerja seperti v3.7.

## TahapFND-11 — Domain: dev server, settings, install, dan lain-lain

- [ ] Dev server: `start_and_wait`, `dev_spec`, `stop_all`, `install_dependencies` (dengan
      `Progress`), dan `set_config` (kunci `config:dev_servers`) pindah ke `services::dev_servers`.
- [ ] `services::settings::update(ctx, patch, actor)`: simpan dan efek sampingnya, ditambah penanda
      field yang tidak boleh diubah oleh `Actor` tertentu. Dipakai v3.9 untuk `mcp_access` dan
      pengaturan telemetry.
- [ ] `php::diagnose_project`, `binaries::install` (sisa yang belum di TahapFND-09), `share`
      (start/stop share), `hosts::sync` (kunci `hosts`), dan `support::submit_ticket` pindah ke
      service.
- [ ] Command lain yang ternyata berisi logika, kalau ditemukan saat mengerjakan tahap ini.

**Selesai bila:** semua command di tabel temuan A sudah tipis.

## TahapFND-12 — Buffer log di Rust

**Tujuan:** log dikelola di backend, sehingga tidak hilang sebelum halaman Logs dibuka dan bisa
dibaca pintu lain (temuan G).

- [ ] `services::logs`: buffer per sumber (setiap service, dan dev server per project), 1.000 baris
      per sumber, sama dengan batas frontend saat ini. Setiap baris berisi waktu, stream
      (stdout/stderr), level, dan teks.
- [ ] Klasifikasi level (`LEVEL_WORDS` di `src/stores/logs.ts`) dipindah ke Rust.
- [ ] Sink log `ProcessService` menulis ke buffer ini, lalu tetap mengirim event `service://log`
      (dengan level yang sudah dihitung). Tail khusus dev server diganti buffer ini.
- [ ] Command `log_backlog(source, lines)`. Store `logs` mengambil backlog saat dimuat, lalu
      melanjutkan dari event seperti sekarang.
- [ ] Sumber log berbasis file yang sudah dipakai (misalnya `error.log` LocalDB) didaftarkan sebagai
      sumber juga, supaya ada satu daftar sumber log. Dipakai `read_log` di v3.9.
- [ ] Test: buffer berputar di 1.000 baris, klasifikasi level sama dengan perilaku frontend
      sekarang (pakai contoh baris dari nginx, PHP, MariaDB, PostgreSQL), dan backlog terurut.

**Selesai bila:** halaman Logs yang dibuka beberapa menit setelah service start tetap menampilkan
baris awal, dan pewarnaan level sama seperti v3.7.

## TahapFND-13 — Sinkron UI dari aktivitas

**Tujuan:** UI ikut ter-update saat ada perubahan dari pelaku selain UI itu sendiri (temuan F).

- [ ] Satu composable `useActivity` yang mendengarkan `activity://new` dan meneruskannya ke store
      sesuai `domain`.
- [ ] Store yang di-refetch per domain: `services`, `php`, `node`, `postgres`, `composer`,
      `projects`, `devServers`, `databases`/profil, `connections`, `settings`.
- [ ] Hanya untuk aktivitas dari pelaku selain `Ui`, karena UI sudah me-refetch setelah aksinya
      sendiri. Refetch digabung (debounce ±300 ms) supaya aksi beruntun tidak memicu banyak
      panggilan.
- [ ] `service://changed` tetap dikirim selama v3.8 untuk kompatibilitas, dan store `services`
      pindah ke `activity://new`.
- [ ] Test komponen/store: aktivitas dengan `Actor::Supervisor` pada domain `Php` memicu refetch
      store `php`, dan aktivitas dengan `Actor::Ui` tidak.

**Selesai bila:** crash PHP yang dipulihkan supervisor dan perubahan saat startup langsung tampil
di UI tanpa membuka ulang halaman.

## TahapFND-14 — Penegakan dan pembersihan

- [ ] Cek otomatis (test atau skrip di CI): tidak ada `use crate::commands` di luar `commands/` dan
      `lib.rs` (registrasi handler).
- [ ] Sisa `lock().unwrap()` di kode non-test diganti helper TahapFND-01.
- [ ] Setiap command yang disentuh tahap 07–11 dicek terhadap aturan target 1, 3, 6, 7, dan 8.
- [ ] Daftar command dibandingkan dengan snapshot TahapFND-01. Tidak ada command yang hilang atau
      berubah signature-nya tanpa perubahan yang disengaja di frontend.
- [ ] `docs/telemetry-contract.md`: tambahkan `ServiceBusy` dan variant error baru dari TahapFND-06
      ke daftar jenis error yang bisa terkirim.

**Selesai bila:** cek otomatis berjalan di CI dan lolos.

## TahapFND-15 — Dokumentasi

- [ ] `docs/architecture.md`: bagian "Command, service, dan fungsi aksi". Isinya aturan target,
      `Ctx`, `Actor`, `activity`, `ops_lock` beserta tabel kunci resource, `Progress`, buffer log,
      sinkron UI, dan diagram:

      ```
      Vue ──invoke──▶ command (tipis) ──┐
      (v3.9) MCP ───▶ tool (tipis) ─────┼──▶ services::<aksi>(ctx, …, actor)
      supervisor / startup ─────────────┘     ├─ resolver (validasi input)
                                              ├─ ops_lock (kunci resource)
                                              ├─ langkah-langkah + rollback
                                              └─ activity + telemetry + progress
      ```
- [ ] `CONTRIBUTING.md`: aturan target sebagai checklist review PR, termasuk aturan 7 (jangan
      mengubah command sync menjadi async tanpa kunci resource).
- [ ] `CLAUDE.md`: tambahan singkat di "Rule of thumb": fungsi aksi menerima `Ctx` dan `Actor`,
      memvalidasi input sendiri, mengubah resource bersama hanya di bawah `ops_lock`, dan
      `services/` tidak pernah memanggil `commands/`.

## TahapFND-16 — Regresi dan rilis

- [ ] `cargo fmt --check`, `cargo clippy --all-targets`: bersih.
- [ ] `cargo test --lib`: lolos, termasuk semua test baru.
- [ ] `npm run lint`, `vue-tsc --build`, `vite build`: lolos.
- [ ] Cek otomatis TahapFND-14: lolos.
- [ ] Tes regresi manual di app (`npm run tauri dev`). Semua perilaku harus sama seperti v3.7,
      kecuali perbaikan yang disebut di bagian atas dokumen:
  - [ ] Services: start, stop, restart, force stop. Klik cepat berulang tidak menyalakan dua
        server. "Start all" saat satu service masih starting.
  - [ ] Supervisor: matikan `php-cgi` dari Task Manager, lalu service hidup lagi, UI ikut
        ter-update, dan teks "oleh supervisor" muncul selama prosesnya. Stop manual tidak
        dihidupkan lagi oleh supervisor.
  - [ ] Ganti profil database: sukses; profil yang gagal start dengan rollback ke profil lama;
        datadir Laragon.
  - [ ] Ganti versi PHP dengan "Use Rezure's PHP everywhere" aktif: `php -v` di terminal baru ikut
        berubah, dan versinya tetap setelah Rezure dibuka ulang. Lakukan juga untuk Node dan
        PostgreSQL.
  - [ ] Projects: folder baru di `www` muncul dan bisa dibuka, link project dari luar, hapus
        project, ganti framework, pin PHP/Node per project.
  - [ ] Dev server: start, stop, stop all, install dependencies (progres tampil).
  - [ ] Install versi PHP/MariaDB dari katalog: progres tampil seperti biasa.
  - [ ] LocalDB: switch rilis, recreate instance.
  - [ ] Export database: progres tampil, dan batal masih berfungsi.
  - [ ] Logs: buka halaman Logs beberapa menit setelah service start, baris awal tetap tampil, dan
        warna level benar.
  - [ ] `AGENTS.md` di Rezure home isinya sama seperti sebelum refactor (bandingkan file).
- [ ] `npm run tauri build` dengan kunci signing updater, lalu publish di dashboard Releases.

### Catatan rilis (untuk dashboard)

```
Rezure 3.8.0

Services
- Starting, stopping and restarting a service no longer overlap: clicking again
  while a service is still starting or stopping now waits for it, instead of
  racing it or silently doing nothing.
- The Services page says who is busy with a service (for example the automatic
  restart after a crash).
- Pages update on their own when something changes in the background, such as a
  service brought back after a crash.

Logs
- The Logs page now shows lines from before it was opened.

Under the hood
- Groundwork for upcoming features: every action now runs through one shared
  path, checks its input, and never overlaps with another action on the same
  thing, wherever it's started from.
```

---

## Hasil per tahap

Diisi saat mengerjakan, sebagai catatan untuk rilis berikutnya.

| Tahap | Status | Catatan |
|---|---|---|
| TahapFND-01 | Selesai (2026-11-30) | Race stop-saat-start terbukti: stop kembali dengan `Starting` tanpa mematikan apa pun, start selesai `Running`. `cargo test --lib`: 703 lolos, 66 di-ignore. Clippy bersih |
| TahapFND-02 | Belum | |
| TahapFND-03 | Belum | |
| TahapFND-04 | Belum | |
| TahapFND-05 | Belum | |
| TahapFND-06 | Belum | |
| TahapFND-07 | Belum | |
| TahapFND-08 | Belum | |
| TahapFND-09 | Belum | |
| TahapFND-10 | Belum | |
| TahapFND-11 | Belum | |
| TahapFND-12 | Belum | |
| TahapFND-13 | Belum | |
| TahapFND-14 | Belum | |
| TahapFND-15 | Belum | |
| TahapFND-16 | Belum | |

## Ditunda

- [ ] Tombol batal di UI untuk install versi (backend-nya sudah siap di TahapFND-05).
- [ ] Menghapus event `service://changed` setelah semua pendengar pindah ke `activity://new`
      (setelah v3.9).
