Make a project run on a PHP version its `composer.json` accepts.

1. `list_projects`: the project's stack - the PHP version it requires, and the one serving it now.
2. `list_php_versions`: what's installed. If an installed version satisfies the requirement, use the newest such one.
3. If none does, `list_available_versions` with `runtime` php, pick the newest version that satisfies it, tell the user, and `install_version` (a job: follow it with `get_job`).
4. `set_project_php_version` for the project with that version. This pins only this project; other projects keep theirs.
5. `diagnose_project` to check the extensions it needs are on for that version. If not, `set_php_extension`, then `restart_service` for php.

## Report

- **Found**: the requirement, and what served the project before.
- **Done**: what you installed and pinned.
- **For the user**: anything left (an extension Rezure can't provide, a Composer install to run again).
