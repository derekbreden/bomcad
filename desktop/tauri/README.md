# Bomcad Desktop (Tauri v2 — Windows · Linux · macOS)

Cross-platform desktop wrapper around the unified Bomcad v2 web application (`web/app/dist`) and local Rust backend (`bomcad serve`).

This crate is intentionally a **standalone Cargo project** (`[workspace]` in `src-tauri/Cargo.toml`) so root `Cargo.toml` and `Cargo.lock` remain unaffected.

## Architecture

1. **Frontend:** Serves `../../web/app/dist` inside the native OS WebView (WebView2 on Windows, WebKitGTK on Linux, WKWebView on macOS) with `useHttpsScheme: true` so WebView2's `https://tauri.localhost` origin matches `bomcad-auth`'s strict CORS allowlist.
2. **Managed Local Loopback Engine:** On launch, `src-tauri/src/main.rs` reserves an ephemeral port on `127.0.0.1`, creates an owner-private workspace under `<app_data_dir>/workspace`, generates a 256-bit ephemeral loopback token, and spawns:
   ```text
   bomcad serve --host 127.0.0.1 --port <ephemeral> --workspace <app_data_dir>/workspace
   ```
   On exit, the shell sends `SIGTERM` (Unix) with a clean SQLite WAL grace period before falling back to force termination so no orphan processes remain.
3. **IPC Bridge (Zero In-App LLM/Chat Chrome):**
   - `get_local_server_info` — returns `{ origin, apiV2Base, port, workspaceDir, activeProjectDir, loopbackExchangeToken, exchangeEndpoint, ready }` so the WebView can exchange the loopback token via `POST /api/v2/auth/loopback-exchange` for an `HttpOnly; SameSite=Lax` session cookie.
   - `open_project_folder` — opens the native OS folder dialog (`tauri-plugin-dialog`) and emits `bomcad://project-folder-selected`.
   - `get_pending_deep_link` + `bomcad://deep-link` event — routes OS-level `bomcad://...` URLs cleanly into the active window.

## Development

```bash
# 1. Build the local bomcad CLI binary in the repo root (or set BOMCAD_BIN=/path/to/bomcad)
cargo build -p bomcad

# 2. Install Tauri shell dependencies and launch in dev mode (starts web/app Vite dev server automatically)
cd desktop/tauri
npm install
npm run dev
```

## Production Packaging Targets

Configured in `src-tauri/tauri.conf.json`:

- **Windows:** `nsis`, `msi`
- **Linux:** `appimage`, `deb`
- **macOS:** `dmg`, `app`

```bash
cd desktop/tauri
npm run build
```

Set `BOMCAD_BIN` during development or place the compiled `bomcad` (`bomcad.exe` on Windows) binary alongside the packaged desktop executable for standalone distribution.
