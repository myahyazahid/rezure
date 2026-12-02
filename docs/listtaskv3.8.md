# Daftar pekerjaan v3.8 yang belum selesai (sementara)

File sementara untuk melacak sisa pekerjaan v3.8. Rencana lengkapnya ada di
`docs/v3/rezure-app-v3.8-phases-tasks.md`. Hapus file ini setelah 3.8.0 dirilis.

Status per 2026-12-01.

---

## A. Wajib sebelum rilis 3.8.0 (dikerjakan maintainer)

- [ ] **1. Tes regresi manual di app** (`npm run tauri dev`)
  - [ ] Services: start, stop, restart, force stop. Klik Start/Stop cepat berulang tidak
        menyalakan dua server. "Start all" saat satu service masih starting.
  - [ ] Supervisor: dengan halaman Services terbuka, matikan `php-cgi` dari Task Manager. Service
        hidup lagi, UI ikut ter-update, dan teks "being restarted by the supervisor" muncul selama
        prosesnya. Service yang di-stop manual tidak dihidupkan lagi.
  - [ ] Profil database: switch sukses; profil yang gagal start harus rollback ke profil lama;
        datadir Laragon.
  - [ ] Ganti versi PHP dengan "Use Rezure's PHP everywhere" aktif: `php -v` di terminal baru ikut
        berubah, dan versinya tetap setelah Rezure dibuka ulang. Ulangi untuk Node dan PostgreSQL.
  - [ ] Projects: folder baru di `www` muncul dan bisa dibuka, link project dari luar, hapus
        project, ganti framework, pin PHP/Node per project.
  - [ ] Dev server: start, stop, stop all, install dependencies (progres tampil).
  - [ ] Install versi PHP/MariaDB dari katalog: progres tampil seperti biasa.
  - [ ] LocalDB: switch rilis, recreate instance.
  - [ ] Export database: progres tampil, dan batal masih berfungsi.
  - [ ] Logs: buka halaman Logs beberapa menit setelah service start. Baris awal tetap tampil
        dengan warna level yang benar.
  - [x] `AGENTS.md` di Rezure home isinya sama seperti sebelum refactor (bandingkan file).
        *(2026-12-01: `C:\rezure\AGENTS.md` yang ditulis v3.7 pada 2026-11-25 dibandingkan
        dengan render kode sekarang dari data mesin yang sama: scan `www` asli dan salinan
        `rezure.db`. Hasilnya identik byte per byte. Lihat catatan 1a di bawah.)*
  - [ ] *(Tambahan dari FND-14)* Toggle "Use Rezure's PHP everywhere" off lalu on: PATH dan
        junction berubah seperti biasa.
  - [ ] *(Tambahan dari FND-14)* Install Node/Composer versi baru saat toggle aktif: link
        `node`/`composer` ikut menunjuk ke versi aktif.
  - [ ] *(Tambahan dari FND-14)* Halaman Databases: create, drop, dan import `.sql` jalan seperti
        biasa.
  - [ ] *(Tambahan dari FND-14)* Update app: service berhenti sebelum installer jalan
        (`stop_services_for_update`).
- [ ] **2. Commit** semua perubahan FND-14 sampai 16 (termasuk file baru
      `src-tauri/src/architecture.rs`) dan perubahan di bagian B.
- [ ] **3. Build dan publish:** `npm run tauri build` dengan kunci signing updater, lalu publish di
      dashboard Releases. Catatan rilis ada di dokumen v3.8, bagian TahapFND-16.

## B. Celah yang tersisa (dikerjakan sebelum rilis)

- [x] **4. CI.** Workflow GitHub Actions yang menjalankan fmt, clippy, `cargo test --lib`
      (termasuk cek arsitektur), lint, vue-tsc, dan `npm run test:unit`. Perbarui §8 di
      `architecture.md` dan catatan FND-14.
- [x] **5. Test otomatis yang belum ada.**
  - [x] Jalur sukses `php_path::set_enabled` (+ `relink_tool`)
  - [x] Jalur sukses aksi database (`create`, `delete`, `export`, `import`)
  - [x] Fungsi aksi koneksi (`add_connection`, `remove_connection`, `set_connection_password`,
        `use_connection`, `use_local`)
  - [x] `ports::free` (port kosong) dan `localdb_health::fix_disk` (pembungkusnya). Port yang
        benar-benar dipegang proses dan perubahan registry yang asli tetap manual.
