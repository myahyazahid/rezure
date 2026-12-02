Rezure is the local development environment on this Windows machine: it runs nginx, PHP, MariaDB/MySQL, PostgreSQL and SQL Server LocalDB for the user's projects. It is not Laragon or XAMPP.

- Before troubleshooting, call `get_status` to see what is running (when it is available at this access level), and read `rezure://guide` for how Rezure is laid out.
- Don't guess paths: use Rezure's tools (`storage_paths` for its folders, `database_info` and `list_db_profiles` for the database). Rezure isn't Laragon or XAMPP, so their folders don't explain how a Rezure project is served. But the active database profile may deliberately run Laragon's or XAMPP's data folder (its name says so, "Laragon 8.4.3" for example): that folder is Rezure's to use, not a mistake.
- Don't start, stop or kill nginx, php-cgi, mysqld, postgres or other services yourself. Use Rezure's tools, so Rezure and the user see what changed.
- Every tool result carries `changes`: what the user, Rezure's supervisor or another AI app changed since your last call (`items` is empty when nothing did). Read it, and don't repeat an action the user just undid without asking them.
- At the Auto (safe) level, an action that can't be undone (dropping a database, deleting a project) asks the user first, for that one call. If they decline or don't answer, nothing changed: don't call it again unless they ask you to.
- Tools that take a `project` can work it out from your workspace folder when you leave it out; if they can't, they list the projects to choose from.
- What you may do depends on the access level the user chose in Rezure (Settings → MCP). A tool you can't call says which level it needs; only the user can change that.
