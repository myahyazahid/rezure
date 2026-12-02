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
- [x] Ubah `ServiceManager`, `SettingsState`, dan `DbState` menjadi handle yang bisa di-clone,
      tanpa mengubah perilakunya. `ServiceManager { inner: Arc<Registry> }`,
      `SettingsState(Arc<Mutex<Settings>>)`, `DbState(Arc<Mutex<Connection>>)`, semuanya
      `#[derive(Clone)]`. Pemakaian `settings.0.lock()` / `lock(&db.0)` yang sudah ada tidak
      berubah. `with_php_factory`/`with_dev_factory` hanya berlaku sebelum clone pertama
      (`Arc::get_mut`). Kalau sudah di-clone, factory diabaikan dan dicatat sebagai peringatan,
      bukan panic.
- [x] `services::ctx::{Ctx, EventSink}`, `Ctx::from_app(&AppHandle)` untuk command dan startup,
      dan `Ctx::for_test(services)` yang mengembalikan `(Ctx, Arc<RecordingSink>)`: settings
      default, SQLite in-memory yang sudah dimigrasi, dan sink yang merekam `emit` serta telemetry.
- [x] `telemetry::record` dan `record_error` bisa dipanggil lewat `Ctx`
      (`ctx.record_telemetry`, `ctx.record_error`). Di app diteruskan ke `telemetry::record`,
      di test direkam.
- [x] Catat keputusan dan alasannya di `docs/architecture.md`. File yang ada di
      `docs/v1/architecture.md`, bagian "3b. Action Context (`Ctx`)".

**Beda dari usulan di atas:**
- **`db` berupa `Option<DbState>`, dibaca lewat `ctx.db()`.** `DbState` hanya di-`manage` kalau
  `db::init()` berhasil (`lib.rs`). Kalau gagal, Rezure tetap jalan tanpa database. Dengan
  `DbState` wajib, `from_app` akan gagal di semua command, termasuk start service yang tidak
  butuh database. `ctx.db()` mengembalikan `AppError::Database` dengan pesan yang jelas.
- **`from_app` mengembalikan `Result`.** Gagal (`AppError::NotReady`, variant baru) hanya kalau
  `ServiceManager` atau `SettingsState` belum di-`manage`, yaitu selagi `setup()` masih berjalan.
  Command tidak pernah kena kasus ini, tapi startup dan supervisor (TahapFND-03) bisa.
- **`telemetry::Payload`** (`None`, `Json`, `StackOf(ServiceInfo)`). `telemetry::stack_context`
  membaca runtime yang ter-install di mesin dan memanggil `db_profiles::active()`, yang saat
  pertama kali dipanggil bisa **menulis** file profil. `StackOf` menyerahkan pembuatannya ke sink:
  sink app membangunnya, sink test menyimpannya apa adanya. Dengan begitu test tidak menyentuh
  mesin.
- **Field `events` privat.** Dipanggil lewat `ctx.emit(event, &payload)`, `ctx.record_telemetry`,
  dan `ctx.record_error`. Field `ops` dan `activity` ditambahkan di TahapFND-03/04.

**Fungsi contoh:** `services::lifecycle::start(ctx, id)` berisi logika `start_service` yang lama
(cari service, start, telemetry, dan pengecualian dev server). Command `start_service` sekarang
cukup `Ctx::from_app` lalu satu panggilan di `spawn_blocking`. Test-nya di
`services::lifecycle::tests` (5 test, termasuk start dari thread lain), ditambah 4 test di
`services::ctx::tests`. Snapshot `commands.txt` dibuat ulang. Satu baris berubah, yaitu
`start_service` kehilangan parameter `manager: State<…>`. Parameter itu di-inject Tauri dan
tidak terlihat oleh frontend, yang tetap mengirim `{ id }`.

**Selesai bila:** satu fungsi contoh (misalnya `lifecycle::start`) bisa dipanggil dari test dengan
`Ctx::for_test`, dan app berjalan seperti biasa. ✅ Bagian test selesai 2026-11-30. Cek manual di
app (`npm run tauri dev`, start service dari halaman Services) belum dilakukan.

## TahapFND-03 — Actor dan aliran aktivitas

**Tujuan:** setiap perubahan tahu siapa pelakunya, dan ada satu tempat untuk melihat "apa yang
baru saja terjadi".

- [x] `services::activity::Actor`: `Ui`, `Supervisor`, `Startup`, dan (disiapkan untuk v3.9)
      `Mcp { client: String }`. Di JSON: `{ "kind": "mcp", "client": "…" }`.
- [x] `services::activity::Activity`: aliran aktivitas di memori, 500 entri terakhir
      (`CAPACITY`). Bentuknya handle yang bisa di-clone, di-`manage` di `setup()` sebelum
      `real_services`, dan ada di `Ctx` sebagai `ctx.activity`. Setiap `Entry` berisi `seq`, `at`
      (ms sejak epoch), `actor`, `domain`, `action`, `target`, `outcome` (`Done` /
      `Failed { message }`), dan `detail` opsional. Input-nya `Change::new(actor, domain, action,
      target)` dengan `.failed(msg)` dan `.detail(teks)`.
- [x] `Domain`: `Services`, `Php`, `Node`, `Postgres`, `Composer`, `Projects`, `DevServers`,
      `DbProfiles`, `Connections`, `Databases`, `Settings`, `Hosts`, `Share`, `LocalDb`. Ini yang
      dipakai frontend untuk tahu store mana yang perlu di-refetch (TahapFND-13).
- [x] API `since(timestamp)` untuk mengambil aktivitas setelah waktu tertentu. Nanti dipakai field
      `changes` di MCP. **Tambahan: `after(seq)`.** Dua entri bisa tercatat di milidetik yang sama,
      sehingga `since` tidak bisa membedakannya. Untuk polling berulang (seperti `changes` per sesi
      MCP), yang tepat adalah menyimpan `seq` terakhir lalu memakai `after`. `at` dijaga tidak
      pernah mundur walaupun jam sistem dimundurkan.
- [x] Setiap entri dikirim ke frontend sebagai event `activity://new` lewat `EventSink`
      (`ctx.record_activity(change)`).
- [x] Supervisor mencatat crash (`crashed`, dengan detail "restarting in Ns"), restart (`restart`,
      berhasil atau gagal), dan give-up (`give_up`) ke aliran ini. Setiap tick membuat `Ctx` baru
      lewat `Ctx::from_app`. Tick yang datang sebelum `setup()` selesai dilewati. Event
      `service://changed` yang sudah ada tetap dikirim (frontend belum berubah sampai TahapFND-13).
      Sekalian, `notify_gave_up` membaca settings lewat `ctx` dan tidak lagi memakai
      `lock().unwrap()`.

`lifecycle::start` belum mencatat aktivitas. Itu masuk TahapFND-07, bersama parameter `actor`.

**Selesai bila:** crash yang dipulihkan supervisor tercatat dengan `Actor::Supervisor`, dan unit
test `since()` lolos. ✅ Bagian test selesai 2026-11-30
(`supervisor::tests::a_recovered_crash_is_recorded_as_the_supervisors`, 6 test di
`activity::tests`, 1 test tambahan di `ctx::tests`). Cek manual di app (matikan `php-cgi` dari
Task Manager) belum dilakukan.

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
- [x] `services::ops_lock::OpsLock` (di dalam `Ctx`, di-`manage` di `setup()`):
      `acquire(keys, actor, operation, mode)` mengambil **semua** kunci yang dibutuhkan sekaligus.
      Mengembalikan `OpsGuard` yang melepas semuanya saat di-drop. Ambil-semua-atau-tidak-sama-sekali
      di bawah satu mutex sudah menutup kemungkinan deadlock: tidak ada operasi yang memegang satu
      kunci sambil menunggu kunci lain. Kunci tetap diurutkan (`BTreeSet`), tapi bukan itu yang
      mencegah deadlock.
- [x] Mode `Mode::Try` (langsung gagal kalau sibuk) dan `Mode::Wait(Duration)` (menunggu lewat
      `Condvar`, dengan batas waktu).
- [x] Setiap kunci yang dipegang mencatat `operation`, `actor`, dan `since`, ditambah
      `description` untuk UI ("being restarted by the supervisor (…)"). Bisa ditanya lewat
      `holder(key)`.
- [x] `AppError::ServiceBusy { resource, operation, by, since }` (`since` = detik) untuk mode `try`
      yang gagal, dan untuk mode `wait` yang melewati batas waktu. Untuk kunci service,
      `resource` diganti nama service-nya.
- [x] Lifecycle service lewat `ops_lock`: `services::lifecycle::{start, stop, restart,
      force_stop}(ctx, id, actor)`, dengan helper `with_service`. Mode-nya ditentukan `Actor`
      (`mode_for`): `Ui` dan `Startup` menunggu (`WAIT_FOR_SERVICE` = 16 menit, lebih lama dari
      batas siap database 15 menit), sedangkan `Supervisor` dan `Mcp` langsung dapat `ServiceBusy`.
      Keempat command service menjadi satu panggilan.
      - start kedua saat service sedang starting tidak lagi mengembalikan sukses palsu. Dari UI,
        tombolnya menunggu (mode `wait`). Pemanggil lain mendapat `ServiceBusy`.
      - stop di tengah start menunggu start selesai, lalu stop. Race di TahapFND-01 hilang. Test
        Node-nya ditulis ulang lewat `lifecycle` dan lolos (`while stopping: Starting, stop
        returned Ok(Stopped), start returned Ok(Running), final: Stopped`), tapi **`#[ignore]`
        tetap dipasang** karena butuh Node, sama seperti semua test dev server lain. Race yang sama
        diuji tanpa Node di `lifecycle::tests::a_stop_during_a_start_waits_for_it_then_stops`, yang
        jalan di setiap `cargo test --lib`.
      - `restart` memegang `service:<id>` dari awal stop sampai akhir start.
      - "Start all" memakai mode `wait` per service: dari UI lewat `start_service` (`Actor::Ui`),
        dan saat startup `start_on_launch::start_marked` lewat `lifecycle::start` dengan
        `Actor::Startup`.
      - Telemetry `service.start`, `service.stop`, dan `error.report` hanya untuk `Actor::Ui`, sama
        seperti sebelumnya. Start saat startup memang tidak pernah dilaporkan.
