Move a user's work from Laragon to Rezure: their projects, PHP versions and databases. Nothing in Laragon's folders is moved or changed - Rezure links to them.

This is the one task where looking in Laragon's folder is right, because the user asked for it. Use the Laragon folder they gave, or C:\laragon.

1. Take stock:
   - projects: the folders in Laragon's www. If you can read the user's files, list them; if not, ask the user which project folders to bring over.
   - PHP: the folders in Laragon's bin\php, to know which versions the projects were used to.
   - the database: `list_db_profiles` (Laragon's data folder in its usual place), or `inspect_db_dir` on Laragon's bin\mysql\<version> folder.
2. For each project the user wants: `link_project` with its folder. Rezure serves it at <name>.test, as Laragon did.
3. Bring the database over as `/adopt-database` does.
4. For each linked project, match its PHP version as `/match-php-version` does.
5. `sync_hosts`, so the .test domains resolve.

## Report

A table of every project: linked or not, its URL, its PHP version, and anything still wrong. Then:

- **Found**: what Laragon had.
- **Done**: what's now in Rezure.
- **For the user**: what's left (stopping Laragon so it doesn't hold ports 80 and 3306, projects not brought over, `.env` changes).
