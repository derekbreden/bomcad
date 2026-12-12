# bomcad blind relay (`relay.bomcad.com`)

A zero-dependency Cloudflare Worker + Durable Object (`RelayRoom`) that matches a Mac running bomcad with its paired phones or tablets by opaque room ID and forwards end-to-end encrypted binary frames.

## Architecture

- **Zero knowledge**: All handshake, pairing, auth, asset, and RPC traffic is end-to-end encrypted (P-256 ECDH + HKDF-SHA256 + AES-256-GCM) between the browser and the Mac. The relay only sees opaque bytes and connection IDs.
- **Zero persistent storage**: `RelayRoom` keeps active WebSockets in memory / hibernation attachments only. It never writes to Durable Object storage, KV, D1, or R2.
- **Single room per host**: Each `<host_id>` routes to one `RelayRoom` instance.
  - `GET /v1/health` returns `{"ok":true,"service":"bomcad-relay","version":1}` with CORS headers.
  - `WS /v1/host/<host_id>` authenticates the Mac via `Authorization: Bearer <room_auth>` (or `?auth=<room_auth>`), rejects conflicting auth tokens with `403`, replaces stale same-auth connections cleanly, and multiplexes clients with 5-byte binary frames `[cid: u32 BE][kind: u8][payload]`.
  - `WS /v1/client/<host_id>` assigns a non-zero `cid`, bridges raw binary frames with the host, enforces a 1 MiB frame ceiling, and closes immediately with `4004` (`laptop_offline`) when the Mac is offline.

## Deploy to Cloudflare

1. Authenticate Wrangler with your Cloudflare account:

   ```sh
   npx wrangler login
   ```

2. Once `bomcad.com` DNS is active on Cloudflare, uncomment the `routes` block in `wrangler.toml`:

   ```toml
   routes = [
     { pattern = "relay.bomcad.com", custom_domain = true }
   ]
   ```

3. Deploy from this directory:

   ```sh
   cd relay/cloudflare
   npx wrangler deploy
   ```

4. Verify:

   ```sh
   curl https://relay.bomcad.com/v1/health
   # {"ok":true,"service":"bomcad-relay","version":1}
   ```

## Self-hosting a custom relay

Deploy this exact worker to your own `*.workers.dev` subdomain or custom domain and point bomcad at it as a custom relay URL (`wss://your-relay.example.com`). Pairing links include `&r=<encoded_relay_url>` automatically when using a non-default relay.

## Tests

Run the local unit test suite with Node 22+ (no `npm install` needed):

```sh
node --test relay/cloudflare/test/*.test.mjs
```