- [x] Supervisor memakai mode `try`. `tick(ctx, now)` melewatkan service yang kuncinya dipegang
      pihak lain. Restart yang jatuh tempo tapi kuncinya keburu diambil tetap dianggap jatuh tempo
      dan dicoba di tick berikutnya.
- [x] Cek `LocalDbService`. Hasilnya lebih parah dari `ProcessService`, karena **tidak punya
      penjaga fase sama sekali**: start dan stop yang barengan langsung bertemu di
      `SqlLocalDB.exe`. Sekarang terlindungi lewat `lifecycle`. `recreate_localdb_instance` dan
      `switch_localdb_release` ikut memegang `service:sqlserver` (operasi `recreate`/`switch`).
      Kunci `localdb` dari tabel di atas menyusul di TahapFND-07.
- [x] UI menampilkan pelaku dari `holder()`: `list_services` mengembalikan
      `lifecycle::ListedService` (`ServiceInfo` + `busy`). Baris di halaman Services menampilkan
      `busy.description` kalau pelakunya bukan `Ui`. Supaya halaman tahu, `with_service` mengirim
      `service://changed` saat kunci diambil dan dilepas oleh pelaku selain `Ui`. Aksi user
      sendiri tidak mengirim event tambahan.
- [x] Unit test: dua start bersamaan, stop di tengah start, restart vs stop, supervisor vs user,
      urutan kunci (tidak deadlock walau dua operasi meminta kunci yang sama dalam urutan berbeda),
      dan batas waktu mode `wait`. Ada di `ops_lock::tests` (7), `lifecycle::tests` (14), dan
      `supervisor::tests::a_service_someone_else_holds_is_left_for_a_later_tick`. Diulang 10 kali
      tanpa gagal.

**Yang masih memanggil `start()`/`stop()` langsung tanpa kunci** (dipindah di tahap domainnya):
stop service yang dibuang di
`ServiceManager::sync_php_pool`/`sync_dev_servers` (masih tanpa kunci service sampai sekarang:
berjalan di dalam `projects::sync` yang memegang `vhosts`, dan service itu dilepas dari daftar
sebelum di-stop sehingga tidak bisa di-start pihak lain), `stop_all` saat keluar atau update
(sengaja tanpa kunci, supaya keluar tidak tertahan 16 menit oleh start yang menggantung), dan
`services::odoo` (sejak TahapFND-11 lewat `lifecycle::start_unreported`/`stop_unreported`). *`service_visibility::set_shown`
sudah lewat kunci sejak TahapFND-07, restart PHP dan switch PostgreSQL sejak TahapFND-09, switch profil database sejak TahapFND-10, delete
project dan start/stop dev server sejak TahapFND-08.*

**Selesai bila:** semua test di atas lolos, dan klik Start/Stop cepat berulang di app tidak pernah
menghasilkan dua server. ✅ Bagian test selesai 2026-11-30. Cek manual di app belum dilakukan.

## TahapFND-05 — Progres dan pembatalan

**Tujuan:** satu cara melaporkan progres dan membatalkan operasi yang lama, yang bisa dipakai UI
sekarang dan job MCP di v3.9.

- [x] `services::progress::Progress`: dibuat per operasi (`ctx.progress(actor)`, atau
      `commands::ui_progress(&app)` untuk command), membawa `operation_id` (UUID), `Actor`, dan
      `CancelToken`. Bentuknya handle yang bisa di-clone. `emit(event, payload)` mengirim event
      lewat `EventSink`. `step(step, percent, message)` menyimpan posisi terakhir, dan
      `status()` membacanya, untuk job MCP di v3.9 yang bertanya, bukan mendengarkan. Helper
      `progress::percent(done, total)`.
- [x] Payload event progres yang sudah ada (`binary://install-progress`,
      `database://export-progress`) ditambah `operationId` dan `actor`, disisipkan di samping
      field yang sudah ada oleh `Progress::emit`. Nama event tetap. Tipe TS di frontend diperbarui
      (`OperationTag` di `src/types/activity.ts`, dan `Actor` dipindah ke sana). Store yang
      menyaring berdasarkan `id` paket tidak berubah.
- [x] `CancelToken`: install binary mengeceknya sebelum mulai, di setiap chunk download (termasuk
      setelah chunk terakhir), sebelum ekstrak, dan di setiap entri zip. Error-nya
      `AppError::Cancelled` (variant baru, "installing PHP 8.4.1 was cancelled"). File download
      sementara selalu terhapus (`TempDownload`). Folder tujuan dihapus kalau sempat diekstrak, dan
      folder kosong yang baru dibuat juga dihapus kalau download gagal atau dibatalkan (tambahan
      kecil: sebelumnya folder kosong itu tertinggal). Export database MySQL/MariaDB memakai token
      yang sama, menggantikan flag `cancelled` miliknya sendiri. `cancel_export` membatalkan token
      dan membunuh dump. Pembatalan lewat token saja juga membunuh dump di poll berikutnya. Tombol
      batal di UI untuk install **tidak** termasuk rilis ini.
- [x] `binaries::emit_progress`, progres export, dan `install_dev_dependencies` pindah ke
      `Progress`. Semua jalur install (`binaries::install`/`install_archive`/`download`,
      `php::install`, `php_ext::install`, `node_catalog`, `postgres_catalog`, `mariadb_catalog`,
      `composer::install`, `msi::install`, `share::ensure_installed`) sekarang menerima
      `&Progress`, bukan `&AppHandle`. Export di ketiga client (MySQL, PostgreSQL, SQL Server)
      menerima `&Progress`, bukan `Option<&AppHandle>`. Baris log `npm install` dikirim lewat
      `progress.emit(LOG_EVENT, …)`, jadi juga membawa `operationId`/`actor` (field tambahan yang
      diabaikan store `logs`), dan baris terakhirnya disimpan sebagai pesan status.
- [x] Unit test: progres terekam di `EventSink` palsu (`progress::tests`, 5 test, ditambah
      `database::tests::export_progress_is_tagged_and_never_done_before_it_is`). Untuk pembatalan
      install menghapus file sementara: `binaries::tests::cancelling`, 3 test yang menjalankan
      `install_archive` asli lewat server HTTP loopback dengan zip ±4 MB. Skenarionya tanpa
      pembatalan, dibatalkan saat download, dan dibatalkan saat ekstrak.

**Belum bisa dibatalkan (tetap seperti v3.7):** export PostgreSQL dan SQL Server, karena `pg_dump`
dan `BACKUP` dijalankan sebagai satu panggilan blocking tanpa handle proses yang bisa dibunuh.
Installer MSI (LocalDB) juga tidak bisa dibatalkan setelah tahap `installing` dimulai.

**Selesai bila:** progres install dan export di UI tampil sama seperti v3.7, dan test pembatalan
lolos. ✅ Bagian test selesai 2026-11-30. Cek manual di app (install versi PHP/MariaDB, export
database lalu batal) belum dilakukan.

## TahapFND-06 — Validasi input dan resolver

**Tujuan:** setiap fungsi aksi bisa menerima input dari pintu yang tidak punya dropdown (temuan H).