- [x] **6. Link dokumen.** Nama file yang di-track `contributing.md`/`readme.md` tidak cocok dengan
      link `CONTRIBUTING.md`/`README.md` (404 di GitHub). `docs/setup-dev.md` dan
      `docs/roadmap.md` sebenarnya ada di `docs/v1/`.
- [x] **7. `tracing` vs `log`.** `architecture.md` §4 dan prinsip nomor 6 di `claude.md` menyebut
      `tracing`, padahal kodenya memakai crate `log`.

## C. Dibawa ke v3.9 (sudah tercatat di dokumen v3.8)

Sudah dijadwalkan di `docs/v3/rezure-app-v3.9-phases-tasks.md`: nomor 8, 9, dan 12 di
TahapMCP-02, nomor 10 di TahapMCP-06, dan nomor 11 di TahapMCP-14.

- [x] **8.** (selesai di TahapMCP-02 v3.9) `set_bundled_php_extension` dijadikan fungsi aksi (`Ctx`, `Actor`, resolver,
      aktivitas `Php`, kunci untuk `conf.d`). Dibutuhkan tool MCP `set_php_extension`.
- [x] **9.** (selesai di TahapMCP-02 v3.9) `install_composer` dijadikan aksi (kunci `install:composer@<versi>`, `Progress`,
      aktivitas, relink lewat `php_path::relink_tool`). Pisahkan "pastikan Composer ada" dari
      `projects::create`, supaya tidak mengambil `php_path` sambil memegang `project:<nama>`.
- [x] **10.** (selesai di TahapMCP-06 v3.9) Tombol batal install di UI (backend `CancelToken` sudah siap).
- [x] **11.** (selesai di TahapMCP-14 v3.9) Hapus event `service://changed` setelah ada pengganti untuk sinyal "being … by …"
      (misalnya `ops://held`).
- [x] **12.** (selesai di TahapMCP-02 v3.9) Export PostgreSQL/SQL Server bisa dibatalkan (proses yang bisa dibunuh, bukan satu
      panggilan blocking).

---

## Catatan pengerjaan bagian A

### 1a. Pemeriksaan sebelum tes manual (2026-12-01)
- Suite dijalankan ulang dengan langkah yang sama persis seperti CI: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test --lib` (843 lolos, 67 di-ignore),
  `oxlint`, `eslint` (tanpa `--fix`), `vue-tsc --build`, `vite build`, dan `npm run test:unit`
  (9 lolos). Semuanya lolos.
- `AGENTS.md`: test `#[ignore]` sementara me-render `AGENTS.md` lewat `gather` +
  `render_agents_md` dengan `Nginx` (scan `www` asli) dan **salinan** `C:\rezure\rezure.db`,
  lalu menulis hasilnya ke folder sementara. Hasilnya dibandingkan dengan file v3.7: identik.
  Test dan helper sementaranya sudah dihapus lagi, jadi tidak ada perubahan kode.
- Temuan kecil: doc comment `db::db_path` menyebut `%LOCALAPPDATA%\Rezure\rezure.db`, padahal
  `paths::db_file` = `<Rezure home>\rezure.db` (`C:\rezure\rezure.db`). Belum diubah.

## Catatan pengerjaan bagian B

### 4. CI ✅
- `.github/workflows/ci.yml`, di `windows-latest`, untuk setiap PR dan push ke `main`:
  - **frontend:** `npm ci`, `oxlint`, `eslint` (tanpa `--fix`), `vue-tsc --build`, `vite build`,
    `npm run test:unit` (Node 24);
  - **backend:** `vite build` dulu (`dist/` di-embed `generate_context!`), lalu `cargo fmt --check`,
    `cargo clippy --all-targets -- -D warnings`, `cargo test --lib`.
- Tanpa secrets, tidak membangun installer.
- Semua langkahnya sudah dijalankan di lokal dan lolos. Suite Rust juga dijalankan dengan
  `REZURE_HOME` kosong, untuk simulasi runner bersih: satu-satunya yang gagal adalah test yang
  mengharuskan path berakhiran `rezure\www`, dan itu efek simulasinya sendiri (di runner, home
  tetap `C:\rezure`).
- **Belum pernah jalan di GitHub.** Baru akan jalan setelah di-push. Kalau ada yang gagal di sana,
  kirim log-nya.
