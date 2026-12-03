# Redis

Rezure runs **Redis** as a local service, next to Nginx, PHP and the databases. It's the
server Laravel's queues, cache and sessions talk to when they're set to `redis`, and the one
Horizon needs. It's optional: install it from its card on the Services page, then start it
like any other service.

---

## What you get

| | |
|---|---|
| Binary | `C:\rezure\bin\redis\<version>\Redis-<version>-Windows-x64-msys2\redis-server.exe` |
| Listens on | `127.0.0.1:6379`, no password |
| Data | `C:\rezure\data\redis\dump.rdb` |
| Log | The Logs page, under **redis** |

Redis has no official Windows build. Rezure pins the
[redis-windows](https://github.com/redis-windows/redis-windows) build: the upstream source
compiled with MSYS2, downloaded on demand and checked against a SHA-256 Rezure ships with.
Lua scripting (`EVAL`) works in it, which Horizon depends on. `redis-cli.exe` sits in the same
folder, for looking at keys.

**Loopback only, no password.** The same stance as Rezure's MariaDB and its passwordless
`root`: nothing off this machine can connect, so there's nothing to protect with a password,
and Laravel's defaults connect as they are.

**Data survives a restart.** Redis writes a snapshot to `dump.rdb` on its own schedule, and
**Stop** asks it to save before it exits (`SHUTDOWN SAVE`), so queued jobs and cached values
are still there next time. **Force stop** skips that save; the card asks before it does.

---

## Laravel `.env`

Laravel's own defaults already point at Rezure's Redis:

```dotenv
REDIS_CLIENT=phpredis
REDIS_HOST=127.0.0.1
REDIS_PASSWORD=null
REDIS_PORT=6379

# whichever parts of the app you want on Redis
QUEUE_CONNECTION=redis
CACHE_STORE=redis          # CACHE_DRIVER before Laravel 11
SESSION_DRIVER=redis
```

- **`REDIS_CLIENT=phpredis`** (the default) needs PHP's `redis` extension. Install it and turn
  it on from the **PHP Extensions** page. Without it Laravel fails with `Class "Redis" not
  found`. The extension is only the client: it doesn't start a server, which is what this
  service is for.
- **`REDIS_CLIENT=predis`** needs only the Composer package (`composer require predis/predis`),
  no extension.
- **`REDIS_HOST=redis`** is Laravel Sail's Docker hostname and doesn't resolve outside Docker.
  Use `127.0.0.1`.

The **Requirements check** on a project card reads this for you. When the project's `.env`
puts queues, cache or sessions on Redis, or `composer.json` requires `laravel/horizon`, it says
whether Redis is installed and running, whether `REDIS_HOST` and `REDIS_PORT` point at it, and
whether PHP can load the client. Installing or starting Redis and getting the extension loaded
are a button each; a wrong host or port says the line to change.

---

## Horizon

`php artisan horizon` exits straight away (code 1) when it can't reach Redis. With the Redis
service running and the `redis` extension on, it runs from the terminal a project card opens.
Its dashboard is at `http://<project>.test/horizon`.

---

## When port 6379 is taken

Only one program can listen on 6379. If something else already holds it, starting Rezure's
Redis fails, and the error names the holder:

- **Memurai**, or a Redis installed as a Windows service: stop that service (Services in
  Windows, or `Stop-Service <name>`), or keep using it and leave Rezure's Redis stopped.
- **A `redis-server` you started yourself:** close it.
- **WSL** (`wslrelay.exe`): a Redis running inside your Linux distro is forwarded to Windows.
  Stop it there (`sudo service redis-server stop`).

---

## What it isn't

- Not a cluster or Sentinel setup: one server, one port.
- No browser for keys yet. Use `redis-cli.exe`, or any Redis GUI pointed at `127.0.0.1:6379`.
- Not the PHP extension. **PHP Extensions → redis** is PHP's client; this page is about the
  server it connects to.
