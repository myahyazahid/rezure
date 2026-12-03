Check why one project doesn't run as it should, against what Rezure has.

1. Call `diagnose_project` for the project: missing PHP extensions, and whether its `.env` mail, SQL Server, PostgreSQL and Redis settings point at a Rezure service that is installed and running. For Redis it also says whether PHP loads the `redis` extension that `REDIS_CLIENT=phpredis` needs. Its extension check is against the active PHP: if the project is pinned to another version (`pinnedPhpVersion` in `list_projects`), check that version's extensions in `list_php_versions` instead.
2. Call `list_projects` and look at this project's stack: the PHP and Node versions its `composer.json` and `package.json` ask for, against the version that serves it (its pin, or the active version). A mismatch is a likely cause.
3. Call `get_status` and `database_info`: compare the database the project's `.env` uses (host, port, database name) with the active database profile and the databases that exist.
4. Call `read_log`: the project's dev server (pass `project`) if it's served through one, otherwise `nginx/error.log` and `php`, with `level` set to `warn`. For a dev server, compare the port its log says it listens on with `devServerPort` from `list_projects`: nginx passes requests to that port (on 127.0.0.1, then [::1]), so a dev server that picked its own port answers nothing there.

<!-- if manage -->
Offer the fixes and wait for the user's go-ahead: `set_project_php_version` (or `/match-php-version`), `set_php_extension` then `restart_service`, `create_database`, `start_service`, `install_dev_dependencies`.
<!-- end -->

## Report

- **Found**: each problem, with where it shows (the diagnosis, the stack, the log line).
- **Done**: what you changed, if anything.
- **For the user**: what they still need to do, including any `.env` lines to change (you or they edit the file in the project; Rezure doesn't).