- Diperbarui: `docs/v1/architecture.md` §8 dan catatan TahapFND-14 di dokumen v3.8.

### 5. Test ✅ (11 test baru, `cargo test --lib`: 843 lolos, 67 di-ignore)
- **Koneksi:** seam lokal `connections::ConnectionSystem` (implementasi asli `SavedConnections`,
  pola yang sama dengan `db_profiles::ProfileSystem`). Perilakunya tidak berubah. 6 test di
  `connections::tests::actions`:
  - urutan tulis dengan kunci dipegang;
  - password SSH disimpan setelah koneksi dibuat, dan tidak disimpan kalau add gagal;
  - resolve lewat nama tapi dicatat dengan id;
  - tidak ada password di aktivitas;
  - `use_local`;
  - koneksi tidak dikenal ditolak sebelum menulis;
  - MCP ditolak saat store sibuk.
- **`php_path`:** `set_enabled_with` dan `relink_with` (langkah ke mesin dijadikan parameter).
  2 test: toggle jalan di bawah kunci dan tercatat (sukses dan gagal); relink memegang kunci, dan
  menyerah tanpa jalan kalau kunci tetap dipegang.
- **Database:** helper `recorded` dan `export_with`. 1 test: aksi yang sukses tercatat `Done`, dan
  export menerima `Progress` milik pelakunya.
- **`ports::free`:** 1 test port kosong (tercatat, tanpa pemegang). Sekalian, doc comment
  `reclaim` yang nyasar ke atas `free` dipindah ke tempatnya.
- **`localdb_health::fix_disk`:** seam `fix_disk_with`. 1 test: telemetry `error.report` hanya
  untuk `Ui`, aktivitas `LocalDb` selalu, dan fix yang sukses tidak dilaporkan. Doc comment
  `apply_sector_fix` yang nyasar juga dipindah.
- Catatan "Belum dites otomatis" di TahapFND-07 dan TahapFND-10 diperbarui.

### 6. Link dokumen ✅
- Semua link relatif di file `.md` yang di-track dicek case-sensitive terhadap `git ls-files`.
  23 link rusak, dan yang dibetulkan:
  - `CONTRIBUTING.md` → `contributing.md` (di `claude.md`, `readme.md`,
    `docs/v1/architecture.md`, `docs/v1/setup-dev.md`);
  - `docs/{roadmap,setup-dev,architecture,databases,php-versions}.md` → `docs/v1/…`;
  - `docs/v1/setup-dev.md`: `../CONTRIBUTING.md` → `../../contributing.md`, dan
    `../../../discussions` → `../../../../discussions` (file-nya sudah pindah satu folder lebih
    dalam).
- `../../issues`, `../../pulls`, `../../discussions` di `contributing.md` memang link relatif
  GitHub yang jalan, jadi tidak diubah.
- ✅ **`CODE_OF_CONDUCT.md` dan `LICENSE`** (2026-12-01): file-nya ditambahkan, tautannya tidak
  dihapus. `LICENSE` berisi teks MIT, sesuai `license = "MIT"` di `src-tauri/Cargo.toml` dan
  readme. `CODE_OF_CONDUCT.md` memakai Contributor Covenant 2.1, dengan kontak pelaporan lewat
  profil GitHub maintainer (tanpa email). Kalau ingin alamat email khusus, ganti di bagian
  "Enforcement".
- Kalau nanti ingin nama file kembali huruf besar (`CONTRIBUTING.md`, `README.md`), lakukan
  `git mv` lalu kembalikan link-nya.

### 7. `tracing` vs `log` ✅
- Faktanya: kode memakai crate `log` (191 pemanggilan, tidak ada `tracing::`), dengan
  `tauri-plugin-log` sebagai logger, dan **logger itu hanya dipasang di build debug**. Di build
  rilis, baris log tidak ditulis ke mana pun.
- Yang dibetulkan dokumennya, bukan kodenya: `docs/v1/architecture.md` §4 (menjelaskan `log`,
  plugin debug-only, `tracing` tidak pernah dipakai, dan beda dengan log service) dan prinsip
  nomor 6 di `claude.md`.
- **Pertimbangan untuk nanti:** kalau log backend dibutuhkan di build rilis (misalnya untuk
  troubleshooting user atau MCP), perlu logger file di blok `setup()` itu.
