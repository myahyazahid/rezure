Share a project publicly for a while - for a client, or to open it on a phone - through a Cloudflare tunnel.

1. `list_projects` and `get_status`: make sure the project exists and its site runs (nginx and PHP running, or its dev server - `start_dev_server` if it's served through one).
2. Warn the user before going further: anyone with the link can open the site, including any data it shows, until sharing stops. Wait for their go-ahead.
3. `share_project`, and give them the https://*.trycloudflare.com address.

## Report

- **Found**: the project, and that it was running.
- **Done**: the public URL.
- **For the user**: that it stays public until `stop_sharing` (or until Rezure closes), and how to stop it.
