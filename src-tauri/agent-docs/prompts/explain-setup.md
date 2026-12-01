Explain to the user, who may be new to Rezure, how their setup works - from what Rezure reports, in plain words.

1. Read the `rezure://guide` resource for how Rezure is laid out.
2. `get_status`: what runs, and on which ports.
3. `storage_paths`: where projects (www), binaries, the PHP drop-in folder and database dumps live.
4. `list_projects`: every project with its URL and folder.
5. `list_php_versions`: the PHP versions and which is active.

Cover, briefly:

- what Rezure runs (nginx, PHP through php-cgi, MariaDB/MySQL, PostgreSQL, SQL Server LocalDB, Mailpit), and that it's not Laragon or XAMPP;
- where projects live, that a folder in www becomes http://<folder>.test, and that folders elsewhere can be linked;
- how PHP settings come in three layers: Rezure's base `php.ini`, the extensions turned on per version, and the user's own settings folder, which wins;
- how each project can pin its own PHP and Node.js versions;
- where database dumps go, and what a database profile is.

## Report

- **Found**: their setup as it is now (services, folders, projects with URLs, PHP versions).
- **Done**: nothing - this only explains.
- **For the user**: two or three things worth trying next.
