Troubleshoot Rezure on this machine, step by step, from what Rezure reports - not from guesses about Laragon or XAMPP.

1. Call `get_status`: which services run, which are stopped, and who is busy with any of them right now.
2. Call `run_doctor`: ports and who holds them, PHP's HTTPS check, SQL Server LocalDB, the PATH link, the database profile. Its findings are the strongest leads.
3. For each service that is stopped when it should run, or that a finding points at, call `read_log` with that service as `source` and `level` set to `warn`. For nginx also read `nginx/error.log`. If the symptom names a site, call `list_projects` to find its project, and `diagnose_project` for it.
4. If a port is taken, call `port_holder` for it to see who holds it, and its `advice` for how the user stops it.
   - Queued jobs, the cache or `php artisan horizon` failing with "Connection refused" on 127.0.0.1:6379: Redis isn't running (`get_status` says so in its notes). Horizon exiting with code 1 is the same cause.
   - A site served through a dev server answering 502: is the dev server running (`get_status`, `runningDevServers`)? Nginx passes its requests to `devServerPort` from `list_projects`, on 127.0.0.1 and then [::1], so listening on localhost or ::1 alone is fine - but a dev server that ignored the port and took its own (the log says "Local: http://localhost:5173") is not. Read its log with `read_log` and the project, and check that port with `port_holder`.
5. Work out the cause, most likely first. Say which evidence (a log line, a finding, a port holder) supports each.

<!-- if manage -->
6. Offer the fix that matches the cause and wait for the user's go-ahead before acting: `restart_service` or `start_service`, `free_port` (only for Rezure's own leftovers), `set_php_extension` then `restart_service`, `set_active_version`, `switch_db_profile`. After a fix, check again with `get_status` or `read_log`.
<!-- end -->
<!-- unless manage -->
6. Rezure is at Read-only here, so you can't change anything: give the user the exact steps to take in Rezure (which page, which button).
<!-- end -->

Never kill processes or edit Rezure's config files yourself.

## Report

- **Found**: the cause (or the likely causes, in order), each with its evidence.
- **Done**: what you changed, if anything, and how you checked it worked.
- **For the user**: what's left for them to do, step by step.
