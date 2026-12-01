Make a project run on a PHP version its `composer.json` accepts.

1. `list_projects`: the project's `stack.php` - `constraint` and `stated` (what it requires, and where it says so), `serving` (the version serving it now), `fits`, `fitting` (installed versions that fit, newest first), `suggested` and `minimumBranch`. If `fits` is true, there's nothing to do: say so.
2. If `fitting` has a version, use `suggested` (or the first of `fitting`).
3. If nothing installed fits, `list_available_versions` with `runtime` php, pick the newest version in `minimumBranch` or a newer branch that satisfies `constraint`, tell the user, and `install_version` (a job: follow it with `get_job`).
4. `set_project_php_version` for the project with that version. This pins only this project; other projects keep theirs.
5. `diagnose_project` to check the extensions it needs are on for that version. If not, `set_php_extension`, then `restart_service` for php.

## Report

- **Found**: the requirement, and what served the project before.
- **Done**: what you installed and pinned.
- **For the user**: anything left (an extension Rezure can't provide, a Composer install to run again).
