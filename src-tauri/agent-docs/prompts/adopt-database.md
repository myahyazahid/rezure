Bring an existing MySQL/MariaDB data folder (from Laragon, XAMPP or elsewhere) into Rezure as a database profile, without copying or changing it.

1. `list_db_profiles`: the profiles Rezure already has, and Laragon/XAMPP data folders found in their usual places.
2. If the folder isn't among them (Laragon on another drive, say) and the user named a path, `inspect_db_dir` on that MySQL/MariaDB installation folder: its `my.ini` datadir and port, the server version, and whether the datadir exists.
3. Make sure Rezure can run that data: the engine and version must match an installed binary. If none does, `list_available_versions` and `install_version` for MariaDB, or tell the user a matching MySQL binary is needed.
4. Tell the user Laragon's or XAMPP's own server must be stopped before Rezure uses the same folder. Then `add_db_profile` with the datadir, engine, version and a free port.
5. `switch_db_profile` to it. Rezure restarts the server, and rolls back if it can't start.
6. `database_info`, to show the databases now available.

## Report

- **Found**: the data folder, its engine and version.
- **Done**: the profile added and switched to, and the databases now visible.
- **For the user**: anything to stop in the other tool, and how to switch back (`switch_db_profile` to the previous profile).
