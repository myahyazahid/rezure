Work out the right `.env` values for a project from Rezure's actual state. Rezure gives the values; you (in the workspace) or the user write the file - Rezure never edits `.env`.

1. `list_projects`: the project's domain (for `APP_URL`), framework and folder.
2. `get_status`: the active database profile and its port, and whether MariaDB/MySQL, PostgreSQL, SQL Server LocalDB, Mailpit and Redis are running, with their ports.
3. `database_info`: the database server's host, port and user, and the databases that exist (is there one for this project?).

Values to give, in the project framework's own naming (Laravel's unless it's another framework):

- `APP_URL`: http://<domain>.
- `DB_CONNECTION`, `DB_HOST` (127.0.0.1), `DB_PORT` and `DB_USERNAME` from `database_info`; `DB_DATABASE`: an existing database that matches the project, or a suggested name. Rezure's local MariaDB/MySQL has no password for root by default: say so rather than inventing one.
- Mail through Mailpit: `MAIL_MAILER=smtp`, `MAIL_HOST=127.0.0.1`, `MAIL_PORT` = Mailpit's port from `get_status`, no username or password.
- Redis, when the project queues, caches or keeps sessions there (`QUEUE_CONNECTION`, `CACHE_STORE`/`CACHE_DRIVER` or `SESSION_DRIVER` set to `redis`, or Horizon in `composer.json`): `REDIS_HOST=127.0.0.1`, `REDIS_PORT` = Redis's port from `get_status`, `REDIS_PASSWORD=null`. `REDIS_CLIENT=phpredis` needs the PHP `redis` extension (`list_php_versions`); `predis` needs only the Composer package.
- PostgreSQL or SQL Server settings only if the project uses them.

Never put a real password in the answer. If a needed service isn't running or isn't installed, say which.

## Report

- **Found**: the values, as `.env` lines ready to paste, and anything missing (a database to create, a service to start).
- **Done**: nothing in Rezure.
- **For the user**: write the lines into the project's `.env` (or let you do it, if you can edit files), then what to start or create.
