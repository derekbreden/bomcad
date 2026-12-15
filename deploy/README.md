# Self-Hosted Team Server Deployment

Run a shared Bomcad workspace for your team: use Docker Compose with Caddy for automatic HTTPS, or run a standalone server archive behind your existing reverse proxy.

**Release availability:** Prebuilt multi-arch Docker images (`ghcr.io/derekbreden/bomcad`) and standalone server archives (`bomcad-server-*` with `SHA256SUMS.txt`) publish automatically starting with release **2.1.0**. Until **2.1.0** is tagged, teams testing the server ahead of release can build the binary from source (`cargo build --release -p bomcad --bin bomcad`). Once **2.1.0** publishes, both options below pull ready-made artifacts with no local compiler.

## Option 1: Docker Compose + Caddy Automatic HTTPS (Recommended)

`bomcad` runs on an internal Docker network (not exposed on plain HTTP), fronted by Caddy on ports 80 and 443 with automatic TLS certificates and persistent SQLite storage in the `bomcad_data` volume. No Git clone is required — download the three Compose files into a new folder:

```sh
# macOS / Linux (pulls ghcr.io/derekbreden/bomcad once release 2.1.0 publishes)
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
- **Upgrades (2.1.0+):** Pull the newer image and recreate the service:

```sh
docker compose pull && docker compose up -d
```

## Option 2: Prebuilt Standalone Server Archive (Starting with Release 2.1.0)

Starting with release **2.1.0**, download the archive for your host from [GitHub Releases](https://github.com/derekbreden/bomcad/releases) and verify its checksum with `SHA256SUMS.txt`:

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

## Building Ahead of Release 2.1.0

Before release **2.1.0** publishes prebuilt images and archives, teams testing the multi-user server can build from source (requires Git, Rust, a C/C++ build toolchain, and Node.js 22):

```sh
git clone https://github.com/derekbreden/bomcad.git && cd bomcad
(cd web/app && npm ci && npm run build)
cargo build --release --locked -p bomcad --bin bomcad
BOMCAD_AUTH_MODE=multi_user \
BOMCAD_SECURE_COOKIES=true \
BOMCAD_CORS_ORIGINS="https://erp.yourcompany.com" \
  ./target/release/bomcad serve --workspace /var/lib/bomcad --host 127.0.0.1 --port 3480
```
