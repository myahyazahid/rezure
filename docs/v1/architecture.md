# Architecture — Rezure

This document describes the technical foundation of Rezure: how core systems are structured and the conventions contributors should follow when extending them.

---

## 1. Process Management

Managing local services (Apache, Nginx, MySQL/MariaDB, PHP-FPM) is the core responsibility of Rezure's backend.

- Every service is implemented behind a shared abstraction (a `Service` trait) exposing `start()`, `stop()`, `status()`, and `restart()`. Adding a new service means implementing this trait — no changes needed elsewhere.
- The PID of every spawned process is tracked. On app exit, all tracked processes are terminated to avoid orphaned ("zombie") processes still consuming system resources.
- Shutdown is graceful by default: processes are given time to exit cleanly before being force-killed.

---

## 1b. Runtime Versions

- PHP versions are **discovered on disk**, not enumerated in a fixed manifest: `binaries::discover` scans Rezure's own download cache and a user-facing drop-in folder, so a version installed from the app and one the user unpacked by hand are equally real and neither needs registering. Deleting a folder is a complete uninstall.
- The installable list comes from php.net's published release index at runtime, which supplies the SHA-256 every download is still verified against — a live catalog is not a reason to verify less than a pinned entry.
- `services::process` resolves the active PHP at spawn time rather than caching a path, so switching versions takes effect on the next start with no extra plumbing.
- Full detail in [`php-versions.md`](php-versions.md).

---

## 1c. Project Stack & Requirements

What a project is built on and needs (frameworks, PHP, Node.js, package manager, database) is
worked out in `services::project_stack` and attached to each project as `ProjectInfo.stack_info`
by `list_projects`, after the version pins are loaded.

- **Files only.** Nothing is executed: `composer.json`/`composer.lock`,
  `vendor/composer/platform_check.php`, `package.json`, `node_modules/<pkg>/package.json` or
  `package-lock.json`, `.nvmrc`/`.node-version`, `.env`, framework config files and Prisma's
  schema. That keeps it cheap enough to run on every listing.
- **Constraints are parsed in Rust** (`services::version_constraint`), in two dialects: Composer's
  for PHP and npm's for Node.js. They differ in what `~` may move and whether a bare partial
  version (`20`) is a range. A constraint that doesn't parse is reported as unreadable, never as
  a mismatch.
- **Compared against what serves the project**: its pin while that version is installed, the
  global active version otherwise (the same fallback `php_pool` uses). Rust also picks the
  suggestion: the newest installed version that fits, or the oldest release line to install.
  The frontend only phrases it (`composables/projectStack.ts`).
- **Extending it:** framework and tool packages are listed in `COMPOSER_FRAMEWORKS`,
  `NODE_FRAMEWORKS` and `NODE_TOOLS` at the top of `project_stack.rs`. Only those packages'
  `engines.node` counts toward a project's Node.js requirement.
