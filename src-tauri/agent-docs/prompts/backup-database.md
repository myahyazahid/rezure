Back up one database to a dump file.

1. `database_info`: check the database exists on the server Rezure points at, and note its size.
2. `export_database` - a job for a big database: follow it with `get_job`, or stop it with `cancel_job` if the user asks.
3. Say where the file is (Rezure's dumps folder, see `storage_paths`).

## Report

- **Found**: the database and its size.
- **Done**: the dump file's path.
- **For the user**: that the dump can be loaded back with an import in Rezure (or `import_sql`).
