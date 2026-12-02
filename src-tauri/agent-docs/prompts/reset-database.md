Empty a database by dropping it and creating it again, empty.

1. `database_info`: check the database exists, and note its size, tables and collation.
<!-- if full -->
2. Offer a backup first, as `/backup-database` does (`export_database`), and make it if the user wants.
<!-- end -->
<!-- unless full -->
2. A backup can't be made from here at this access level: tell the user everything in the database will be gone, and suggest exporting it in Rezure first.
<!-- end -->
3. `drop_database`. At the Auto (safe) level Rezure asks the user to approve this; if they decline or don't answer, stop - don't try again.
4. `create_database` with the same name and the same collation.

## Report

- **Found**: the database, and what was in it.
- **Done**: dropped and created again, and the backup file if one was made.
- **For the user**: run the project's migrations, or an import, to fill it again.