- Full detail in [`projects.md`](projects.md#stack--requirements).

---

## 2. Error Handling

Because Rezure interacts heavily with the OS (files, ports, processes), failure points are numerous — error handling is treated as a first-class concern, not an afterthought.

- A centralized custom error type (via `thiserror`) is used instead of scattering `unwrap()` calls throughout the codebase.
- Every Tauri command (`#[tauri::command]`) exposed to the frontend returns a `Result<T, E>` that serializes cleanly to JSON, so the Vue frontend can surface meaningful error messages to the user rather than a generic failure.
- A mutex is locked with `utils::sync::lock`, never `lock().unwrap()`: a thread that panics while holding a lock poisons it, and every later `unwrap()` would panic too. The helper recovers the lock and logs where, once. Outside tests this is enforced by `architecture.rs` (§3b).

---

## 3. Config & State Management

- App configuration has a single source of truth: one Rust struct, serialized to TOML/JSON, loaded once at startup.
- It lives in Tauri's managed state (`SettingsState`, next to `ServiceManager`, `DbState` and the rest), so no action re-reads it from disk. Commands don't take that state through `tauri::State`: they build a `Ctx` (§3b), which holds clones of the same handles.
- An action that changes settings saves through `ctx.settings.persist`, which writes `settings.json` in the app and nothing in a test's in-memory `SettingsState`.

---

## 3b. Commands, services and action functions

Rezure has more than one way in. The Vue UI calls Tauri commands; startup and the crash supervisor act on their own; and from v3.9 an MCP server lets AI tools act too. Every one of them must do the *same* thing for the same action, so each action lives in exactly one place, an **action function** in `services/`, and every way in calls it:

```
Vue ──invoke──▶ command (thin) ───┐
(v3.9) MCP ───▶ tool (thin) ──────┼──▶ services::<action>(ctx, …, actor)
supervisor / startup ─────────────┘     ├─ resolver (input validation)
                                        ├─ ops_lock (resource keys)
                                        ├─ the steps, and their rollback
                                        └─ activity + telemetry + progress
```

v3.8 (`docs/v3/rezure-app-v3.8-phases-tasks.md`) moved every action there. Before it, part of the logic lived in commands, so only the UI could run it correctly.

### The rules

1. **A command is a door, not a brain.** It takes the frontend's arguments, calls **one** action function and returns its result. It doesn't save settings, order starts and stops, merge SQLite data or record telemetry. A command whose body is already one call to a read function (`open_project_folder`, `list_php_catalog`) stays as it is.
2. **`services/` never depends on `commands/`.** Neither does anything else: `lib.rs` names commands only to register them.
3. **An action function takes a `Ctx` and an `Actor`** (who asked) and records what it did itself.
4. **A read function has no side effects.** When a UI flow needs a sync first, the combined function says so in its name: `projects::refresh_and_list`, `dev_servers::refresh_and_list`.
5. **What the user sees doesn't depend** on where an action was started from.
6. **An action function validates all its input.** It never relies on a dropdown: every project id, version, profile and name is matched against what exists, and a miss lists the valid choices.
7. **Shared resources change only under `ops_lock`.** Don't rely on the main thread as a queue: a command may go from sync to `async` only once everything it touches is behind a key.
8. **Keys are taken once, at the action function's edge, for everything it needs.** Helpers inside assume they're held and never take them again: the lock isn't reentrant.

`src-tauri/src/architecture.rs` checks what a test can on every `cargo test --lib`. It reads the crate's shipping source and fails with each offending `file:line` if anything outside `commands/` names `commands` (rule 2), if a command names `ServiceManager`/`SettingsState`/`DbState` or records telemetry (rule 1), if an MCP tool takes a lock, records activity or touches files or processes itself (§3c), or if a lock is unwrapped outside tests (§2). It also checks the MCP tool and prompt registries themselves (§3c). The rest is the PR checklist in [`CONTRIBUTING.md`](../../contributing.md#-commands-and-action-functions).

### The action context (`Ctx`)

An action function takes a `services::ctx::Ctx` instead of Tauri's `State`/`AppHandle`. A command gets one from `Ctx::from_app(&app)?`, a test from `Ctx::for_test(services)`.

- **Handles, not references.** `ServiceManager`, `SettingsState` and `DbState` each wrap an `Arc`, so a clone shares the state Tauri manages. That makes `Ctx` cheap to clone and `Send + 'static`: it moves into `spawn_blocking` or a long-lived task, which a `Ctx` of references can't. Beside them it holds the activity stream, the resource locks, the log buffers and the seams below.
- **No Tauri runtime in tests.** Events for the frontend and telemetry go through an `EventSink` trait object. In the app it's the `AppHandle`; `Ctx::for_test` installs a recording sink, default settings in memory and an in-memory migrated SQLite, so an action runs in a plain `#[test]` and the test inspects what it sent.
- **The database may be missing.** Rezure keeps running when `db::init` fails at startup, so `Ctx` holds `Option<DbState>` and `ctx.db()` returns an error saying so. Only what needs the database fails. `Ctx::from_app` itself only fails (`AppError::NotReady`) while `setup()` is still registering state.
- **The outside world behind a seam where tests need it.** Project actions scan folders, write nginx vhosts, reload nginx and send folders to the Recycle Bin through `ctx.hosting` (`projects::Hosting`: `Nginx` in the app, `FakeHosting` in tests); Start with Windows goes through `ctx.autostart`. A seam only one flow needs stays local to it instead of joining `Ctx`: `runtime::RuntimeSystem` for version switches, `db_profiles::ProfileSystem` for profile switches.
- **Machine-dependent telemetry stays in the app.** `telemetry::Payload::StackOf` leaves building the stack payload to the sink, because building it reads installed runtimes and can write the database-profiles file. A test sink keeps the request as it is.

### Who asked: `Actor` and the activity stream

- `services::activity::Actor` is `Ui`, `Supervisor`, `Startup` or `Mcp { client }`. It decides how a busy resource is waited for (below), whether telemetry is recorded (`Ctx::record_telemetry`: `Ui` as is, `Mcp` marked `"source": "mcp"`, `Supervisor` and `Startup` not at all, as `docs/telemetry-contract.md` promises), and which fields a settings patch may touch (`settings::protected_from`).
- `ctx.record_activity(Change::new(actor, domain, action, target))` adds an entry to `ctx.activity`, an in-memory stream of the last 500 changes, and emits it to the frontend as `activity://new`. `lifecycle::record(ctx, actor, domain, action, target, &result)` does the same from a `Result`, as `Done` or `Failed { message }`. A refusal with `ServiceBusy` isn't recorded, because nothing changed.
- The `Domain` (`Services`, `Php`, `Projects`, `Databases`, …) says which part of the UI shows the change. Read the stream back with `after(seq)` (an exact cursor, what v3.9's MCP `changes` uses) or `since(ms)`.
- Don't put secrets or file contents in an entry: a password change is recorded without the password, a settings change with field names but not values, and an import without its file.

### Resource locks (`ops_lock`)

Sync Tauri commands run on the main thread, one at a time, and until v3.8 that accident was all that kept two changes to the vhost files, the PATH junctions or a service's lifecycle apart. An action now takes the keys it needs from `ctx.ops` (`services::ops_lock`) **all together**, in one `acquire`, and holds them until it returns. Taking all or nothing under one mutex is what rules out deadlock: no action ever holds one key while waiting for another.

| Key | Guards |
|---|---|
| `service:<id>` | One service's lifecycle: start, stop, restart, force stop, and LocalDB's recreate/switch |
| `vhosts` | The vhost files, reconciling the PHP pool and dev servers, nginx's reload (`projects::sync`) |
| `hosts` | The `hosts` file |
| `php_path` | The `current\php`, `current\node` and `current\composer` junctions, and the user PATH |
| `runtime:<php\|node\|postgres\|composer>` | Switching the active version |
| `install:<package>@<version>` | Installing or removing one version (also `install:composer@<version>`, `install:php-ext-<id>@<php>` and `install:dependencies@<project>`) |
| `project:<id>` | One project: create, link, delete, pins, framework, dev server settings |
| `db_profile` | The database profiles, and which one is active |
| `config:<name>` | A config file: `config:connections`, `config:links`, `config:dev_servers`, and `config:php-ext@<version>` for one PHP version's bundled-extension overrides (v3.9) |
| `localdb` | The LocalDB instance |

What happens when a key is busy depends on who asks:

| Actor | Lifecycle, switches, profiles, connections, the PATH toggle (`lifecycle::mode_for`) | Projects, `vhosts`, `hosts`, re-pointing a link after an install | Installs |
|---|---|---|---|
| `Ui`, `Startup` | wait, up to 16 minutes (longer than a database's 15-minute ready check) | wait, 60 s | fail at once |
| `Supervisor`, `Mcp` | fail at once | wait, 60 s | fail at once |

Failing means `AppError::ServiceBusy { resource, operation, by, since }`, which names the holder ("being restarted by the supervisor"). `ops.holder(key)` says the same to anyone who asks: the Services page shows it on a row while someone other than the user holds it. Two exceptions are deliberate: quitting (`ServiceManager::stop_all`) takes no keys, so a hung start can't hold up exit, and the PHP pool and dev server reconcile inside `projects::sync` stops services it has already removed from the registry.

### Long operations: `Progress` and cancelling

`ctx.progress(actor)` (`services::progress`) gives an install or export an `operationId`, its actor and a `CancelToken`. `progress.emit(event, payload)` sends the frontend's existing progress events with those two fields added, and `progress.step(…)` keeps the latest step for a caller that asks rather than listens (v3.9's MCP jobs). The operation checks its token between steps (download chunks, zip entries) and stops with `AppError::Cancelled`, leaving no half-done files. Wrap an install in `installs::run`, which takes its key, makes its `Progress` and records it.

### Input: resolved, not trusted

An action resolves every id, name and version through the resolver next to it (`projects::resolve`, `ServiceManager::resolve`, `php::resolve_installed`, `db_profiles::resolve`, `connections::resolve`, `logs::resolve_source`, …) before it writes anything. They share the rules in `services::resolve`: exact id first, then id or name ignoring case; for a version, an exact version, then the one installed version a shorter one names (`8.3` → 8.3.20, never 8.30.1). Two matches are `AppError::Ambiguous`, never a guess. No match is the thing's own "not found" error, whose `available` field lists the valid choices in the message. Fixed sets of choices are enums (`services::runtime::Runtime`), not strings. Free-form names that become identifiers are checked against an allowlist (`scaffold::validate_name`, `database::validate_identifier`).

### Service output is kept in Rust

Every line a service writes lands in `ctx.logs` (`services::logs`: one buffer of the last 1,000 lines per source, each line with a global `seq`, its time, stream and level) before it's emitted as `service://log`. The level is worked out there (`logs::classify`), not in the frontend. The Logs page listens first, then loads the backlog (`log_backlog`) and drops lines whose `seq` it already has, so nothing written before the page (or the window) opened is lost. Log files a service writes instead of its output (nginx's and SQL Server LocalDB's `error.log`) are sources too, read from disk on demand: `logs::sources` is the one list of logs there is to read.

### Keeping the UI in step

A store refetches after its own calls, but a change from someone else (the supervisor, startup, MCP) used to show only after the page was reopened. `src/composables/useActivity.ts`, set up once in `App.vue` before the first fetch, listens to `activity://new` and refetches the stores for each entry's domain, for entries whose actor isn't `ui`. Entries are batched: the first opens a 300 ms window, and each refetch runs once per window however many domains asked for it. The batching lives in `activitySync.ts`, free of Vue, Pinia and Tauri, and is tested with `npm run test:unit`. The activity entry only arrives once an action is done, so while someone else holds a service's key the Services page learns it from `ops://held` instead: `lifecycle::with_keys` sends it for each key when it's taken (with the holder, as `ops_lock::Holder`) and again when it's released (`holder: null`), for every actor but `ui`. `useActivity` passes it to the services store, which sets the row's `busy` in place, without a refetch (`opsHeld.ts`). It replaced v3.8's `service://changed` in v3.9.

So an action that changes something a page shows must record an activity entry in the right domain, and a new domain needs its stores added to `useActivity`.

### Rejected alternatives

- **`&AppHandle` everywhere:** tests would need `tauri::test`'s mock runtime, and every function would be generic over `Runtime`.
- **One parameter per piece of state:** long argument lists that change with every new need.
- **A `Ctx` of references:** it can't cross threads.
- **Ordering keys to avoid deadlock:** taking them all at once is simpler, and makes the order irrelevant.

---

## 3c. MCP server

From v3.9 an AI app (Claude Desktop, Claude Code, Cursor, VS Code) can use Rezure over the Model Context Protocol: read its state, troubleshoot, and act within the access level the user picked. The user-facing side is [`docs/v1/mcp.md`](mcp.md); the plan and every decision with its reasons are in `docs/v3/rezure-app-v3.9-phases-tasks.md`.

```
Claude Desktop / Claude Code / Cursor / VS Code
        │ stdio (JSON-RPC MCP)
        ▼
rezure-mcp.exe          ← the bridge (src-tauri/mcp-bridge): passes bytes, speaks no MCP
        │ named pipe \\.\pipe\rezure-mcp-<user>  (DACL: this user only)
        ▼
Rezure (the running app)
  ├─ services/<action>(ctx, …, Actor::Mcp { client })   ← the same action functions as the UI
  └─ services/mcp/
       ├─ pipe.rs       the listener, one MCP session per connection, PipeHealth for Settings
       ├─ server.rs     the protocol (rmcp): tools, resources, prompts, completion, instructions
       ├─ access.rs     Off / Read-only / Auto (safe) / Full: listing and checking, one table
       ├─ approval.rs   the user's approval for destructive calls at Auto (safe)
       ├─ jobs.rs       long tools as jobs, on top of Progress and CancelToken
       ├─ changes.rs    what others changed since the session's last call
       ├─ roots.rs      the AI app's workspace folder → a Rezure project
       ├─ redact.rs     secrets out of everything that leaves
       ├─ audit.rs      the call history in SQLite (db::mcp_calls)
       ├─ tools/        read.rs, manage.rs, destructive.rs, data_out.rs
       └─ prompts/      the slash-command workflows (Markdown in agent-docs/prompts/)
```

**Why stdio and a named pipe, not HTTP on localhost.** Every AI app supports stdio, Claude Desktop included, and Claude Desktop's "remote" connectors are reached from Anthropic's servers, so they can't get to `127.0.0.1` at all. A TCP port on localhost is open to every process and, through DNS rebinding, to web pages in the browser, which would need a token and `Origin` checks. A named pipe carries Windows' own permissions: its DACL lets only the current user's SID open it, remote clients are refused, and the first instance is created with `FILE_FLAG_FIRST_PIPE_INSTANCE`, so Rezure refuses to serve under a name another process took first. An HTTP entry point could be added later as a second door to the same server.

**Library: `rmcp` 3.12** (the official Rust SDK, Apache-2.0), with `default-features = false, features = ["server", "elicitation"]` and no `macros`: tools come from Rezure's own registry, not `#[tool]` attributes. MCP's 2026-07-28 revision dropped the `initialize` handshake (capabilities travel in each request's `_meta`), forbade server-to-client requests (approval goes through a multi-round-trip `InputRequiredResult` instead), and moved notifications to `subscriptions/listen`. Clients from 2024-11-05 to 2025-11-25 still use the old way, so the server serves **both**. Writing that by hand would have been 2,000+ lines and a test matrix per protocol version. `rmcp` logs through `tracing`, forwarded to `log` (`tracing`'s `log` feature) rather than installing a `tracing` subscriber. The version is pinned on purpose, and `rust-version` is 1.88 for it.

**One call, step by step** (`server::call_tool`):

1. **Level.** `access::check(&tool.meta, level)` says `Allow`, `NeedsApproval` or `Deny { needs }`, with the level read from `ctx.mcp` on every request (the user can change it mid-session; sessions get `tools/list_changed`, and close at Off). `tools/list` filters with the same function, so a tool can't be listed at one level and callable at another.
2. **Approval**, for a destructive tool at Auto (safe) (`McpAccess::Manage`). The tool's `summary` reads what's at stake ("124 MB in 38 tables"), then the user is asked: a 2026-07-28 client through `InputRequiredResult`, an older one with elicitation through `elicitation/create`, anything else through Rezure's own dialog (`McpApprovalDialog.vue`, the window brought forward). Only a ticked **Allow** counts. Two minutes without an answer is Deny. Approval never comes from the AI app: no tool takes an argument that could grant it.
3. **The tool**, off the async runtime (actions block), as `Actor::Mcp { client }`. A tool marked `JobKind::Long`/`Cancellable` runs as a job (`jobs`) whose id is the operation's `operationId`. The call waits up to 5 s (25 s with a `progressToken`, sending `notifications/progress`), then answers with a `jobId` the app polls with `get_job`.
4. **`changes`**: the activity entries by anyone else since this session's last call (`activity.after(seq)`), so the AI doesn't act on stale state or undo the user. `ServiceBusy` is reworded for the AI ("MySQL is being stopped by the user, in Rezure (for 3s)…").
5. **`redact`** on the result, errors, resources and prompts: secret-named keys, `.env` lines, connection-string passwords, DSN passwords.
6. **History**: one row in `mcp_calls` (client, tool, redacted arguments, approval, outcome, duration), kept to the last 1,000. A release build has no logger (§4), so this is the record of what an AI app did. Pipe failures go to `PipeHealth`, which Settings → MCP shows.

**The bridge** (`src-tauri/mcp-bridge`, crate `rezure-mcp`, about 400 KB) depends on neither Tauri nor the app crate. It checks that the pipe's server process (`GetNamedPipeServerProcessId`) is the `rezureapp.exe` installed beside it, then passes bytes, so it never needs an update when tools change. Without a pipe it serves a tiny fallback: Rezure isn't running (the tool `open_rezure`), or its MCP is off. On the first request that needs Rezure it opens Rezure (never at the bridge's own start, which AI apps do the moment they open), replays the client's `initialize` to the real server and hands the session over without the app reconnecting. It's a Tauri sidecar declared only in `tauri.bundle.conf.json`, so a plain `cargo build`/`cargo test` doesn't need it built: `npm run tauri:release` builds the bridge first.

### The rules for MCP tools

The rules in §3b hold, plus:

1. **A tool is a door, not a brain.** It takes the arguments, resolves them, calls **one** action or read function and shapes the result. No `ops_lock`, no activity, no files or processes of its own. *(`architecture.rs`: `mcp_tools_are_doors`.)*
2. **A read tool calls only read functions.** `list_projects` calls `projects::list`, not `refresh_and_list`, so Read-only never reloads nginx. A read tool may combine several read functions, each part that fails becoming `{ error }`.
3. **One table says where a tool sits.** Every tool has a `ToolMeta { min_level, needs_approval_below, annotations }`, every prompt a `PromptMeta`; listing and checking read the same one. Read-only tools are exactly the `readOnlyHint` ones; a tool that asks for approval is `destructiveHint` and has a `summary`. *(`architecture.rs`: `mcp_registry`.)*
4. **Approval never comes from the AI app.** No argument named or meaning `confirm`, `force`, `approve`, `skip`… *(`architecture.rs`: `mcp_registry`.)*
5. **Everything that leaves goes through `redact`**, done once in `server`.
6. **No input from the AI becomes a path, a command line or config text** without being matched against something Rezure knows. The deliberate exceptions take a path and check it in their action function: `import_sql` (an existing `.sql`/`.bak`), `inspect_db_dir` (reads only `my.ini`/`my.cnf`), `link_project`, and `add_db_profile` (a datadir; the server binary only ever comes from a folder Rezure detected itself).

The AI can't change the access level or usage sharing (`settings::protected_from`, and `mcp::set_access` takes `Actor::Ui` only), and can't clear the call history.

---

## 4. Logging

- Backend code logs through the `log` crate's macros (`log::info!`, `log::warn!`, `log::error!`), never `println!`, so every line has a level and a target and the output can be filtered or redirected without touching the call sites.
- The logger behind it is `tauri-plugin-log`, set up in `lib.rs`'s `setup()` at `Info` level, and **only in debug builds** (`npm run tauri dev`). A release build installs no logger, so these lines go nowhere there. Writing them to a file in release would be a change to that `setup()` block, not to the call sites.
- Earlier versions of this document named the `tracing` crate, but it was never adopted: the code has used `log` throughout. Moving to `tracing` would mean swapping the macros and the logger, nothing else.
- What a *service* writes (nginx, PHP, MariaDB output) is a different thing: it's kept in `services::logs` and shown on the Logs page (§3b).
- `rmcp` (§3c) logs through `tracing`; its events reach `log` through `tracing`'s `log` feature. What an AI app did is recorded in the MCP call history (SQLite), and a pipe that can't open shows in Settings → MCP, so neither depends on a release logger.
- This foundation also supports future error-reporting features (e.g. sending crash/error data to a remote dashboard).

---

## 5. IPC Contract (Frontend ↔ Backend)

- Data types are kept consistent between Rust structs and TypeScript interfaces — ideally auto-generated (e.g. via `tauri-specta`) to prevent the API contract from drifting out of sync.
- Business logic stays in Rust. The Vue frontend only invokes commands and renders results — it does not duplicate logic like service management or file editing.

---

## 5b. Modals

- A modal never closes on a click outside it: a stray click shouldn't throw away what was typed or
  interrupt an action. The way out is the **X** in the top-right corner, a Cancel/Close button,
  or Escape.
- The X is `components/common/ModalCloseButton.vue`. It's absolutely positioned, so the panel
  needs `relative` and its header needs room on the right (`pr-8`). Wire `@click` to the modal's
  own close function, and pass `:disabled` while closing would abandon a running action (the
  same condition the modal's Cancel button uses).
- Dropdown menus are different: they still close on an outside click.

---

## 6. Databases

Two different things are called "database" in this codebase, and they are unrelated:

**Rezure's own storage (SQLite)** — the app's internal state.

- Schema changes are handled through a migration system (`sqlx migrate` or `refinery`) rather than manual schema edits, so contributors can apply schema updates without resetting their local database.
- Initial schema scope: `projects`, `services_config`, `settings`.

**The managed MariaDB** — the server Rezure starts *for the user's projects*, with its own data directory under `C:\rezure\data\mariadb`.

- Managed through the client binaries that ship in the same archive as the server (`mariadb.exe`, `mariadb-dump.exe`), not through a MySQL driver crate — the archive is already downloaded, so a second way to speak the protocol would be redundant weight.
- Identifiers (schema and collation names) can't be bound as query parameters, so they are validated against a strict allowlist before any statement is built. See `services::database::validate_identifier`.
- Rezure ships no database GUI of its own: `services::db_clients` detects the SQL clients already installed and hands one a ready-made connection.
- Full detail in [`databases.md`](databases.md).

---

## 7. Testing Strategy

- Logic that doesn't depend on OS interaction (e.g. config parsing, port conflict detection) is kept separate from logic that does (e.g. actually spawning a process), so the former can be easily unit tested.
- OS-dependent logic is covered by integration tests or documented manual test steps where automated testing isn't practical.
- `cargo test` is set up from the start, even with minimal coverage, to establish the habit for future contributors.
- An action function is tested through `Ctx::for_test` (§3b): no Tauri runtime, and the test reads back the events, activity entries and telemetry it recorded. Where an action would touch the machine (PATH, vhost files, real datadirs), it goes through a seam a test replaces.
- `cargo test --lib` also runs `src-tauri/src/architecture.rs`, which checks the layering rules against the source itself, and the snapshots in `src-tauri/snapshots/` (the command list, `list_projects`, `AGENTS.md`). Regenerate a snapshot after an intended change with `REZURE_UPDATE_SNAPSHOTS=1 cargo test --lib` and review the diff.
- Frontend logic free of Vue, Pinia and Tauri (`src/composables/activitySync.ts`) is tested with `npm run test:unit` (`node --test`, no extra dependencies).

---

## 8. Continuous Integration

- GitHub Actions (`.github/workflows/ci.yml`) runs on every pull request and every push to `main`, on `windows-latest`, in two jobs:
  - **Frontend:** `oxlint`, `eslint` (report only, no `--fix`), `vue-tsc --build`, `vite build` and `npm run test:unit`.
  - **Backend:** `vite build` first (`tauri::generate_context!` embeds `dist/`), then `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test --lib`, which includes the architecture rules (§3b) and the snapshots.
- It builds no installer and uses no secrets. Releases are still built and signed by hand (`npm run tauri build`).
- Run the same checks locally before opening a PR. The suite doesn't depend on what's already in the Rezure home (checked with `REZURE_HOME` pointed at an empty folder), but tests do write under it (`C:\rezure` unless `REZURE_HOME` says otherwise).

---

## Priority for New Contributors

If you're picking up early-stage work, the foundation that matters most — and that everything else builds on — is:

1. Process management (§1)
2. Error handling (§2)
3. Config & state management (§3)
4. Commands, services and action functions (§3b): read it before adding or moving an action

Getting these right early is what keeps the codebase maintainable as more services and features are added.
