# Contributing to Rezure

Thanks for your interest in contributing to Rezure! This document explains how to set up your environment, the coding conventions we follow, and the process for submitting changes.

---

## 📋 Before You Start

- Check existing [Issues](../../issues) and [Pull Requests](../../pulls) to avoid duplicate work.
- For a new feature or significant change, open an issue first to discuss the approach before writing code.
- For small fixes (typos, minor bugs), feel free to open a PR directly.

---

## 🛠️ Development Setup

### Prerequisites

- [Rust](https://www.rust-lang.org/tools/install) (stable toolchain)
- [Node.js](https://nodejs.org/) (LTS) + npm/pnpm
- [Tauri prerequisites for Windows](https://tauri.app/start/prerequisites/)

### Steps

```bash
# Fork the repo, then clone your fork
git clone https://github.com/<your-username>/rezure.git
cd rezure

# Install dependencies
npm install

# Run in development mode
npm run tauri dev
```

See [`docs/setup-dev.md`](docs/v1/setup-dev.md) for a more detailed walkthrough, including troubleshooting common setup issues.

---

## 🌿 Branching Strategy

- `main` — always stable, reflects the latest release
- `develop` — active development branch, PRs target this branch
- Feature branches: `feature/<short-description>` (e.g. `feature/php-version-switcher`)
- Bug fix branches: `fix/<short-description>` (e.g. `fix/port-conflict-detection`)

---

## 💻 Coding Conventions

### Rust (`src-tauri/`)

- Format with `cargo fmt` before committing
- Lint with `cargo clippy` and resolve warnings
- Organize new logic by responsibility: logic goes in `services/` as action functions, and `commands/` only exposes them to the frontend. See [Commands and action functions](#-commands-and-action-functions) below
- Public functions and modules should have doc comments (`///`)
- Avoid `unwrap()` in code paths that can fail from user input or system state — handle errors explicitly (`Result`, `?`)
- Lock a mutex with `utils::sync::lock`, never `lock().unwrap()` (a test fails if you do, outside tests)

### Frontend (`src/`)

- Format with Prettier, lint with ESLint (`npm run lint`)
- Use the Composition API (`<script setup>`) for all new Vue components
- Shared logic goes in `composables/`, not duplicated across components
- Type everything — avoid `any` in TypeScript unless justified with a comment
- Keep components focused; if a component exceeds ~200 lines, consider splitting it
- Surfaces use the glass role classes from `src/assets/main.css` (`glass`, `glass-inset`, `glass-strong`, `glass-btn`, `glass-accent`, …) instead of hand-picked `bg-*`/`border-*`/`dark:` pairs — the header comment there lists each role and when a surface may blur what is behind it
- Modals don't close on a click outside them. Give every new modal the shared X (`components/common/ModalCloseButton.vue`) and no `@click.self` on its backdrop — see [Modals](docs/v1/architecture.md#5b-modals)

### General

- Keep functions small and single-purpose
- Prefer clear naming over comments explaining unclear naming
- No commented-out dead code in committed changes

---

## 🧱 Commands and Action Functions

Rezure has more than one way in: the UI, startup, the crash supervisor and, from v3.9, an MCP
server for AI tools. They all run the same **action function** in `services/`, so an action behaves
the same whoever starts it. The why and the how (`Ctx`, `Actor`, the activity stream, `ops_lock`
and its keys, `Progress`, resolvers) are in
[Architecture §3b](docs/v1/architecture.md#3b-commands-services-and-action-functions).

`cargo test --lib` checks the parts a test can (`src-tauri/src/architecture.rs`). Reviewers check
the rest. For a PR that adds or changes a command or an action:

- [ ] **The command is one call.** It takes the frontend's arguments, builds a `Ctx`
      (`Ctx::from_app(&app)?`), calls one function in `services/` with `Actor::Ui`, and returns
      the result. It doesn't save settings, order steps, merge data or record telemetry, and it
      never takes `State<ServiceManager>`, `State<SettingsState>` or `State<DbState>`.
- [ ] **Nothing outside `commands/` uses `commands/`.** If a service needs something a command
      has, that thing belongs in `services/`.
- [ ] **The action takes `ctx` and `actor`** and records what it changed:
      `ctx.record_activity(…)` or `lifecycle::record(…)`, in the `Domain` of the page that shows it.
      No passwords, setting values or file contents in an entry. Telemetry, if any, through
      `ctx.record_telemetry(&actor, …)` (it decides who counts: the user, and an AI app marked
      as such), and only as `docs/telemetry-contract.md` lists it. A new event or error kind
      means updating that document in the same PR.
- [ ] **Reads don't write.** A function that lists or reports changes nothing. A UI flow that
      needs a sync first calls a function named for it (`refresh_and_list`).
- [ ] **Every input is resolved.** Ids, names and versions go through the resolver next to them
      (`projects::resolve`, `ServiceManager::resolve`, `php::resolve_installed`, …) before anything
      is written. Don't trust that the UI only offers valid choices: other callers send free
      text.
- [ ] **Shared resources are changed under their `ops_lock` key** (the table in Architecture
      §3b): vhost files, the `hosts` file, the PATH junctions, a service's lifecycle, a version
      switch or install, a project, a JSON config file. A new kind of shared resource gets a new
      key in that table.
- [ ] **Keys are taken once, all together, at the action's edge.** No helper inside takes a key
      again (the lock isn't reentrant), and the action never takes a second key while holding a
      first: release it before a follow-up step that takes its own (`refresh_and_list`,
      `projects::sync`), or use the `*_locked` variant.
- [ ] **No sync command became `async`** unless everything it touches is behind a key. A sync
      command runs on Tauri's main thread, one at a time. That ordering disappears once it's
      `async`.
- [ ] **A page that shows what changed refreshes on its own.** Its store is refetched for the
      action's `Domain` in `src/composables/useActivity.ts`.
- [ ] **The action has a test** through `Ctx::for_test`, with a seam for anything that would
      touch the machine (PATH, vhost files, real datadirs).
- [ ] **The command list snapshot** (`src-tauri/snapshots/commands.txt`) changed only where the
      frontend changed with it: regenerate with `REZURE_UPDATE_SNAPSHOTS=1 cargo test --lib`
      and review the diff.

### MCP tools and prompts

AI apps reach the same action functions through MCP tools (`src-tauri/src/services/mcp/tools/`,
[Architecture §3c](docs/v1/architecture.md#3c-mcp-server)). `cargo test --lib` checks rules 1, 3
and 4 below. For a PR that adds or changes a tool or prompt:

- [ ] **The tool is one call.** It reads its arguments, resolves them, calls one action or read
      function in `services/` with `call.actor`, and shapes the result. No `ops_lock`, no
      `record_activity`, no files or processes of its own. Missing logic goes into `services/`
      first, under the rules above.
- [ ] **A read tool calls only read functions** (`projects::list`, not `refresh_and_list`), so
      Read-only changes nothing at all.
- [ ] **Its `ToolMeta` is right**: `ToolMeta::read()` (Read-only), `manage()` (Auto (safe)),
      `destructive()` (Auto (safe) with the user's approval, with a `summary` that reads what's at
      stake from the machine), or `data_out()` (Full access only). Annotations agree:
      `idempotent()`, `open_world()` (downloads, public URLs, tickets), `marked_destructive()`.
- [ ] **No argument grants approval**: nothing named or meaning `confirm`, `force`, `approve`,
      `skip`… Approval only ever comes from the user.
- [ ] **No argument becomes a path, a command line or config text** without being matched
      against something Rezure knows. A tool that must take a path validates it in its action
      function, and the reason is written down.
- [ ] **No secret comes back.** Results pass through `redact`, but don't rely on it: a read tool
      never returns a password, and a tool that sets one never echoes it.
- [ ] **A long tool has a `JobKind`** (`Long`, or `Cancellable` when its action checks a
      `CancelToken`).
- [ ] **The description says what it returns and when it helps**: it's what the AI reads to
      decide. A prompt names only tools at or below its level (the prompt tests read the
      Markdown), and ends with a `## Report` section.
- [ ] **`docs/v1/mcp.md`** lists the new tool or prompt.

---

## 🧩 Adding a Framework

Rezure recognises frameworks (and so which folder nginx serves) from definitions in
[`src-tauri/resources/frameworks.json`](src-tauri/resources/frameworks.json), not from code. Teaching
it a new one is a small, self-contained PR: one entry in that file plus one fixture folder under
`src-tauri/tests/fixtures/frameworks/` — the tests pick both up on their own. The format, the
priority bands and the fixture rules are in [`docs/v1/frameworks.md`](docs/v1/frameworks.md).

---

## 📝 Commit Messages

We follow [Conventional Commits](https://www.conventionalcommits.org/):

```
feat: add PHP version switcher UI
fix: resolve port conflict false positive on Nginx
docs: update setup guide for Windows 11
refactor: extract service start logic into separate module
```

Common types: `feat`, `fix`, `docs`, `refactor`, `test`, `chore`.

---

## ✅ Pull Request Process

1. Fork the repo and create your branch from `develop`
2. Make your changes, following the coding conventions above
3. Ensure the app builds and runs locally (`npm run tauri dev`)
4. Run formatters, linters and tests (`cargo fmt`, `cargo clippy --all-targets`, `cargo test --lib`, `npm run lint`, `npm run test:unit`)
5. Write a clear PR description: what changed, why, and how to test it
6. Link the related issue (if any) using `Closes #<issue-number>`
7. A maintainer will review your PR — please respond to review comments promptly
8. Once approved, your PR will be merged into `develop`

---

## 🧪 Testing

- New logic in `src-tauri/src/services/` should include unit tests where feasible (`cargo test --lib`). Test an action function through `Ctx::for_test`, which needs no Tauri runtime
- For frontend logic in `composables/` or `stores/`, add tests if the logic is non-trivial
- Manual testing steps should be described in your PR if automated tests aren't practical (e.g. UI behavior, OS-level file changes)

---

## 📚 Documentation

If your change affects how the app is used, configured, or built:

- Update the relevant file in `docs/`
- Update `README.md` if it affects setup or top-level usage
- Add inline doc comments for new public functions/modules

Documentation changes are just as valuable as code changes — PRs that only improve docs are welcome.

---

## 🐛 Reporting Bugs

Use the bug report issue template and include:

- Rezure version
- Windows version
- Steps to reproduce
- Expected vs actual behavior
- Relevant logs (from the in-app log viewer, if applicable)

---

## 💡 Suggesting Features

Use the feature request issue template. Describe the problem you're trying to solve, not just the solution — this helps maintainers evaluate fit with the project roadmap (see [`docs/roadmap.md`](docs/v1/roadmap.md)).

---

## 🙋 Questions

If anything is unclear, open a [Discussion](../../discussions) or ask in an issue. We'd rather answer a question than have you guess and submit something that doesn't fit.

Thanks again for helping make Rezure better! 🚀