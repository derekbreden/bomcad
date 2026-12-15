# Self-Hosted Team Server Deployment

Run a shared Bomcad workspace for your team: use Docker Compose with Caddy for automatic HTTPS, or run a standalone server archive behind your existing reverse proxy.

## Option 1: Docker Compose + Caddy Automatic HTTPS (Recommended)

`bomcad` runs on an internal Docker network (not exposed on plain HTTP), fronted by Caddy on ports 80 and 443 with automatic TLS certificates and persistent SQLite storage in the `bomcad_data` volume. Download the three Compose files into a new folder:

```sh
mkdir -p bomcad-server && cd bomcad-server
BASE="https://raw.githubusercontent.com"
DIR="derekbreden/bomcad/main/deploy"
for f in docker-compose.yml Caddyfile .env.example; do
  curl -fsSLO "$BASE/$DIR/$f"
done
cp .env.example .env
# Edit .env and set BOMCAD_DOMAIN=erp.yourcompany.com (or keep localhost for local testing)
docker compose up -d
```

Open `https://<BOMCAD_DOMAIN>` in your browser and register the first Administrator account.

- **Public domain:** Point an `A` / `AAAA` DNS record for `BOMCAD_DOMAIN` to your host with ports `80` and `443` reachable; Caddy provisions and renews Let's Encrypt HTTPS automatically.
- **Private LAN hostname without public DNS:** Uncomment `tls internal` in `Caddyfile` and restart Caddy (`docker compose restart caddy`). Because internal certificates are issued by Caddy's local certificate authority, each teammate's browser will show a certificate prompt on a private LAN until you trust Caddy's root certificate on their machine (or use a public domain for automatic Let's Encrypt HTTPS).
- **Backups & restore:** All company workspaces (`workspace.sqlite`) and user accounts (`auth.sqlite`) live under `/data/.bomcad/` inside the `bomcad_data` volume. Admins and Accountants can export any company as a `.tar.gz` archive from **Download backup** in the bottom status bar or **Backup & Restore** in the top-right user menu, and Admins can restore an archive from the same menu (Bomcad saves an automatic safety snapshot before restoring).
- **Upgrades:** Pull the newer image and recreate the service:

```sh
docker compose pull && docker compose up -d
```

## Option 2: Standalone Server Archive

Download the archive for your host from [GitHub Releases](https://github.com/derekbreden/bomcad/releases/latest) and verify its checksum with `SHA256SUMS.txt`:

- macOS (Apple Silicon): `bomcad-server-macos-aarch64.tar.gz`
- macOS (Intel): `bomcad-server-macos-x86_64.tar.gz`
- Linux (x86_64): `bomcad-server-linux-x86_64.tar.gz`
- Linux (ARM64): `bomcad-server-linux-aarch64.tar.gz`
- Windows (x86_64): `bomcad-server-windows-x86_64.zip`

Each archive bundles the standalone `bomcad` binary (with the web app embedded) alongside the replaceable LGPL-2.1 `step/` assets. Start it behind your reverse proxy with multi-user auth enabled:

```sh
tar -xzf bomcad-server-linux-x86_64.tar.gz
cd bomcad-server-linux-x86_64
BOMCAD_AUTH_MODE=multi_user \
BOMCAD_SECURE_COOKIES=true \
BOMCAD_CORS_ORIGINS="https://erp.yourcompany.com" \
  ./bomcad serve --workspace /var/lib/bomcad --host 127.0.0.1 --port 3480
```
