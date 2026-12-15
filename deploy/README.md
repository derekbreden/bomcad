# Bomcad for your team

One Bomcad that everyone on your team opens in their browser, with the same companies and records
for all of them. It runs on a computer you choose, over HTTPS.

## Start it with Docker

On a computer with Docker, make a folder for Bomcad and download its three files into it:

```sh
mkdir bomcad-server && cd bomcad-server
for f in docker-compose.yml Caddyfile .env.example; do
  curl -fsSLO "https://raw.githubusercontent.com/derekbreden/bomcad/main/deploy/$f"
done
cp .env.example .env
```

In `.env`, set `BOMCAD_DOMAIN` to the address your team will open, such as
`bomcad.yourcompany.com`. Then start Bomcad:

```sh
docker compose up -d
```

Open that address in your browser and create the administrator account.

- **A public address:** point its DNS record at this computer and keep ports 80 and 443 open.
  The HTTPS certificate is issued and renewed for you.
- **An address only your office network knows,** such as `bomcad.office.lan`: remove the `#`
  before `tls internal` in `Caddyfile`, then run `docker compose restart caddy`. Each teammate's
  browser warns about the certificate until their computer trusts it, so a public address is
  simpler.
- **To try it on this computer,** leave `BOMCAD_DOMAIN=localhost` and open `https://localhost`.

## Team members

Give each person the server address. Have them choose **New here? Create an account** and set
their own password. As administrator, open the company they need and choose **Team members**
from your account menu.

Enter the email address they used and leave the password blank. Choose their roles and select
**Add team member**. For example, a sales representative can send a shortage to a planner.
Give someone who only needs to review the books the **Auditor (read-only)** role.

They can sign in at the same address and open the company. The account menu shows their roles
in that company. To give them access to another company, open it and add the same email there.

## Backups and updates

Download a backup of a company from **Download backup** at the bottom of the screen, or from
**Backup & Restore** in your account menu, where an administrator can also restore one. Before a
restore, Bomcad saves a copy of the company as it was. Every company and account lives in the
`bomcad_data` Docker volume, so back that volume up with the rest of your server.

Before a different release opens its databases, Bomcad copies the workspace into
`.bomcad/.recovery/before-…`. The copy includes sign-ins, the vault key, company databases
and attachments. Keep it private. Leave room for it on disk. If the copy fails, the new
version stops before opening the company. For managed servers, see
[hosting and recovery](hosting/README.md).

To move to the newest Bomcad:

```sh
docker compose pull && docker compose up -d
```

## Without Docker

If you already run a web server in front of your services, take the Bomcad server for your
computer from the [latest release](https://github.com/derekbreden/bomcad/releases/latest) and check
it against `SHA256SUMS.txt`:

- Mac with Apple silicon: `bomcad-server-macos-aarch64.tar.gz`
- Mac with Intel: `bomcad-server-macos-x86_64.tar.gz`
- Linux on x86-64: `bomcad-server-linux-x86_64.tar.gz`
- Linux on ARM: `bomcad-server-linux-aarch64.tar.gz`
- Windows: `bomcad-server-windows-x86_64.zip`

Each holds the `bomcad` server, with the web app built in, and the files it uses to open STEP
models. Start it with a sign-in for each person, and have your web server send HTTPS requests for
your address to port 3480:

```sh
tar -xzf bomcad-server-linux-x86_64.tar.gz
cd bomcad-server-linux-x86_64
BOMCAD_AUTH_MODE=multi_user \
BOMCAD_SECURE_COOKIES=true \
BOMCAD_CORS_ORIGINS="https://bomcad.yourcompany.com" \
  ./bomcad serve --workspace /var/lib/bomcad --host 127.0.0.1 --port 3480
```
