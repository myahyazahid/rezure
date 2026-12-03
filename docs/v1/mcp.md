# Using Rezure from your AI app (MCP)

Rezure 3.9 can be used from the AI tools you already have: Claude Desktop, Claude Code,
Codex, Cursor, VS Code, Windsurf, Antigravity, Gemini CLI, Hermes Agent and other apps that
speak the **Model Context Protocol (MCP)**. The AI can
check your services, projects, PHP versions, databases and logs, help troubleshoot them, and,
if you allow it, act: restart a service, install a PHP version, create a project.

It costs nothing extra: the AI runs on your own subscription to your AI app. Rezure only adds
the tools.

## Turning it on

MCP is **off** by default. Nothing is listening until you turn it on.

1. In Rezure, open **MCP** in the sidebar.
2. Pick an access level (see [Access levels](#access-levels)). **Read-only** is a good start.
3. Under **Connect an AI app**, pick your app and press **Copy config**.
4. Paste it where the panel says, then restart the AI app if it asks you to:

| App | Where the config goes |
|---|---|
| Claude Desktop | `claude_desktop_config.json` (Settings → Developer → Edit Config), then restart Claude Desktop |
| Claude Code | Run the copied `claude mcp add rezure -- "…\rezure-mcp.exe"` in a terminal. Add `--scope user` before the `--` to use it in every project |
| Cursor | `.cursor/mcp.json` in the project, or `~/.cursor/mcp.json` for every project |
| Codex | `~/.codex/config.toml` (the Codex CLI and the Codex IDE extension both read it) |
| VS Code | `.vscode/mcp.json` in the project |
| Windsurf | `~/.codeium/windsurf/mcp_config.json`, then refresh MCP servers in Cascade |
| Antigravity | `mcp_config.json`: Agent panel → ⋯ → MCP Servers → Manage MCP Servers → View raw config |
| Gemini CLI | `~/.gemini/settings.json`, or `.gemini/settings.json` in the project |
| Hermes Agent | `~/.hermes/config.yaml`, then run `/reload-mcp` in a chat |
| Any other MCP app | **Other app**: the `mcpServers` block most apps read. An app that asks for a command instead takes the `rezure-mcp.exe` path on its own, with no arguments |

Already have other MCP servers in that file? Keep them and add only the `rezure` entry.

The copied config points at `rezure-mcp.exe`, a small bridge installed next to Rezure. The
path is filled in for you. Rezure never edits your AI app's files: you paste the config
yourself.

The **Bridge** row in the panel shows where `rezure-mcp.exe` is (or "Not found"), and
**Connected** lists the AI apps connected right now.

## Access levels

| Level | What the AI can do | Asks you first |
|---|---|---|
| **Off** (default) | Nothing. Rezure doesn't listen. | — |
| **Read-only** | Read status, projects, versions, databases and logs, and run checks. Changes nothing. | — |
| **Auto (safe)** | Also start and stop services, switch and install versions, create and link projects, share a project, turn PHP extensions on and off, create databases. | **Every** action that can't be undone: dropping a database, deleting a project, removing a PHP version or a database profile, recreating SQL Server LocalDB |
| **Full access** | Everything, including the above without asking, exporting and importing databases, setting passwords, sending a support ticket and changing Rezure's settings. | Nothing (your AI app may still ask you itself) |

Some things no level allows: the AI can't change the access level or the usage-data setting,
can't approve its own actions, can't run shell commands, and can't read or write files of its
choosing. Rezure's tools only work with things Rezure knows: its services, projects, versions
and databases.

### Approvals at Auto (safe)

When the AI asks for something that can't be undone, Rezure asks you for that one call. The
question shows what's at stake, read from your machine: "Drop database shop_dev: 124 MB in 38
tables".

- If your AI app can show questions itself (Claude Code, for example), it appears there, with
  an **Allow** box to tick.
- Otherwise Rezure's own window comes to the front with an **Allow / Deny** dialog and a
  Windows notification.

Nobody answering within **2 minutes** counts as Deny. Denied or timed out, nothing changes, and
the AI is told not to try again unless you ask it to.

## What you'll see in Rezure

- **A notice** in the bottom-right corner whenever the AI changes something ("Claude Code
  restarted mysql"). Several actions in a row become one notice. Destructive ones and sharing
  use the warning style. Reading never shows a notice.
- **The Services page** shows "being restarted by Claude Code, over MCP" while it happens.
- **Installing a version** shows its progress in Rezure as usual, marked "by" the AI app, with
  a **Cancel** button. The AI follows long tasks (installs, creating a project, an export) as
  jobs, and is told when you cancel one.
- **The history** on the MCP page lists every call: when, which app, which tool, whether it
  needed approval, how it went and how long it took. Arguments are shown with secrets removed.
  **Clear** empties it. The AI can't clear it.

When **you** change something while the AI is working (you press Stop on a service it's
starting, say), the AI is told on its next call, and won't simply undo it.

## If Rezure is closed

You don't have to open Rezure before your AI app. When Rezure isn't running, the AI sees one
tool, `open_rezure`. Rezure is opened when the AI actually needs it, never just because you
opened your AI app. Rezure's own tools then appear in the same conversation.

If Rezure was opened this way while MCP is off, the AI is told so. Turn MCP on, and its next
call connects.

## Tools

The AI picks these by itself. You don't have to name them, but you can.

**Read-only and up**

| Tool | What it gives |
|---|---|
| `get_status` | Services and their status (and who's operating them), active versions, the database profile, dev servers, shared projects, running jobs |
| `list_projects` | Projects, URLs, folders, frameworks, pinned versions, and the PHP/Node versions each project asks for |
| `diagnose_project` | What a project needs that isn't there: PHP extensions, mail and database settings in `.env` |
| `run_doctor` | A whole-machine check: ports and who holds them, HTTPS from PHP, SQL Server LocalDB, PATH, the database profile |
| `list_php_versions` | Installed PHP versions, their extensions, PATH and CA bundle |
| `list_available_versions` | Versions Rezure can install (PHP, MariaDB, Node.js, PostgreSQL, Composer, LocalDB, Redis) |
| `list_db_profiles`, `inspect_db_dir` | Database profiles, Laragon/XAMPP data folders found, and what a MySQL folder's `my.ini` points at |
| `database_info`, `list_db_connections` | The database server and its databases, saved connections (never passwords) |
| `localdb_health`, `port_holder` | Whether LocalDB can run on this disk; which program holds a port and how to stop it |
| `read_log` | The last lines of a service's log or a project's dev server |
| `list_project_templates`, `storage_paths`, `get_job`, `list_jobs` | Templates for new projects, Rezure's folders, long tasks |

**Auto (safe) and up**: `start_service`, `stop_service`, `restart_service`,
`force_stop_service`, `start_dev_server`, `stop_dev_server`, `stop_all_dev_servers`,
`install_dev_dependencies`, `free_port` (only Rezure's own leftovers, never another program),
`set_active_version`, `install_version`, `set_project_php_version`,
`set_project_node_version`, `set_project_framework`, `create_project`, `link_project`,
`unlink_project` (keeps the files), `sync_hosts` (Windows asks for permission),
`share_project`, `stop_sharing`, `set_php_extension`, `install_php_extension`,
`enable_php_path`, `disable_php_path`, `create_database`, `create_postgres_role`,
`switch_db_profile`, `use_local_db_profile`, `add_db_profile`, `use_db_connection`,
`add_db_connection`, `test_db_connection`, `cancel_job`.

**Asks you at Auto (safe), free at Full access**: `drop_database`, `delete_project` (to the
Recycle Bin), `drop_postgres_role`, `remove_version` (PHP only), `remove_db_profile` (the data
stays on disk), `remove_db_connection`, `recreate_localdb_instance`, `switch_localdb_release`.

**Full access only**: `export_database`, `import_sql` (a `.sql` file you name),
`set_db_connection_password`, `set_postgres_role_password`, `submit_ticket` (no attachments),
`update_settings` (never the MCP level or usage data).

SQL Server LocalDB can't be installed by the AI: its Microsoft license is yours to accept, in
Rezure.

## Ready-made workflows (prompts)

These show up as slash commands in your AI app (in Claude Code, for example,
`/mcp__rezure__troubleshoot`). Each one walks the AI through the right checks in the right
order, and ends with what it found, what it did, and what's left for you.

| Prompt | Level | What it does |
|---|---|---|
| `troubleshoot` | Read-only | Status, the machine check and the logs of what's failing, then the likely cause (and at Auto (safe), an offer to fix it) |
| `diagnose-project` | Read-only | One project: extensions, PHP version against `composer.json`, database settings, logs |
| `health-check` | Read-only | Services, ports, versions, LocalDB, HTTPS from PHP, newer runtime versions |
| `explain-setup` | Read-only | A tour for someone new to Rezure |
| `configure-env` | Read-only | The right `.env` values for a project (database, `APP_URL`, mail to Mailpit) |
| `fix-port-conflict` | Auto (safe) | Who holds a port, and frees it when it's Rezure's own leftover |
| `match-php-version` | Auto (safe) | Installs and pins the PHP version a project asks for |
| `new-project` | Auto (safe) | Creates a project from a template, end to end |
| `adopt-database` | Auto (safe) | Uses an existing Laragon/XAMPP MySQL data folder as a profile |
| `migrate-from-laragon` | Auto (safe) | Moves projects, PHP versions and data from Laragon |
| `share-project` | Auto (safe) | Shares a project at a public URL, with a warning first |
| `reset-database` | Auto (safe) | Drops and recreates a database (asks you first) |
| `backup-database` | Full access | Exports a database to a dump file |

## Privacy

- Passwords, tokens, `.env` secrets and passwords in connection strings are replaced with
  `[redacted]` in everything the AI reads: tool results, errors, logs and the history.
- The connection is a Windows named pipe that only your Windows user can open. There's no
  network port, so nothing on your network (or a website in your browser) can reach it.
- Usage data (if you haven't turned it off) counts the actions an AI app takes the same way it
  counts yours, marked as coming from MCP, and which access level you picked. Never what the AI
  asked, the tools it called, their arguments or results. See
  [`docs/telemetry-contract.md`](../telemetry-contract.md).

## Troubleshooting

| The AI says | What to do |
|---|---|
| "Rezure is not running" | Let it call `open_rezure`, or open Rezure yourself |
| "MCP is turned off in Rezure (the MCP page)" | Pick a level on the MCP page. The AI's next call connects; no need to restart the AI app |
| "… needs the Auto (safe) access level …" | The level is too low for that tool. Raise it on the MCP page if you want the AI to do it |
| "MySQL is being stopped by the user, in Rezure …" (service busy) | Someone (you, Rezure's crash supervisor or another AI app) is already doing something with that service. Wait for it to finish, then ask again |
| "The user declined …" / "No one answered the approval …" | The approval was denied or timed out. Nothing changed |
| "Rezure's MCP pipe is held by another program" | Another program took the pipe's name. Close it, then restart Rezure |

In Rezure:

- **The MCP page shows a red "Pipe" row**: the pipe couldn't be opened, and the row says why
  (usually another program holding its name). Fix that, then turn MCP off and on again.
- **Bridge "Not found"**: `rezure-mcp.exe` is missing next to Rezure. Reinstall Rezure.
- **The AI app doesn't list Rezure's tools after you changed the level**: most apps refresh the
  list by themselves. If yours doesn't, reconnect it (in Claude Code, `/mcp`).
