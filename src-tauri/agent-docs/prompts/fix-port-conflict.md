Sort out a port another process is holding, without killing anything that isn't Rezure's.

1. `port_holder` for the port: who holds it, and its kind.
2. If the kind is `rezure` (a leftover of Rezure's own), call `free_port`, then start the service that needs the port with `start_service`, and check `get_status`.
3. Otherwise don't stop it yourself:
   - a Windows service: name it and tell the user how to stop it (the Services app, or an admin terminal), and whether to set it to Manual;
   - the system: usually IIS or the Windows HTTP service on port 80 - tell the user how to turn it off;
   - another program: name it (its path tells Laragon's or XAMPP's apart) and suggest closing it.
4. If the user would rather keep the other program running, offer to move Rezure's side instead<!-- if full --> (`update_settings` with `defaultPort`)<!-- end -->, or tell them where to change it in Rezure's Settings.

## Report

- **Found**: who holds the port.
- **Done**: what you freed and started, if anything.
- **For the user**: what they need to stop or change themselves, step by step.
