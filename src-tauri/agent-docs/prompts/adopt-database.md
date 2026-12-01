Bring an existing MySQL/MariaDB data folder (from Laragon, XAMPP or elsewhere) into Rezure as a database profile, without copying or changing it.

1. `list_db_profiles`: the profiles Rezure already has, and Laragon/XAMPP data folders found in their usual places.
2. If the folder isn't among them (Laragon on another drive, say) and the user named a path, `inspect_db_dir` on that MySQL/MariaDB installation folder: its `my.ini` datadir and port, the server version, and whether the datadir exists.
3. Make sure Rezure can run that data, and warn the user before going on if it can't - opening a data folder with the wrong engine or version can damage it:
   - the engine that wrote the folder (`datadirEngine`) must be the binary's engine; `inspect_db_dir` lists anything off in its `warnings`;
   - a folder `list_db_profiles` detected (in Laragon's or XAMPP's usual place) runs on that tool's own server build, so the versions match;
   - any other folder runs on a build Rezure installed. MariaDB data: `list_available_versions` and `install_version` for MariaDB with the same major.minor as `binaryVersion`. MySQL data: Rezure doesn't install MySQL, and it won't run a server binary from a path you name - tell the user to add the folder from Rezure's Databases page (Add profile), which pairs it with that tool's own MySQL build, and stop here.
4. Tell the user Laragon's or XAMPP's own server must be stopped before Rezure uses the same folder. Then `add_db_profile` with the datadir, engine, the major.minor that wrote it, and a free port.
5. `switch_db_profile` to it. Rezure restarts the server, and rolls back if it can't start.
6. `database_info`, to show the databases now available.

## Report

- **Found**: the data folder, its engine and version.
- **Done**: the profile added and switched to, and the databases now visible.
- **For the user**: anything to stop in the other tool, and how to switch back (`switch_db_profile` to the previous profile).