- [x] Resolver di service masing-masing. Semuanya mengembalikan objeknya, atau error dengan daftar
      pilihan yang valid. Aturan bersamanya ada di `services::resolve`: `by_name` (id persis
      dulu, lalu id atau alias tanpa beda huruf besar-kecil) dan `version` (versi persis dulu,
      lalu satu-satunya versi yang diawali input itu di batas titik, sehingga `8.3` → 8.3.20 tapi
      bukan 8.30.1; awalan `v` diabaikan). Satu kecocokan langsung dipakai. Lebih dari satu
      menjadi `AppError::Ambiguous`, tidak ditebak. Tidak ada yang cocok menjadi error "not found"
      milik objek itu, lengkap dengan daftar pilihannya.
      - `projects::resolve(id)`: berdasarkan id, dengan nama, domain, dan path sebagai cadangan
        (path dinormalisasi: `/` atau `\`, dengan atau tanpa pemisah di akhir). **Tanpa `ctx`**,
        karena identitas project cukup dari scan. Kalau FND-08 butuh, tinggal ditambah.
      - `php::resolve_installed(version)`, dan yang setara untuk Node, PostgreSQL, dan Composer.
        Setiap modul juga punya `not_installed(version)`, dipakai di error lama, sehingga error
        itu ikut menyebut versi yang ter-install.
      - `db_profiles::resolve(id)`, `connections::resolve(id)`, `ServiceManager::resolve(id)`
        (id, lalu nama tampilan seperti `MariaDB`).
      - Pilihan berupa enum di Rust: `services::runtime::Runtime` (`php`/`node`/`postgres`/
        `composer`, di-parse dari teks termasuk `Node.js`/`postgresql`/`pg`, dengan
        `resolve_installed` dan `ops_key`). Error-nya `AppError::InvalidChoice` dengan daftar
        pilihan. **Sumber log** menyusul di TahapFND-12, saat sumber log didefinisikan
        (*sudah: `logs::resolve_source`, error `InvalidChoice` dengan daftar sumber*).
        **Framework tetap bukan enum**, karena user bisa mendefinisikan framework sendiri.
        Validasinya tetap lewat registry (`UnknownFramework`) seperti sekarang.
- [x] Variant `AppError`: `ServiceNotFound`, `PhpVersionNotFound`, `NodeVersionNotFound`,
      `PostgresVersionNotFound`, `ProjectNotFound`, `ProfileNotFound`, dan `ConnectionNotFound`
      yang sudah ada diubah dari tuple menjadi struct dengan field `available`. Pesannya tetap
      sama, ditambah " - choose one of: …" kalau ada pilihan (maksimal 12, sisanya "and N
      more"). Variant baru: `ComposerVersionNotFound` (sebelumnya Composer memakai
      `CatalogVersionNotFound` untuk versi yang tidak ter-install, pesannya menyesatkan),
      `Ambiguous { what, query, matches }`, dan `InvalidChoice { what, value, available }`.
      Semua tempat lama yang membuat error ini sekarang ikut mengisi `available`. Sekalian,
      `php_catalog::find` kini memakai `CatalogVersionNotFound` ("no PHP version X in the
      catalog"), bukan "not installed".
- [x] Fungsi aksi yang dibuat di TahapFND-07 sampai 11 wajib memanggil resolver sebelum menulis
      apa pun (dicek ulang di TahapFND-14). *(Berlaku di tahap-tahap itu. Sudah dimulai di sini:
      `set_project_php_version`/`set_project_node_version` memanggil `projects::resolve_pin`,
      yang mengecek project dan versi, lalu menyimpan id project dan versi lengkap.)*
- [x] Unit test per resolver: cocok, tidak cocok (pesan menyebut pilihan), dan ambigu. Ada di
      `resolve::tests` (6), `projects::tests::resolving` (4), `connections::tests`,
      `db_profiles::tests`, `services::tests` (2), dan `runtime::tests` (3). Resolver versi per
      runtime hanya membungkus `resolve::version` di atas `installed()`, yang membaca disk, jadi
      aturannya diuji di `resolve::tests` dengan daftar versi palsu.

Resolver profil dan koneksi dipisah jadi `resolve_among(query, &[…])`, supaya test tidak membaca
store asli. Store profil bahkan bisa menulis file saat pertama kali dibaca. Begitu juga
`projects::resolve_among` dan `pin_among`, karena `scan_projects()` membuat folder `www`.

**Selesai bila:** semua resolver dan test-nya ada, dan contoh
`set_project_php_version("tidak-ada", "9.9")` ditolak dengan pesan yang jelas. ✅ Selesai
2026-11-30: `projects::tests::resolving::a_pin_to_a_missing_project_or_version_is_refused`. Project
yang tidak ada ditolak dengan "project not found: tidak-ada - choose one of: …". Versi yang tidak
ada ditolak dengan "php version not installed: 9.9 - choose one of: 8.4.1, 8.3.20". Keduanya
terjadi sebelum SQLite disentuh.

## TahapFND-07 — Domain: services dan LocalDB

- [x] `services::lifecycle::{start, stop, restart, force_stop}(ctx, id, actor)`: resolver
      (`ServiceManager::resolve`, sehingga nama tampilan seperti `MariaDB` juga diterima), kunci
      `service:<id>`, aktivitas, dan telemetry (lewat `Ctx`, payload sama seperti sekarang).
      Command `start_service`/`stop_service`/`restart_service`/`force_stop_service` menjadi satu
      panggilan (sudah sejak TahapFND-04). Aktivitas dicatat untuk semua pelaku, dengan domain
      `DevServers` untuk dev server dan `Services` untuk sisanya (`lifecycle::domain_of`, juga
      dipakai supervisor). Aksi yang ditolak karena `ServiceBusy` **tidak** dicatat, karena tidak
      ada yang berubah. Helper `lifecycle::record` dan `with_keys` (kunci tambahan) dipakai fungsi
      aksi lain.
- [x] `switch_localdb_release`, `recreate_localdb_instance` (kunci `localdb` + `service:sqlserver`),
      `set_service_shown`, dan `open_service_ui` pindah ke service masing-masing:
      `mssql_localdb::{recreate_instance, switch_release}` (rilis divalidasi lewat
      `resolve_release`, dan rilis yang tidak dikenal mendapat `InvalidChoice` dengan daftar
      rilis), `service_visibility::set_shown(ctx, id, shown, actor)` (mengembalikan daftar Manage
      services), dan `lifecycle::open_web_ui`. Sekalian ikut pindah, karena juga berisi logika
      atau telemetry: `list_managed_services` → `service_visibility::managed`,
      `set_service_starts_on_launch` → `start_on_launch::set(ctx, id, on, actor)`, `free_port` →
      `ports::free` (dicatat beserta siapa yang tadinya memegang port), dan `fix_localdb_disk` →
      `localdb_health::fix_disk`. Semua command di `commands/services.rs` sekarang satu
      panggilan, dan tidak ada lagi telemetry di file itu.
      - `set_shown` saat menyembunyikan service menghentikannya lewat `lifecycle::with_service`
        (memegang kunci, dicatat sebagai `stop`), tapi tidak melaporkan `service.stop` ke
        telemetry, sama seperti v3.7. Jalur `service.stop()` langsung yang dicatat di FND-04
        sudah hilang.
      - `service_visibility::resolve_listable` dipakai bersama oleh `set_shown` dan
        `start_on_launch::set`: hanya id yang tampil sendiri (bukan PHP pool, bukan dev server),
        cocok lewat id atau nama.
- [x] Test: start/stop/restart memakai `Ctx::for_test`, aktivitas tercatat, dan telemetry
      terekam. Ada di `lifecycle::tests` (4 test baru: semua verb tercatat dengan pelaku dan
      hasilnya, dev server di domain `DevServers`, busy tidak dicatat, resolve lewat nama tapi
      dicatat dengan id), `service_visibility::tests` (menyembunyikan service yang jalan:
      berhenti, tersimpan, tercatat, tanpa telemetry), `start_on_launch::tests`, dan
      `mssql_localdb::tests`.

**Pendukung baru: `SettingsState` dengan mode in-memory.** `SettingsState(pub Arc<Mutex<…>>,
Persistence)`. `persist(&next)` menulis ke `settings.json`, kecuali untuk
`SettingsState::in_memory` yang dipakai `Ctx::for_test`. Fungsi aksi yang mengubah settings
memakai `ctx.settings.persist`, bukan `settings::save`, sehingga jalur suksesnya bisa dites tanpa
menimpa file settings asli. Akses `.0` yang sudah ada tidak berubah.

**Belum dites otomatis:** `ports::free`, karena butuh proses sungguhan yang memegang port, dan
`localdb_health::fix_disk`, karena butuh UAC. Keduanya hanya pembungkus tipis (aktivitas dan
telemetry) di atas fungsi lama yang tidak berubah. *(Setelah TahapFND-16 ditambahkan
`ports::tests::freeing_a_free_port_is_recorded_without_a_holder` (port kosong: tercatat, tanpa
pemegang) dan `localdb_health::tests::a_failed_fix_is_reported_for_the_user_only_and_always_recorded`
lewat seam `fix_disk_with`. Port yang benar-benar dipegang proses dan perubahan registry yang
asli tetap dicek manual.)*

**Selesai bila:** halaman Services bekerja seperti v3.7, dan semua command di domain ini tipis.
✅ Bagian kode dan test selesai 2026-11-30 (semua command tipis). Cek manual halaman Services di
app belum dilakukan.

## TahapFND-08 — Domain: projects dan vhost

- [x] `services::projects::sync(ctx, actor)`: pindahan `sync_vhosts_and_reload` dan
      `reload_nginx_if_running`, di bawah kunci `vhosts`. `lib.rs` (startup) memanggil fungsi ini
      dengan `Actor::Startup`. Parameter `context` (teks untuk log) dihapus. Sinkron hanya dicatat
      sebagai aktivitas (`sync_vhosts`) kalau file vhost benar-benar berubah, supaya membuka
      halaman Projects tidak membanjiri aliran aktivitas. Versi `sync_locked` dipakai fungsi aksi
      yang sudah memegang `vhosts` (aturan target 8).
- [x] `services::projects::list(ctx)`: gabungan scan + riwayat + pin + anotasi stack, **tanpa**
      sinkron dan tanpa reload. **Juga tanpa menulis apa pun**: `merge_saved_state` dulu ikut
      memanggil `db::projects::upsert_seen` (mencatat project sebagai "pernah terlihat"), dan itu
      sekarang pindah ke `refresh_and_list` (aturan target 4). Tanpa database, `list` tetap jalan
      tanpa riwayat dan pin (dulu command-nya gagal dengan "state not managed").
- [x] `services::projects::refresh_and_list(ctx, actor)`: `sync` lalu `list`, lalu catat project
      sebagai "pernah terlihat". Dipakai command `list_projects`, sehingga perilaku UI tetap sama.
- [x] `services::projects::{link, unlink, delete, set_framework, set_php_version,
      set_node_version, open_site}`, ditambah `open_folder`, `open_terminal`, `create`,
      `reload_frameworks`, dan `preview_link`, dengan resolver, kunci `project:<id>` + `vhosts`
      (`config:links` untuk link/unlink, dan `service:dev-<id>` untuk delete, yang menghentikan
      dev server langsung karena kuncinya sudah dipegang), serta `Actor`. Semua dicatat sebagai
      aktivitas `Projects`. Kunci project memakai mode `wait` 60 detik untuk semua pelaku, karena
      semua aksi project singkat. Telemetry `project.linked`/`project.framework_changed` hanya
      untuk `Actor::Ui`, lewat `telemetry::framework_event` (menggantikan `record_framework`
      yang butuh `AppHandle`). Fungsi tingkat rendah yang namanya bentrok diganti nama:
      `register_link`, `remove_link`, `trash_folder`, dan `store_framework`.
      - `sync_hosts` sekalian pindah ke `hosts::sync(ctx, actor)` (kunci `hosts`), karena
        command-nya memanggil sinkron vhost yang ikut pindah. Ini sebenarnya rencana
        TahapFND-11.
      - `commands/dev_servers.rs` ikut diubah karena memakai `sync_vhosts_and_reload` dan
        `start_and_wait`: helper-nya sekarang `projects::sync`, `start_and_wait` pindah ke
        `services::dev_servers::start_and_wait(ctx, project, actor)` (lewat `lifecycle::start`,
        sehingga terkunci dan tercatat), dan stop/stop all lewat `lifecycle::stop`. Sisa
        pemindahan dev server tetap di TahapFND-11.
- [x] Helper `terminal_pins` dan `mark_opened` pindah ke service.
- [x] `services::agent_docs::gather` memakai `projects::list` dan resolusi versi yang sama dengan
      `php_pool` (`php_pool::effective_pin`, fungsi baru yang juga dipakai `wanted_versions`).
      Salinan logikanya (baca pin sendiri dari SQLite, scan sendiri, dan filter pin sendiri)
      dihapus. Output `AGENTS.md` dibandingkan dengan snapshot TahapFND-01: sama.
- [x] Doc comment di `services/projects.rs`, `services/vhosts.rs`, dan `db/projects.rs` yang
      merujuk ke `commands::projects` diperbarui. Tidak ada lagi kode di luar `commands/` dan
      registrasi di `lib.rs` yang memanggil `commands::`. Yang tersisa hanya empat doc comment
      milik FND-09/10.
- [x] Test: `list` tidak memanggil reload nginx, `refresh_and_list` memanggilnya, `delete`
      menghentikan dev server dulu, dan pin versi yang tidak ter-install ditolak. Ada di
      `projects::actions::tests` (6 test, termasuk "tidak ada perubahan = tidak reload" dan
      "hapus pin tercatat").

**Seam baru: `projects::Hosting`** (`services/projects/hosting.rs`), ada di `Ctx` sebagai
`ctx.hosting`. Isinya scan project, tulis vhost, reload nginx, dan buang folder ke Recycle Bin.
App memakai `Nginx`, yang memanggil fungsi lama tanpa perubahan. Test memakai `FakeHosting`, yang
mencatat setiap panggilan berurutan. Tanpa seam ini, tes yang diminta di atas akan menulis file
vhost asli di Rezure home dan membuang folder asli. `projects::resolve` dan `resolve_pin` sekarang
menerima `ctx` dan memindai lewat `ctx.hosting`.

**Selesai bila:** hasil `list_projects` sama dengan snapshot TahapFND-01, dan `AGENTS.md` tidak
berubah. ✅ Selesai 2026-11-30: kedua snapshot lolos tanpa dibuat ulang. Cek manual halaman
Projects di app belum dilakukan.

## TahapFND-09 — Domain: versi runtime aktif

- [x] `services::php::switch_active(ctx, version, actor)`: resolver, kunci `runtime:php` +
      `php_path` + `service:php`, lalu ganti versi, simpan settings, sinkron link PATH, dan restart
      PHP kalau sedang jalan. Mengembalikan `PhpSwitchResult` seperti dulu (struct-nya pindah dari
      command ke `services::php`). Restart yang gagal dilaporkan di samping hasil, bukan sebagai
      error.
- [x] `services::node::switch_active`, `services::postgres::switch_active`, dan
      `services::composer::switch_active`: pola yang sama. Ketiganya, dan PHP, memakai satu alur di
      `services::runtime::switch_active(ctx, runtime, version, actor)`. Perbedaannya ditentukan
      `Runtime`: `service_id()` (php, postgres), `has_path_link()` (semua kecuali PostgreSQL), dan
      field settings (Composer memang tidak punya, sama seperti v3.7). Perilaku lama tiap runtime
      dipertahankan:
      - PostgreSQL di-stop **sebelum** ganti versi (data directory per versi mayor) lalu di-start
        sesudahnya. Stop yang gagal membatalkan switch. Start yang gagal dikembalikan sebagai
        error, tapi versinya tetap tersimpan. Pindah ke versi yang sedang aktif tidak melakukan
        apa-apa.
      - PHP ganti versi dulu, lalu `restart()`.
      - Penyimpanan settings dan sambungan ulang link PATH bersifat best-effort (dicatat di log,
        tidak mengembalikan error), sama seperti v3.7. Settings memakai `ctx.settings.persist`.
      - `postgres::switch(manager, version)` yang lama dihapus.
      - Restart/stop/start service selama switch memegang `service:<id>` dan dicatat sebagai
        aktivitas `Services`. Switch-nya sendiri dicatat di domain runtime (`Php`, `Node`,
        `Postgres`, `Composer`).
- [x] Install dan hapus versi (`binaries::install`, `remove_php_version`, dan sejenisnya) dengan
      kunci `install:<paket>@<versi>` dan `Progress` dari TahapFND-05. Helper bersamanya ada di
      `services::installs::{run, remove}`: kunci mode **try** untuk semua pelaku (install kedua dari
      versi yang sama ditolak dengan `ServiceBusy`, tidak diunduh dua kali), `Progress` dari
      `ctx.progress(actor)`, dan aktivitas. Fungsi aksinya `php::install_version`,
      `php::remove_version` (memakai resolver), `php_ext::install_extension`
      (`install:php-ext-<id>@<php>`), `node_catalog::install_version`,
      `postgres_catalog::install_version`, `mariadb_catalog::install_version`,
      `composer::install_version`, dan `installs::install_binary` (dispatcher Install di kartu
      service: PostgreSQL terbaru dengan kunci versi sungguhan lewat `postgres_catalog::newest()`,
      installer MSI, atau zip manifest). Langkah susulan yang dulu ada di command (sambung ulang
      link `node`/`composer`, `connections::ensure_postgres`/`ensure_localdb`,
      `localdb_bridge::start`) ikut pindah ke fungsi aksi.
      `commands::ui_progress` sekarang hanya dipakai `share_project` dan
      `install_dev_dependencies` (TahapFND-11).
- [x] Doc comment `services/php.rs:19` dan `services/process.rs:2383` diperbarui, begitu juga
      `process.rs:388`/`1531`. Referensi `commands::` di `services/` tinggal satu, yaitu
      `db_profiles.rs` (FND-10).
- [x] Test: settings tersimpan, link PATH ikut pindah kalau aktif, restart hanya kalau sedang
      jalan, dan versi yang tidak ter-install ditolak. Ada di `runtime::tests` (8 test baru),
      memakai `RuntimeSystem` palsu (lihat di bawah): termasuk restart gagal dilaporkan di samping,
      urutan stop → ganti → start PostgreSQL, PostgreSQL ke versi yang sama tidak melakukan
      apa-apa, dan Node/Composer tanpa service. Ditambah `installs::tests` (3 test). Test
      `#[ignore]` PostgreSQL yang memakai dua versi sungguhan dipindah ke `switch_active`.

**Seam lokal: `runtime::RuntimeSystem`** (`resolve`, `active`, `activate`, `path_link_on`,
`relink`). Seam ini bukan field `Ctx`, karena hanya alur switch yang butuh. Implementasi asli
`ThisMachine` memanggil `<runtime>::set_active`, `php_path::enabled` (sekarang `pub`),
`php_path::sync`, dan `php_path::sync_tool`. Tanpa seam ini, test akan mengganti PHP aktif untuk
seluruh proses test dan menyentuh PATH user.

**Selesai bila:** ganti versi PHP/Node/PostgreSQL di app bekerja seperti v3.7, termasuk `php -v`
di terminal baru. ✅ Bagian kode dan test selesai 2026-11-30. Cek manual di app (termasuk `php -v`
di terminal baru dengan "Use Rezure's PHP everywhere" aktif, dan versi tetap setelah Rezure dibuka
ulang) belum dilakukan.

## TahapFND-10 — Domain: profil database dan koneksi

- [x] `services::db_profiles::switch(ctx, id, actor)`: seluruh urutan `switch_db_profile`
      termasuk rollback dan `connections::clear_active`, di bawah kunci `db_profile` +
      `service:<db>` (+ `config:connections`, karena `clear_active` menulis `connections.json`).
      Urutannya persis seperti dulu: gerbang `check_can_switch_to`, kembali ke server lokal, stop
      kalau tadinya `Running`, `set_active`, start, lalu rollback ke profil sebelumnya hanya kalau
      tadinya ada server yang jalan. `SwitchResult` pindah ke service, bentuknya sama. Profil
      dicari lewat resolver. Stop/start dicatat di `Services`, switch-nya di `DbProfiles` (gagal
      atau rollback dicatat sebagai `Failed`, dan profil yang terpilih tapi servernya gagal start
      dicatat beserta alasannya di `detail`).
- [x] Doc comment `services/db_profiles.rs:407` diperbarui (bukan lagi "caller's job").
      Sekarang **tidak ada lagi** rujukan `commands::` di `services/`.
- [x] `add_db_profile`: mapping request tetap di command (`AddProfileRequest` → `AddProfile`),
      validasi path dan engine di service. Validasi itu memang sudah ada di `db_profiles::add`.
      Fungsi aksinya `add_profile(ctx, request, actor)` dan `remove_profile(ctx, id, actor)`
      (dengan resolver), kunci `db_profile`, dan aktivitas.
- [x] `connections::{test, add, remove, use}` pindah ke service, dengan kunci `config:connections`:
      `connections::test` (memilih probe MySQL/PostgreSQL/SQL Server), `add_connection` (termasuk
      menyimpan password SSH setelah id dibuat), `remove_connection`, `set_connection_password`,
      `use_connection`, dan `use_local`. `ConnectionRequest` dan `TargetResult` pindah ke
      `services::connections`, dengan bentuk JSON yang sama. Semua pakai resolver (id atau nama)
      dan dicatat di `Connections`. Aktivitas `set_password` tidak memuat password.
- [x] Test `switch`: sukses; profil tujuan gagal start dengan rollback ke profil lama; gagal start
      tanpa server sebelumnya (profil tetap dipilih); cek gagal sebelum apa pun dihentikan. Ada di
      `db_profiles::tests::switching` (5 test, ditambah profil yang tidak dikenal), dengan urutan
      panggilan diperiksa persis (`use_local` → `stop` → `select` → `start` → rollback).

**Seam lokal: `db_profiles::ProfileSystem`** (`resolve`, `check`, `active`, `set_active`,
`use_local_server`, `list`). Implementasi asli `SavedProfiles` memanggil fungsi lama. Tanpa seam
ini, test akan menulis `profiles.json` dan `connections.json` asli, dan butuh datadir sungguhan
untuk `check_can_switch_to`.

**Belum dites otomatis:** fungsi aksi koneksi. Semuanya menulis `connections.json` dan Credential
Manager lewat store global, dan hanya membungkus fungsi lama dengan kunci, resolver, dan
aktivitas. *(Setelah TahapFND-16 dites lewat seam lokal `connections::ConnectionSystem`, dengan
implementasi asli `SavedConnections`: 6 test di `connections::tests::actions`. Isinya urutan
tulis dengan kunci `config:connections` dipegang, password SSH disimpan setelah koneksi dibuat,
add yang gagal tidak menyimpan password SSH, resolve lewat nama tapi dicatat dengan id, tidak ada
password di aktivitas, `use_local`, koneksi tidak dikenal ditolak sebelum menulis, dan MCP
ditolak saat store sibuk.)*

**Selesai bila:** keempat skenario `switch` lolos di test, dan ganti profil di app (termasuk datadir
Laragon) bekerja seperti v3.7. ✅ Bagian test selesai 2026-11-30. Cek manual di app belum
dilakukan.

## TahapFND-11 — Domain: dev server, settings, install, dan lain-lain

- [x] Dev server: `start_and_wait`, `dev_spec`, `stop_all`, `install_dependencies` (dengan
      `Progress`), dan `set_config` (kunci `config:dev_servers`) pindah ke `services::dev_servers`.
      *(`start_and_wait` sudah pindah di TahapFND-08, dan start/stop/stop all sudah lewat
      `lifecycle`.)*
- [x] `services::settings::update(ctx, patch, actor)`: simpan dan efek sampingnya, ditambah penanda
      field yang tidak boleh diubah oleh `Actor` tertentu. Dipakai v3.9 untuk `mcp_access` dan
      pengaturan telemetry.
- [x] `php::diagnose_project`, `binaries::install` (sisa yang belum di TahapFND-09), `share`
      (start/stop share), `hosts::sync` (kunci `hosts`; *sudah di TahapFND-08*), dan `support::submit_ticket` pindah ke
      service.
- [x] Command lain yang ternyata berisi logika, kalau ditemukan saat mengerjakan tahap ini.

*(Rencana di atas dicentang berdasarkan bagian "Hasil" di bawah.)*

**Hasil:**
- [x] Dev server: semua aksi dialog pindah ke `services::dev_servers`: `refresh_and_list`,
      `statuses`, `configure` (kunci `config:dev_servers` + `project:<id>`), `start_server`,
      `stop_server`, `stop_all_servers`, `install_dependencies` (`Progress` dari `ctx`, kunci
      `install:dependencies@<project>` mode try), dan `stop_outside_server`. Semua dicatat di
      `DevServers`, dan masing-masing mengembalikan baris dialog setelah `projects::sync`, seperti
      dulu.
- [x] `services::settings::update(ctx, patch, actor)`. `SettingsPatch` pindah ke sana, dan
      `protected_from(actor)` adalah daftar field yang tidak boleh diubah pelaku tertentu. Saat ini
      `shareUsageData` untuk `Actor::Mcp`, dan v3.9 menambah `mcp_access` ke daftar yang sama. Field
      terlarang menolak seluruh patch dengan `AppError::SettingLocked` (variant baru). Perubahan
      bersifat semua-atau-tidak-sama-sekali: autostart yang ditolak OS atau `settings.json` yang
      gagal ditulis tidak mengubah apa pun di memori. **Ini beda kecil dari v3.7**, yang mengubah
      memori dulu lalu gagal menyimpan. Start with Windows tetap dikirim ke OS setiap kali field
      itu ada, seperti dulu, karena itulah cara registrasi yang dihapus dari Windows kembali.
      Autostart lewat seam baru `ctx.autostart` (`settings::Autostart`; `AppAutostart` di app,
      `FakeAutostart` di test). `get_settings` dan `storage_paths` juga pindah (`settings::current`,
      `settings::storage_paths`). Aktivitas `Settings` mencatat nama field yang berubah, bukan
      nilainya.
- [x] `php::diagnose_project` → `doctor::check_project(ctx, project)` (resolver + status
      Mailpit/LocalDB/PostgreSQL dari `ctx.services`). `binaries::install` sudah tuntas di
      TahapFND-09. `share` → `share::share_project`/`stop_sharing` (resolver, `Progress` untuk unduh
      cloudflared, aktivitas `Share`). `hosts::sync` sudah di TahapFND-08. `support::submit_ticket`
      → `support::submit(payload, device_id, app_version)`: `SubmitTicketPayload` dan keputusan
      "sertakan info sistem" pindah ke service, sedangkan id perangkat dan versi app tetap diambil
      command dari state Tauri.
- [x] Command lain yang ternyata berisi logika: `open_php_drop_in_dir`/`php_drop_in_dir`
      (`php::drop_in_dir`/`open_drop_in_dir`), `open_php_config_dir` (`php::open_config_dir`),
      `open_dumps_folder` (`database::open_dumps_dir`), `open_external_link`
      (`launcher::open_link`), serta role PostgreSQL (`postgres_roles::{create_role,
      set_role_password, drop_role}`, dengan aktivitas `Databases`, tanpa password).
- [x] **Keputusan Odoo** (tertunda dari TahapFND-04): `odoo::{connect, restore, control,
      repair_login}` sekarang menerima `ctx` + `actor`, dan menyalakan/mematikan PostgreSQL Rezure
      lewat `lifecycle::start_unreported`/`stop_unreported` (fungsi baru: terkunci dan tercatat,
      tapi tanpa telemetry `service.start`, yang hanya untuk tombol Start di halaman Services).

Pemindaian ulang semua 139 command: badan terpanjang tinggal 11 baris (`add_db_profile`, mapping
form yang memang tetap di command). Tidak ada lagi command yang menerima `State<ServiceManager>`,
`State<SettingsState>`, atau `State<DbState>`. Yang belum menerima `Ctx`/`Actor` adalah aksi
halaman Databases (create/drop/import/export database), dan itu memang satu panggilan dan tidak
ada di rencana tahap 07–11. Dicatat untuk dicek di TahapFND-14.

**Selesai bila:** semua command di tabel temuan A sudah tipis. ✅ Selesai 2026-11-30.
`cargo test --lib`: 796 lolos (4 test baru di `settings::tests`). Cek manual di app belum dilakukan.

## TahapFND-12 — Buffer log di Rust

**Tujuan:** log dikelola di backend, sehingga tidak hilang sebelum halaman Logs dibuka dan bisa
dibaca pintu lain (temuan G).

- [x] `services::logs::Logs`: buffer per sumber (setiap service, dan dev server per project),
      1.000 baris per sumber (`CAPACITY`), sama dengan batas frontend. Bentuknya handle yang bisa
      di-clone, di-`manage` di `setup()` sebelum `real_services`, dan ada di `Ctx` sebagai
      `ctx.logs`. Setiap `LogLine` berisi `seq` (naik terus lintas sumber), `at` (ms sejak epoch,
      tidak pernah mundur), `source`, `stream` (`stdout`/`stderr`/`file`), `level`
      (`info`/`warn`/`error`), dan `text`. API: `push`, `backlog(source?, lines)`,
      `after(source?, seq)`, `last_seq`, `sources`.
- [x] Klasifikasi level dipindah ke Rust (`logs::classify`), aturan per aturan, tanpa crate
      `regex`: `[level]` (MariaDB, nginx), `PHP Warning`/`PHP Fatal error` (PHP), `WARNING:`/
      `ERROR:` (PostgreSQL, huruf besar saja), `level=…` (Mailpit), lalu cadangan pencarian kata
      "error"/"fatal"/"warn". `LEVEL_WORDS`, `DECLARED_LEVEL`, dan `classify` dihapus dari
      `src/stores/logs.ts`.
- [x] `ProcessService` menulis setiap baris ke buffer (`spawn_log_reader` → `logs.push`), **baru
      kemudian** memberi tahu `LogSink`. `LogSink` sekarang menerima `&LogLine` yang sudah jadi,
      dan di app mengirimkannya apa adanya sebagai `service://log`. Buffer dipasang lewat
      `.with_logs(logs)` (seperti `with_crash_sink`), sehingga konstruktor dan test yang ada tidak
      berubah. Tail 40 baris khusus dev server dihapus: `diagnose` membaca
      `logs.after(id, spawn_seq)` (output sejak spawn terakhir, baris kosong dilewati, 40 terakhir).
      Output `npm install` (`install_dependencies`) juga masuk buffer dev server-nya.
- [x] Command `log_backlog(source?, lines?)` (`commands/logs.rs`, satu panggilan ke
      `logs::backlog`). Tanpa `source`: gabungan output semua service, terurut `seq`. Dengan
      `source`: di-resolve (id atau nama) lewat `logs::resolve_source`, error-nya `InvalidChoice`
      dengan daftar sumber. `lines` default dan maksimal 1.000. Store `logs` mendengarkan event
      **dulu**, lalu mengambil backlog, lalu menambahkan event yang datang selama backlog dimuat.
      Baris yang `seq`-nya sudah ada dilewati, jadi tidak ada baris yang hilang atau dobel.
- [x] Sumber berbasis file: `nginx/error.log` (nginx menulis error-nya ke file, bukan ke stderr)
      dan `sqlserver/error.log` (LocalDB, UTF-16). `logs::sources(ctx)` adalah satu daftar sumber:
      output setiap service (kecuali LocalDB, yang tidak punya output), buffer yang servicenya
      sudah hilang (misalnya dev server yang dihapus), lalu file. File dibaca saat diminta, hanya
      512 KB terakhir, dan baris pertama yang terpotong dibuang. Dipakai `read_log` di v3.9.
- [x] Test: `logs::tests` (13 test): buffer berputar per sumber (sumber yang ramai tidak
      menggeser sumber lain), kapasitas 1.000, backlog terurut lintas sumber, `after`, waktu tidak
      mundur, bentuk JSON, resolver sumber, daftar sumber, file UTF-8/UTF-16/hilang/besar, dan
      klasifikasi 38 baris contoh dari nginx, PHP, MariaDB, PostgreSQL, Mailpit, dev server,
      serta kasus pinggir. Ekspektasi ke-38 baris itu dicek dengan menjalankan `classify` JS yang
      lama di Node: 0 beda. Ditambah 2 test di `process::tests`: baris sudah ada di buffer saat
      sink diberi tahu, dan diagnosis dev server hanya membaca output run terakhir.

**Beda dari v3.7 yang terlihat user:**
- Logs dan badge error di sidebar ikut menampilkan baris dari sebelum window dimuat.
- Waktu baris adalah waktu backend menerimanya, bukan waktu frontend menerimanya (formatnya sama,
  `HH:MM:SS`).
- **Clear** hanya mengosongkan halaman. Buffer di backend tetap ada, jadi setelah window dimuat
  ulang baris lama muncul lagi. Disengaja: log tidak dihapus untuk pintu lain (`read_log` MCP).
- Payload `service://log` berubah dari `{ serviceId, stream, line }` menjadi `LogLine`
  (`source`, `text`, ditambah `seq`, `at`, `level`). Pendengarnya hanya store `logs`.

**Selesai bila:** halaman Logs yang dibuka beberapa menit setelah service start tetap menampilkan
baris awal, dan pewarnaan level sama seperti v3.7. ✅ Bagian kode dan test selesai 2026-11-30.
Cek manual di app belum dilakukan.

## TahapFND-13 — Sinkron UI dari aktivitas

**Tujuan:** UI ikut ter-update saat ada perubahan dari pelaku selain UI itu sendiri (temuan F).

- [x] Satu composable `useActivity` (`src/composables/useActivity.ts`) yang mendengarkan
      `activity://new` dan meneruskannya ke store sesuai `domain`. Dipanggil sekali di `App.vue`,
      sebelum fetch awal, supaya perubahan yang datang di antaranya tidak terlewat. Logika filter
      dan penggabungannya dipisah ke `src/composables/activitySync.ts`
      (`createRefetchScheduler`), yang tidak bergantung pada Vue, Pinia, atau Tauri.
- [x] Store yang di-refetch per domain:
      | Domain | Refetch |
      |---|---|
      | `services` | `services.fetchAll`, daftar Manage services (kalau sudah pernah dibuka) |
      | `localDb` | `services.fetchAll` |
      | `php` | `php.fetchAll`, status link PATH |
      | `node` | `node.fetchVersions`, status link PATH |
      | `postgres` | `postgres.fetchVersions` |
      | `composer` | `composer.fetchStatus` + `fetchVersions`, status link PATH |
      | `projects`, `hosts` | `projects.fetchAll` (yang juga membaca ulang services) |
      | `share` | `projects.restoreShareStatus` |
      | `devServers` | `devServers.fetchStatuses`, baris dialog dev server (kalau sudah pernah dibuka) |
      | `dbProfiles` | `dbProfiles.fetchAll`, `databases.fetchAll` |
      | `connections` | `dbConnections.fetchAll`, `databases.fetchAll` |
      | `databases` | `databases.fetchAll` |
      | `settings` | `settings.fetchAll` (kalau halaman Settings sudah pernah dibuka), `appearance.load`, `decorations.load` |
- [x] Hanya untuk aktivitas dari pelaku selain `Ui`. Refetch digabung: entri pertama membuka
      jendela 300 ms (`REFETCH_DELAY_MS`), semua entri di dalamnya ikut satu putaran, dan setiap
      fungsi refetch jalan sekali per putaran walau diminta beberapa domain (dibandingkan lewat
      identitas fungsinya). **Beda kecil dari "debounce":** jendelanya tidak diperpanjang oleh
      entri berikutnya, supaya aliran yang terus-menerus tetap me-refresh halaman, bukan
      menundanya terus. Refetch yang gagal diabaikan, karena store yang bisa gagal menyimpan
      error-nya sendiri.
- [x] `service://changed` tetap dikirim selama v3.8. Store `services` tidak lagi mendengarkannya
      sendiri. **Beda dari rencana:** event itu tidak bisa dibuang dari frontend, karena dipakai
      `lifecycle::with_service` saat kunci diambil pelaku selain `Ui`. Itulah yang membuat
      halaman Services menampilkan "being restarted by the supervisor" selama prosesnya berjalan,
      sedangkan aliran aktivitas baru mencatat setelah aksinya selesai. Jadi `useActivity` juga
      mendengarkan `service://changed`, dan meneruskannya ke penjadwal yang sama sebagai
      perubahan domain `services`.
- [x] Test: `src/composables/__tests__/activitySync.test.ts` (9 test). Aktivitas
      `Supervisor` di domain `Php` memicu refetch store `php` setelah 300 ms, aktivitas `Ui`
      tidak, `Startup` dan `Mcp` ikut dihitung, satu burst lintas domain = satu refetch per
      store, `service://changed` lewat `touch`, domain tanpa daftar diabaikan, refetch yang gagal
      tidak menghentikan yang lain, serta `flush`/`dispose`. **Tanpa dependensi baru:** test
      dijalankan `node --test` langsung dari source (Node 24 menjalankan TypeScript lewat type
      stripping), lewat `npm run test:unit`. Karena itu `activitySync.ts` hanya punya `import
      type`. `tsconfig.node.json` ikut memeriksa tipe file test.

**Selesai bila:** crash PHP yang dipulihkan supervisor dan perubahan saat startup langsung tampil
di UI tanpa membuka ulang halaman. ✅ Bagian kode dan test selesai 2026-12-01. Cek manual di app
(matikan `php-cgi` dari Task Manager dengan halaman Services terbuka) belum dilakukan.

## TahapFND-14 — Penegakan dan pembersihan

- [x] Cek otomatis: `src-tauri/src/architecture.rs`, test biasa yang ikut jalan di setiap
      `cargo test --lib`. Test ini membaca source crate sendiri. Komentar, isi string/char literal,
      item `#[cfg(test)]`, dan file yang `mod`-nya `#[cfg(test)]` dibuang dulu, jadi yang dicek
      hanya kode yang ikut rilis. Lexer kecilnya tanpa dependensi baru. Ada tiga aturan:
      - `nothing_outside_commands_reaches_into_them`: identifier `commands` tidak muncul di luar
        `commands/`, kecuali di `lib.rs` untuk `mod commands;` dan daftar `generate_handler![…]`.
        Jadi bukan cuma `use crate::commands`, tapi juga path `crate::commands::x` di tengah kode.
      - `no_lock_unwrap_outside_tests`: tidak ada `.lock()`/`.read()`/`.write()` yang diikuti
        `.unwrap()`/`.expect(`, termasuk yang dipecah ke beberapa baris.
      - `commands_are_doors` (tambahan, untuk aturan target 1): command tidak menyebut
        `ServiceManager`, `SettingsState`, atau `DbState` (state diambil lewat `Ctx`), dan tidak
        memanggil telemetry.

      Ditambah 8 test untuk scanner-nya sendiri (literal, raw string, komentar nested, lifetime vs
      char, item test, `lib.rs`). Setiap aturan juga sudah dicoba dengan pelanggaran yang
      disisipkan sementara, dan ketiganya gagal dengan menyebut `file:baris` yang benar.
      **CI ditambahkan setelah tahap ini** (`.github/workflows/ci.yml`, lihat
      `docs/v1/architecture.md` §8): job frontend (oxlint, eslint, vue-tsc, vite build,
      `test:unit`) dan job backend (`vite build`, fmt, clippy `-D warnings`, `cargo test --lib`),
      keduanya di `windows-latest`. Sebelum ada workflow itu, repo tidak punya CI sama sekali.
- [x] Sisa `lock().unwrap()` di kode non-test diganti helper TahapFND-01: 21 tempat, yaitu 6 di
      `lib.rs` (tray, heartbeat, telemetry saat keluar dan saat start) dan 15 cache/cell versi
      aktif dan katalog di `composer`, `composer_catalog`, `db_profiles`, `mariadb_catalog`,
      `node`, `node_catalog`, `php`, dan `php_catalog`. Sisanya hanya di test, dan sekarang dijaga
      oleh test di atas.
- [x] Command dicek terhadap aturan target 1, 3, 6, 7, dan 8. Bukan hanya yang disentuh tahap
      07–11, tapi semua 142 command, beserta semua tempat yang mengambil kunci:
      - **Aturan 1:** semua command satu panggilan. Yang terpanjang tetap `add_db_profile`
        (mapping form). `stop_services_for_update` sekarang lewat `ctx.services`, bukan
        `app.state::<ServiceManager>()`. `commands::ui_progress` dihapus karena tidak ada lagi
        yang memakainya.
      - **Aturan 3 dan 6:** fungsi aksi 07–11 menerima `Ctx` + `Actor`, memakai resolver, dan
        mencatat aktivitas. Fungsi baca (`list`, `statuses`, `check_project`, buka folder,
        terminal, atau editor) memang tidak mencatat apa-apa.
      - **Aturan 7:** tidak ada command yang berubah dari sync ke async sejak snapshot
        TahapFND-01 (dibandingkan per command). **Temuan:** resource `php_path` dikunci
        `runtime::switch_active`, tapi ada tiga jalur yang mengubahnya tanpa kunci:
        `enable_php_path`/`disable_php_path` (async sejak v3.7), dan sambung ulang link `node`/
        `composer` setelah install. Diperbaiki dengan `php_path::set_enabled(ctx, on, actor)`
        (kunci `php_path`, aktivitas `Php` `enable_path`/`disable_path`) dan
        `php_path::relink_tool(ctx, tool, actor)` (kunci `php_path` setelah kunci install
        dilepas, mode wait 60 detik). Test: `php_path::tests::the_toggle_is_refused_while_a_switch_holds_the_links`.
      - **Aturan 8:** ke-12 tempat yang mengambil kunci di `services/` sudah dibaca satu per
        satu. Tidak ada yang mengambil kunci kedua sambil memegang kunci pertama: `configure`,
        `install_dependencies`, `create`, `add_profile`/`remove_profile`, dan installs melepas
        kunci sebelum langkah susulan (`refresh_and_list`, `sync`, relink), sedangkan
        `hosts::sync` menjalankan `projects::sync` dulu baru mengambil `hosts`. Fungsi yang sudah
        memegang `vhosts` memakai `sync_locked`.
      - **Halaman Databases** (catatan TahapFND-11): `create_database`, `drop_database`,
        `export_database`, dan `import_sql` sekarang lewat `database::{create, delete, export,
        import}(ctx, …, actor)`, dicatat di `Databases` (tanpa path file import), sehingga
        halaman Databases yang terbuka ikut ter-refresh kalau pelakunya bukan UI. Tidak pakai kunci
        `ops_lock`, karena server database sudah memisahkan statement dan tidak ada file milik
        Rezure yang disentuh. Validasi nama tetap di `validate_identifier`. Test:
        `database::tests::database_actions_refuse_a_bad_name_and_record_it`.
- [x] Daftar command dibandingkan dengan snapshot TahapFND-01 (`git show c1eba21:…/commands.txt`).
      Jumlahnya 139 → 142, dengan tiga command baru yang semuanya dipakai frontend: `log_backlog`
      (TahapFND-12), `open_project_editor`, dan `list_code_editors` (shortcut VS Code). Tidak ada
      yang hilang atau berganti nama, dan semua argumen yang dikirim frontend tetap sama. Yang
      berubah:
      - parameter yang di-inject Tauri (`State<…>` → `app: AppHandle`), tidak terlihat oleh
        frontend;
      - tujuh command yang dulu tidak bisa gagal sekarang mengembalikan `Result`
        (`list_services`, `list_managed_services`, `get_settings`, `list_dev_servers`,
        `dev_server_statuses`, `use_local_db_profile`, `stop_sharing`). Gagalnya hanya mungkin
        dengan `NotReady` selagi `setup()` berjalan, dan semua pemanggilnya di store sudah lewat
        `try`/`await` yang menangani error;
      - `list_services` mengembalikan `ListedService` (`ServiceInfo` di-flatten + `busy`),
        sehingga field lama tetap ada di tempat yang sama.

      Semua `invoke()` di `src/` cocok dengan command yang terdaftar, dan semua command yang
      terdaftar ada. Satu command terdaftar tidak pernah dipanggil frontend, yaitu
      `active_db_profile`, dan itu sudah begitu sejak sebelum v3.8. Snapshot dibuat ulang untuk
      lima signature yang berubah di tahap ini (`app: AppHandle` di `create_database`,
      `drop_database`, `import_sql`, `enable_php_path`, dan `disable_php_path`).
- [x] `docs/telemetry-contract.md`: tabel "Error kinds added in 3.8.0". Dari variant baru, hanya
      `ServiceBusy` yang bisa terkirim sebagai `error.report` (start/stop/restart dari halaman
      Services atau recreate/switch LocalDB yang menunggu 16 menit). `ServiceNotFound`/
      `Ambiguous`/`InvalidChoice` tidak terkirim, karena di-resolve sebelum aksi dimulai.
      Rujukan basi `commands::dev_servers` di dokumen itu juga diperbaiki.

**Tersisa untuk v3.9** (bukan pelanggaran aturan v3.8, tapi akan jadi tool MCP dan belum punya
fungsi aksi. Ini sesuai langkah v3.9 "kalau ada tool yang belum punya fungsi aksi, buat dulu"):
- `set_bundled_php_extension` (`php_ext_toggle::set_enabled`) belum menerima `Ctx`/`Actor` dan
  belum mencatat aktivitas. Dipakai tool `set_php_extension`.
- `install_composer` (`scaffold::install_composer`): install Composer terbaru tanpa kunci install
  dan tanpa aktivitas, dan relink-nya tanpa kunci `php_path`. Jalur yang sama dipanggil dari
  `projects::create`, yang memegang `project:<nama>`, jadi kalau `php_path` diambil di sana,
  aturan 8 dilanggar. Perlu dipisah dulu (pastikan Composer ada sebelum kunci project diambil).

**Selesai bila:** cek otomatis berjalan di CI dan lolos. ✅ Selesai 2026-12-01: cek berjalan di
`cargo test --lib` dan lolos, dan workflow CI sudah ada. Workflow itu baru akan benar-benar jalan
di GitHub setelah di-push. Di lokal, suite-nya juga lolos dengan `REZURE_HOME` kosong (simulasi
runner bersih).

## TahapFND-15 — Dokumentasi

- [x] `docs/architecture.md` (file-nya `docs/v1/architecture.md`): bagian "3. Config & State
      Management" diperbarui, dan "3b. Action Context (`Ctx`)" diganti menjadi **"3b. Commands,
      services and action functions"**. Isinya: diagram pintu masuk → fungsi aksi, 8 aturan target
      beserta apa yang dicek `architecture.rs`, `Ctx` (handle, `for_test`, `db` opsional, seam
      `hosting`/`autostart` dan seam lokal), `Actor` + aliran aktivitas (termasuk "jangan simpan
      password, nilai settings, atau isi file"), `ops_lock` dengan tabel kunci resource (sesuai kode,
      termasuk `config:links`, `install:php-ext-…`, `install:dependencies@…`) dan tabel mode per
      `Actor`, dua pengecualian yang disengaja (`stop_all` saat keluar, sinkron PHP pool/dev
      server), `Progress`, resolver, buffer log, sinkron UI, dan alternatif yang ditolak.
      Sekalian diperbarui: §2 (helper `utils::sync::lock`), §7 (test lewat `Ctx::for_test`,
      `architecture.rs`, snapshot, `npm run test:unit`), §8 (sebelumnya menyebut GitHub Actions
      sudah berjalan, padahal repo belum punya workflow; sekarang ditulis sebagai rencana, dan
      diminta dijalankan lokal), dan daftar prioritas kontributor (§3b).
- [x] `CONTRIBUTING.md`: bagian baru "🧱 Commands and Action Functions" berisi checklist review
      PR, 11 butir: command satu panggilan, tidak ada yang memakai `commands/`, `ctx` + `actor` +
      aktivitas, fungsi baca tanpa efek samping, input di-resolve, resource bersama di bawah kunci,
      kunci diambil sekali dan tidak pernah sambil memegang kunci lain, **aturan 7** (sync →
      async hanya kalau semuanya sudah dikunci), refetch di `useActivity`, test lewat
      `Ctx::for_test`, dan snapshot daftar command. Langkah PR dan bagian Testing ikut menyebut
      `cargo test --lib` dan `npm run test:unit`, dan konvensi Rust menyebut `utils::sync::lock`.
- [x] `CLAUDE.md` (file-nya `claude.md`): tambahan di "Rule of thumb" (fungsi aksi menerima `Ctx`
      dan `Actor`, memvalidasi input sendiri, mengubah resource bersama hanya di bawah `ops_lock`,
      `services/` tidak memanggil `commands/`), plus rujukan ke `architecture.rs`, §3b, dan
      checklist. Link ke `docs/architecture.md`, yang tidak ada, dibetulkan menjadi
      `docs/v1/architecture.md`.

**Belum dibetulkan (di luar cakupan):** `CONTRIBUTING.md` dan `claude.md` masih mengarah ke
`docs/setup-dev.md` dan `docs/roadmap.md`, padahal keduanya ada di `docs/v1/`. `architecture.md` §4
masih menyebut crate `tracing`, padahal yang dipakai crate `log`.

## TahapFND-16 — Regresi dan rilis

- [x] Versi dinaikkan ke **3.8.0** di `package.json`, `package-lock.json` (root dan
      `packages[""]`), `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock` (entri `rezureapp`), dan
      `src-tauri/tauri.conf.json`. Tidak ada `3.7.0` milik Rezure yang tersisa di luar `docs/`.
- [x] `cargo fmt --check`, `cargo clippy --all-targets`: bersih (2026-12-01).
- [x] `cargo test --lib`: 832 lolos, 67 di-ignore (butuh Node, PostgreSQL sungguhan, dan
      sejenisnya, sama seperti sebelumnya).
- [x] `npm run lint` (tidak ada file yang diubah `--fix`), `vue-tsc --build`, `vite build`, dan
      `npm run test:unit` (9 lolos): lolos.
- [x] Cek otomatis TahapFND-14 (`architecture::*`, 11 test): lolos.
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
| TahapFND-02 | Selesai (2026-11-30), cek manual di app belum | `Ctx` dengan `db: Option<DbState>` dan `telemetry::Payload::StackOf` (lihat "Beda dari usulan"). `lifecycle::start` jadi fungsi aksi pertama. `cargo test --lib`: 712 lolos, 66 di-ignore. Clippy bersih |
| TahapFND-03 | Selesai (2026-11-30), cek manual di app belum | `services::activity` (500 entri, `since` + `after(seq)`), `ctx.record_activity` mengirim `activity://new`, dan supervisor mencatat crash, restart, dan give-up. `cargo test --lib`: 721 lolos, 66 di-ignore. Clippy bersih |
| TahapFND-04 | Selesai (2026-11-30), cek manual di app belum | `ops_lock` (try/wait, holder), `lifecycle::{start,stop,restart,force_stop}` dengan actor, supervisor mode try, LocalDB terkunci, baris Services menampilkan pelaku. Race FND-01 hilang di test Node asli. `cargo test --lib`: 738 lolos, 66 di-ignore. Clippy, lint, vue-tsc, dan vite build bersih |
| TahapFND-05 | Selesai (2026-11-30), cek manual di app belum | `Progress` + `CancelToken`. Semua jalur install dan export menerima `&Progress`. Payload progres membawa `operationId`/`actor`. Install bisa dibatalkan di setiap chunk dan setiap entri zip, tanpa sisa file. Export MySQL memakai token. `cargo test --lib`: 747 lolos, 66 di-ignore. Clippy, lint, vue-tsc, dan vite build bersih |
| TahapFND-06 | Selesai (2026-11-30) | `services::resolve` (by_name/version, `Ambiguous`), resolver untuk project, service, profil, koneksi, dan 4 runtime, enum `Runtime`, dan 7 error not-found dengan `available`. Pin PHP/Node per project ditolak kalau project atau versinya tidak ada. `cargo test --lib`: 764 lolos, 66 di-ignore. Clippy dan vue-tsc bersih |
| TahapFND-07 | Selesai (2026-11-30), cek manual di app belum | Lifecycle dengan resolver dan aktivitas. LocalDB recreate/switch (kunci `localdb`), Manage services, start on launch, free port, fix disk, dan buka web UI pindah ke service. Semua command services tipis, tanpa telemetry. `SettingsState::in_memory`/`persist`. `cargo test --lib`: 771 lolos, 66 di-ignore. Clippy bersih |
| TahapFND-08 | Selesai (2026-11-30), cek manual di app belum | `projects::{sync, list, refresh_and_list}` dan semua aksi project pindah ke `services/projects/actions.rs` dengan kunci dan aktivitas. Seam `Hosting` di `Ctx`. `list` murni baca. `agent_docs` memakai `projects::list` + `php_pool::effective_pin`. `hosts::sync` dan dev server start/stop lewat lifecycle. Snapshot `list_projects.json` dan `agents_md.md` tidak berubah. `cargo test --lib`: 776 lolos, 66 di-ignore. Clippy bersih |
| TahapFND-09 | Selesai (2026-11-30), cek manual di app belum | Satu alur `runtime::switch_active` untuk PHP/Node/PostgreSQL/Composer (kunci runtime + `php_path` + service, settings, link PATH, restart), dengan perilaku lama tiap runtime dipertahankan. Seam lokal `RuntimeSystem`. Semua install lewat `installs::run` (kunci `install:<paket>@<versi>` mode try, `Progress`, aktivitas), hapus PHP lewat `installs::remove`. `cargo test --lib`: 786 lolos, 66 di-ignore. Clippy dan vue-tsc bersih |
| TahapFND-10 | Selesai (2026-11-30), cek manual di app belum | `db_profiles::switch` (urutan dan rollback sama persis, kunci `db_profile` + `service:mariadb` + `config:connections`) dengan seam lokal `ProfileSystem`. `add_profile`/`remove_profile`. Aksi koneksi (`test`, `add_connection`, `remove_connection`, `set_connection_password`, `use_connection`, `use_local`) pindah ke service. Tidak ada lagi `commands::` di `services/`. `cargo test --lib`: 791 lolos, 66 di-ignore. Clippy dan vue-tsc bersih |
| TahapFND-11 | Selesai (2026-11-30), cek manual di app belum | Aksi dev server, `settings::update` dengan `protected_from` (MCP tidak bisa mengubah `shareUsageData`) dan seam `ctx.autostart`, `doctor::check_project`, `share`, `support::submit`, role PostgreSQL, dan perintah buka folder/link pindah ke service. Odoo memakai `lifecycle::start_unreported`/`stop_unreported`. Semua command di tabel temuan A tipis (terpanjang 11 baris, mapping form). `cargo test --lib`: 796 lolos, 66 di-ignore. Clippy dan vue-tsc bersih |
| TahapFND-12 | Selesai (2026-11-30), cek manual di app belum | `services::logs` (buffer 1.000 baris per sumber, `seq` global, level dihitung di Rust), `ProcessService` menulis ke buffer sebelum sink, tail dev server diganti `after(id, spawn_seq)`, command `log_backlog`, sumber file `nginx/error.log` dan `sqlserver/error.log`, store `logs` memuat backlog lalu lanjut dari event tanpa dobel. Klasifikasi Rust = JS lama di 38 baris contoh. `cargo test --lib`: 811 lolos, 66 di-ignore. Clippy, fmt, lint, vue-tsc, dan vite build bersih |
| TahapFND-13 | Selesai (2026-12-01), cek manual di app belum | `useActivity` di `App.vue` me-refetch store per domain untuk aktivitas pelaku selain `Ui`, digabung per jendela 300 ms. `service://changed` ikut lewat penjadwal yang sama (masih dibutuhkan untuk teks "oleh supervisor" selama proses berjalan). Test frontend pertama: `npm run test:unit` (`node --test`, tanpa dependensi baru), 9 lolos. Lint, vue-tsc, dan vite build bersih |
| TahapFND-14 | Selesai (2026-12-01) | `architecture.rs`: tiga aturan (tidak ada `commands` di luar `commands/`, tidak ada `lock().unwrap()` di luar test, command tanpa managed state dan telemetry) di `cargo test --lib`, dengan scanner yang dites sendiri. 21 `lock().unwrap()` diganti. `php_path` toggle dan relink setelah install sekarang terkunci. Aksi halaman Databases lewat `Ctx`/`Actor`/aktivitas. Daftar command dibandingkan baseline: 139 → 142, tidak ada yang hilang. Tabel error 3.8.0 di `telemetry-contract.md`. Repo belum punya CI. `cargo test --lib`: 832 lolos, 67 di-ignore. Clippy dan fmt bersih |
| TahapFND-15 | Selesai (2026-12-01) | `docs/v1/architecture.md` §3b ditulis ulang (aturan target, `Ctx`, `Actor`/aktivitas, tabel kunci `ops_lock` dan mode per pelaku, `Progress`, resolver, log, sinkron UI, diagram), §2/§3/§7/§8 diperbarui (§8 tidak lagi mengklaim ada CI). `CONTRIBUTING.md`: checklist review PR 11 butir, termasuk aturan 7. `claude.md`: tambahan Rule of thumb, dan link arsitektur dibetulkan |
| TahapFND-16 | Bagian otomatis selesai (2026-12-01). Tes manual dan rilis belum | Versi 3.8.0 di kelima file. fmt, clippy, `cargo test --lib` (832 lolos, 67 di-ignore), lint, vue-tsc, vite build, dan `npm run test:unit` (9) lolos. Tersisa: tes regresi manual di app (`npm run tauri dev`), lalu `npm run tauri build` dengan kunci signing dan publish, keduanya dikerjakan maintainer |

## Ditunda

- [x] Tombol batal di UI untuk install versi (backend-nya sudah siap di TahapFND-05). Selesai di TahapMCP-06 v3.9.
- [x] Menghapus event `service://changed` setelah v3.9 (selesai di TahapMCP-14 v3.9, diganti `ops://held`). Kiriman dari supervisor sudah tergantikan
      `activity://new`, tapi kiriman dari `lifecycle::with_service` saat kunci diambil perlu
      pengganti dulu (misalnya event `ops://held`), karena itu sinyal "sedang di-… oleh …" selama
      operasinya berjalan (lihat TahapFND-13).
