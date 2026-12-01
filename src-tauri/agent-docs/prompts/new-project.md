Create a new project in Rezure and get it ready to work on.

1. `list_project_templates`: find the template for the framework asked for. If none fits, say which ones exist.
2. Check the runtimes it needs: `get_status` and `list_php_versions` for PHP (Rezure installs Composer on its own for Composer templates), and Node.js for front-end templates. Install what's missing with `install_version`, after telling the user. If a PHP version was asked for, make sure it's installed.
3. `create_project` with the name and template - a job that can take minutes; follow it with `get_job`.
4. If a PHP version was asked for, `set_project_php_version` for the new project.
5. `sync_hosts`, so its .test domain resolves (Windows asks the user for permission).
6. Work out its `.env` values as `/configure-env` does, and `create_database` for it if it uses one.

## Report

- **Found**: the template used, and the runtimes it runs on.
- **Done**: the project created, its URL (http://<name>.test) and folder, what was installed, the database created.
- **For the user**: open the URL, and any `.env` lines to write.
