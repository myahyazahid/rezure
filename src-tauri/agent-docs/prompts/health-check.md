Give the user a health report of their Rezure, top to bottom. Read only: change nothing.

1. `get_status`: services and their state, active versions, database profile, dev servers, shares, running jobs.
2. `run_doctor`: ports and who holds them, PHP's HTTPS (TLS) check, SQL Server LocalDB, the PATH link, findings.
3. `localdb_health`: whether LocalDB can run on this disk, if SQL Server LocalDB is installed.
4. `list_php_versions`: installed PHP versions, the CA bundle, and the PATH link.
5. `list_available_versions`: for PHP, Node.js, PostgreSQL, Composer and MariaDB, compare the newest version in the catalog (in the same branch, where there are branches) with what is installed and active. Rezure's own updates are not checked here.

## Report

A short table per area (services, ports, PHP, databases, runtimes), each marked OK, warning or problem. Then:

- **Found**: every warning and problem, most serious first.
- **Done**: nothing - this is a read-only check.
- **For the user**: what's worth doing about each, and how, in Rezure.
