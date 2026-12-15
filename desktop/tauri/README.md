# Bomcad Desktop (Tauri v2 — Windows · Linux · macOS)

Cross-platform desktop wrapper around the unified Bomcad v2 web application (`web/app/dist`) and bundled local Rust engine sidecar (`bomcad serve`).

This crate is intentionally a **standalone Cargo project** (`[workspace]` in `src-tauri/Cargo.toml`) so root `Cargo.toml` and `Cargo.lock` remain unaffected.

## Architecture

1. **Frontend:** Embeds `../../../web/app/dist` (resolved from `src-tauri/tauri.conf.json`) inside the native OS WebView (WebView2 on Windows, WebKitGTK on Linux, WKWebView on macOS) with `useHttpsScheme: true` so WebView2's `https://tauri.localhost` origin matches `bomcad-auth`'s strict CORS allowlist.
2. **Bundled Sidecar (`externalBin`):** Configured as `"externalBin": ["binaries/bomcad"]` in `src-tauri/tauri.conf.json`. At build time Tauri packages `src-tauri/binaries/bomcad-<target-triple>[.exe]` directly next to the desktop executable (`.app/Contents/MacOS/bomcad` on macOS, `bomcad.exe` on Windows).
3. **Managed Local Loopback Engine:** On launch, `src-tauri/src/main.rs` reserves an ephemeral port on `127.0.0.1`, creates an owner-private workspace under `<app_data_dir>/workspace`, generates a 256-bit ephemeral loopback token, and spawns:
   ```text
   bomcad serve --host 127.0.0.1 --port <ephemeral> --workspace <app_data_dir>/workspace
   ```
   On exit, the shell sends `SIGTERM` (Unix) with a clean SQLite WAL grace period before falling back to force termination so no orphan processes remain.
4. **IPC Bridge (Zero In-App LLM/Chat Chrome):**
   - `get_local_server_info` — returns `{ origin, apiBase, port, workspaceDir, activeProjectDir, loopbackExchangeToken, exchangeEndpoint, ready }` so the WebView can exchange the loopback token via `POST /api/auth/loopback-exchange` for an `HttpOnly; SameSite=Lax` session cookie.
   - `open_project_folder` — opens the native OS folder dialog (`tauri-plugin-dialog`) and emits `bomcad://project-folder-selected`.
   - `get_pending_deep_link` + `bomcad://deep-link` event — routes OS-level `bomcad://...` URLs cleanly into the active window.

## One-Command Local Build

From the repository root:

```bash
./scripts/build-desktop.sh
```

This helper script builds `web/app/dist`, compiles `cargo build --release -p bomcad --bin bomcad`, detects the host Rust target triple, stages `src-tauri/binaries/bomcad-<triple>[.exe]`, and produces native installers under `desktop/tauri/src-tauri/target/release/bundle/`.

## Development

```bash
# 1. Build and stage the local bomcad sidecar for your host target triple
TRIPLE="$(rustc -vV | awk '/^host:/ { print $2 }')"
cargo build -p bomcad --bin bomcad
cp target/debug/bomcad "desktop/tauri/src-tauri/binaries/bomcad-${TRIPLE}"

# 2. Install Tauri shell dependencies and launch in dev mode (starts web/app Vite dev server automatically)
cd desktop/tauri
npm install
npm run dev
```

You can also override the engine binary path at runtime during development with `BOMCAD_BIN=/path/to/bomcad`.

## Production Packaging & GitHub Releases CI

Configured in `src-tauri/tauri.conf.json`:

- **macOS:** `dmg`, `app` (`aarch64-apple-darwin`)
- **Windows:** `msi`, `nsis` (`-setup.exe`, `x86_64-pc-windows-msvc`)
- **Linux:** `appimage`, `deb`

Automated installers are built by [`.github/workflows/release.yml`](../../.github/workflows/release.yml):

- **Tag releases:** Set the version with `python3 scripts/version.py --set X.Y.Z --commit` (commit message on stdin), push, then tag `vX.Y.Z` and push the tag. The release builds the macOS and Windows installers in parallel and publishes them to the GitHub Release under names that stay the same from release to release: `Bomcad-mac.dmg`, `Bomcad-windows-setup.exe` and `Bomcad-windows.msi`. Nothing is published unless every part of the product declares the tag's version and every installer, server archive and Docker image built.
- **Manual builds (`workflow_dispatch`):** Runs the same matrix, signing included, and uploads the installers as workflow artifacts via `actions/upload-artifact@v4`.
- **Code signing:** The macOS app and `.dmg` are signed with Apple Developer ID and notarized; the Windows installers are signed with Azure Artifact Signing. The secrets each needs are listed in `.github/workflows/release.yml`.

## Updates

**About Bomcad → Check for updates** contacts the GitHub release endpoint only on request.
The installer rechecks the selected version. The updater verifies the package and its signed
version against the public key in the app. The first move from an installer without this
command is a manual download.

The release workflow signs the notarized Mac app archive and the Windows installers using
`TAURI_SIGNING_PRIVATE_KEY` in the signing step. The public manifest is `latest.json`.
Keep the matching private key in the operator's secret store. Changing the key without
updating installed clients breaks their ability to authenticate new releases.

To check one downloaded update beside its matching `.sig` file, run
`node scripts/ci/verify_update.mjs /path/to/package X.Y.Z` from the repository root.
Run **Rehearse a desktop upgrade** manually to check both Windows installers on disposable
runners. It installs a published version, creates two sample orders and an attachment,
installs the selected release and verifies those records and the recovery copy.
On Mac use `python3 deploy/hosting/desktop_check.py /path/to/Bomcad.app/Contents/MacOS/bomcad /tmp/example X.Y.Z --first`
with an unused directory. Repeat with the new app and version, omitting `--first`.
