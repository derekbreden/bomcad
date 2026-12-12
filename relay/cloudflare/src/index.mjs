// Bomcad Remote Access — Blind WebSocket Relay (Cloudflare Worker + Durable Object)
//
// Matches hosts and clients by opaque host_id and multiplexes opaque binary frames.
// Holds zero decryption keys, zero pairing tokens, and zero persistent storage.

const HOST_ID_RE = /^[A-Za-z0-9_-]{16,64}$/;
const MAX_AUTH_LEN = 256;
const MAX_MESSAGE_BYTES = 1024 * 1024; // 1 MiB
const HEADER_LEN = 5;

export const KIND_OPEN = 0x01;
export const KIND_DATA = 0x02;
export const KIND_CLOSE = 0x03;
export const KIND_PING = 0x04;
export const KIND_PONG = 0x05;

export const CLOSE_REVOKED = 4001;
export const CLOSE_LAPTOP_OFFLINE = 4004;

const CORS_HEADERS = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "GET, OPTIONS",
  "Access-Control-Allow-Headers": "Authorization, Content-Type",
};

const textEncoder = new TextEncoder();

function jsonResponse(body, status = 200, extraHeaders = {}) {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      "Cache-Control": "no-store",
      ...CORS_HEADERS,
      ...extraHeaders,
    },
  });
}

function constantTimeEqual(a, b) {
  const aBytes = textEncoder.encode(a);
  const bBytes = textEncoder.encode(b);
  const len = Math.max(aBytes.length, bBytes.length);
  let diff = aBytes.length ^ bBytes.length;
  for (let i = 0; i < len; i++) {
    diff |= (aBytes[i] ?? 0) ^ (bBytes[i] ?? 0);
  }
  return diff === 0;
}

function extractRoomAuth(request, url) {
  const header = request.headers.get("Authorization");
  if (header) {
    const match = header.match(/^Bearer\s+(\S+)$/i);
    if (match && match[1]) return match[1];
  }
  const query = url.searchParams.get("auth");
  if (query && query.trim().length > 0) return query.trim();
  return null;
}

function toUint8Array(message) {
  if (message instanceof Uint8Array) return message;
  if (message instanceof ArrayBuffer) return new Uint8Array(message);
  if (ArrayBuffer.isView(message)) {
    return new Uint8Array(message.buffer, message.byteOffset, message.byteLength);
  }
  return null;
}

export function encodeRelayFrame(cid, kind, payload = null) {
  const payloadLen = payload ? payload.byteLength : 0;
  const out = new Uint8Array(HEADER_LEN + payloadLen);
  const view = new DataView(out.buffer);
  view.setUint32(0, cid >>> 0, false);
  out[4] = kind & 0xff;
  if (payloadLen > 0) out.set(payload, HEADER_LEN);
  return out;
}

const VALID_STANDARD_CLOSE_CODES = new Set([1000, 1001, 1002, 1003, 1007, 1008, 1009, 1010, 1011]);

function normalizeCloseCode(code) {
  if (VALID_STANDARD_CLOSE_CODES.has(code) || (code >= 3000 && code <= 4999)) return code;
  return 1000;
}

function safeClose(ws, code = 1000, reason = "") {
  try {
    ws.close(normalizeCloseCode(code), reason);
  } catch {
    // Socket may already be closed.
  }
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);

    if (request.method === "OPTIONS") {
      return new Response(null, { status: 204, headers: CORS_HEADERS });
    }

    if (url.pathname === "/v1/health") {
      if (request.method !== "GET" && request.method !== "HEAD") {
        return jsonResponse({ ok: false, error: "method_not_allowed" }, 405);
      }
      if (request.method === "HEAD") {
        return new Response(null, {
          status: 200,
          headers: {
            "Content-Type": "application/json; charset=utf-8",
            "Cache-Control": "no-store",
            ...CORS_HEADERS,
          },
        });
      }
      return jsonResponse({ ok: true, service: "bomcad-relay", version: 1 }, 200);
    }

    const match = url.pathname.match(/^\/v1\/(host|client)\/([^/]+)$/);
    if (!match) {
      return jsonResponse({ ok: false, error: "not_found" }, 404);
    }

    const [, role, hostId] = match;
    if (!HOST_ID_RE.test(hostId)) {
      return jsonResponse({ ok: false, error: "invalid_host_id" }, 400);
    }

    const upgrade = request.headers.get("Upgrade");
    if (!upgrade || upgrade.toLowerCase() !== "websocket") {
      return jsonResponse({ ok: false, error: "upgrade_required" }, 426);
    }

    if (role === "host") {
      const auth = extractRoomAuth(request, url);
      if (!auth || auth.length > MAX_AUTH_LEN) {
        return jsonResponse({ ok: false, error: "missing_auth" }, 401);
      }
    }

    const roomId = env.RELAY_ROOM.idFromName(hostId);
    const stub = env.RELAY_ROOM.get(roomId);
    return stub.fetch(request);
  },
};

export class RelayRoom {
  constructor(state, env) {
    this.state = state;
    this.env = env;
    this.nextCid = 1;
    this.replacedHosts = new WeakSet();
    this.closedClients = new WeakSet();
  }

  _readAttachment(ws) {
    try {
      return ws.deserializeAttachment() || null;
    } catch {
      return null;
    }
  }

  _writeAttachment(ws, data) {
    try {
      ws.serializeAttachment(data);
    } catch {
      // Ignore if socket is already closing.
    }
  }

  _isSocketOpen(ws) {
    return ws.readyState === undefined || ws.readyState === 1;
  }

  _getActiveHost() {
    const hosts = this.state.getWebSockets("host");
    for (let i = hosts.length - 1; i >= 0; i--) {
      const ws = hosts[i];
      if (this.replacedHosts.has(ws) || !this._isSocketOpen(ws)) continue;
      const att = this._readAttachment(ws);
      if (!att || att.role !== "host" || att.replaced) continue;
      return { ws, auth: att.auth };
    }
    return null;
  }

  _getAllClients() {
    const clients = this.state.getWebSockets("client");
    return clients.filter((ws) => !this.closedClients.has(ws) && this._isSocketOpen(ws));
  }

  _getClientByCid(cid) {
    const tagged = this.state.getWebSockets(`cid:${cid}`);
    for (const ws of tagged) {
      if (this.closedClients.has(ws) || !this._isSocketOpen(ws)) continue;
      const att = this._readAttachment(ws);
      if (att && att.role === "client" && !att.closedByHost && att.cid === cid) {
        return ws;
      }
    }
    return null;
  }

  _allocateCid() {
    const used = new Set();
    for (const ws of this.state.getWebSockets("client")) {
      const att = this._readAttachment(ws);
      if (att && typeof att.cid === "number") used.add(att.cid);
    }
    let cid = this.nextCid >>> 0;
    if (cid === 0) cid = 1;
    while (cid === 0 || used.has(cid)) {
      cid = (cid + 1) >>> 0;
      if (cid === 0) cid = 1;
    }
    this.nextCid = cid === 0xffffffff ? 1 : cid + 1;
    return cid;
  }

  _markClientClosed(ws) {
    this.closedClients.add(ws);
    const att = this._readAttachment(ws);
    if (att) {
      this._writeAttachment(ws, { ...att, closedByHost: true });
    }
  }

  _markHostReplaced(ws) {
    this.replacedHosts.add(ws);
    const att = this._readAttachment(ws);
    if (att) {
      this._writeAttachment(ws, { ...att, replaced: true });
    }
  }

  _kickAllClients(code = CLOSE_LAPTOP_OFFLINE, reason = "laptop_offline") {
    for (const clientWs of this._getAllClients()) {
      this._markClientClosed(clientWs);
      safeClose(clientWs, code, reason);
    }
  }

  _sendToHost(hostWs, frame) {
    try {
      hostWs.send(frame);
      return true;
    } catch {
      this._markHostReplaced(hostWs);
      safeClose(hostWs, 1011, "host_send_failed");
      this._kickAllClients(CLOSE_LAPTOP_OFFLINE, "laptop_offline");
      return false;
    }
  }

  async fetch(request) {
    const url = new URL(request.url);
    const match = url.pathname.match(/^\/v1\/(host|client)\/([^/]+)$/);
    if (!match) {
      return jsonResponse({ ok: false, error: "not_found" }, 404);
    }

    const [, role] = match;
    const upgrade = request.headers.get("Upgrade");
    if (!upgrade || upgrade.toLowerCase() !== "websocket") {
      return jsonResponse({ ok: false, error: "upgrade_required" }, 426);
    }

    if (role === "host") {
      return this._handleHostConnect(request, url);
    }
    return this._handleClientConnect();
  }

  _handleHostConnect(request, url) {
    const auth = extractRoomAuth(request, url);
    if (!auth || auth.length > MAX_AUTH_LEN) {
      return jsonResponse({ ok: false, error: "missing_auth" }, 401);
    }

    const existing = this._getActiveHost();
    if (existing) {
      if (!constantTimeEqual(existing.auth, auth)) {
        return jsonResponse({ ok: false, error: "forbidden" }, 403);
      }
      // Replace stale host socket cleanly and drop orphaned client sessions so they re-handshake.
      this._markHostReplaced(existing.ws);
      this._kickAllClients(CLOSE_LAPTOP_OFFLINE, "laptop_offline");
      safeClose(existing.ws, 1000, "replaced");
    }

    const pair = new WebSocketPair();
    const client = pair[0];
    const server = pair[1];

    this.state.acceptWebSocket(server, ["host"]);
    this._writeAttachment(server, { role: "host", auth, replaced: false });

    return new Response(null, { status: 101, webSocket: client });
  }

  _handleClientConnect() {
    const pair = new WebSocketPair();
    const client = pair[0];
    const server = pair[1];

    const host = this._getActiveHost();
    if (!host) {
      server.accept();
      safeClose(server, CLOSE_LAPTOP_OFFLINE, "laptop_offline");
      return new Response(null, { status: 101, webSocket: client });
    }

    const cid = this._allocateCid();
    this.state.acceptWebSocket(server, ["client", `cid:${cid}`]);
    this._writeAttachment(server, { role: "client", cid, closedByHost: false });

    const sent = this._sendToHost(host.ws, encodeRelayFrame(cid, KIND_OPEN));
    if (!sent) {
      this._markClientClosed(server);
      safeClose(server, CLOSE_LAPTOP_OFFLINE, "laptop_offline");
    }

    return new Response(null, { status: 101, webSocket: client });
  }

  webSocketMessage(ws, message) {
    const att = this._readAttachment(ws);
    if (!att) return;

    if (att.role === "host") {
      if (att.replaced || this.replacedHosts.has(ws)) return;
      this._handleHostMessage(ws, message);
      return;
    }

    if (att.role === "client") {
      if (att.closedByHost || this.closedClients.has(ws)) return;
      this._handleClientMessage(ws, att.cid, message);
    }
  }

  _handleHostMessage(hostWs, message) {
    const bytes = toUint8Array(message);
    if (!bytes || bytes.byteLength < HEADER_LEN) return;

    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const cid = view.getUint32(0, false);
    const kind = bytes[4];
    const payload = bytes.subarray(HEADER_LEN);

    switch (kind) {
      case KIND_PING: {
        const pongPayload = payload.byteLength <= MAX_MESSAGE_BYTES ? payload : null;
        this._sendToHost(hostWs, encodeRelayFrame(0, KIND_PONG, pongPayload));
        break;
      }
      case KIND_PONG: {
        break;
      }
      case KIND_DATA: {
        if (payload.byteLength > MAX_MESSAGE_BYTES) return;
        const clientWs = this._getClientByCid(cid);
        if (!clientWs) return;
        try {
          clientWs.send(payload.slice());
        } catch {
          this._markClientClosed(clientWs);
          safeClose(clientWs, 1011, "client_send_failed");
          this._sendToHost(hostWs, encodeRelayFrame(cid, KIND_CLOSE));
        }
        break;
      }
      case KIND_CLOSE: {
        const clientWs = this._getClientByCid(cid);
        if (!clientWs) return;
        let code = 1000;
        if (payload.byteLength >= 2) {
          const pv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
          code = normalizeCloseCode(pv.getUint16(0, false));
        }
        const reason = code === CLOSE_REVOKED ? "revoked" : "";
        this._markClientClosed(clientWs);
        safeClose(clientWs, code, reason);
        break;
      }
      default:
        break;
    }
  }

  _handleClientMessage(clientWs, cid, message) {
    const bytes = toUint8Array(message);
    if (!bytes) {
      this._closeClientAndNotifyHost(clientWs, cid, 1003, "binary_required");
      return;
    }
    if (bytes.byteLength > MAX_MESSAGE_BYTES) {
      this._closeClientAndNotifyHost(clientWs, cid, 1009, "message_too_big");
      return;
    }
    const host = this._getActiveHost();
    if (!host) {
      this._markClientClosed(clientWs);
      safeClose(clientWs, CLOSE_LAPTOP_OFFLINE, "laptop_offline");
      return;
    }
    this._sendToHost(host.ws, encodeRelayFrame(cid, KIND_DATA, bytes));
  }

  _closeClientAndNotifyHost(clientWs, cid, code, reason) {
    this._markClientClosed(clientWs);
    safeClose(clientWs, code, reason);
    const host = this._getActiveHost();
    if (host) {
      this._sendToHost(host.ws, encodeRelayFrame(cid, KIND_CLOSE));
    }
  }

  webSocketClose(ws) {
    this._handleSocketEnd(ws);
  }

  webSocketError(ws) {
    this._handleSocketEnd(ws);
  }

  _handleSocketEnd(ws) {
    const att = this._readAttachment(ws);
    if (!att) return;

    if (att.role === "host") {
      if (att.replaced || this.replacedHosts.has(ws)) return;
      this._markHostReplaced(ws);
      this._kickAllClients(CLOSE_LAPTOP_OFFLINE, "laptop_offline");
      return;
    }

    if (att.role === "client") {
      if (att.closedByHost || this.closedClients.has(ws)) return;
      this._markClientClosed(ws);
      const host = this._getActiveHost();
      if (host) {
        this._sendToHost(host.ws, encodeRelayFrame(att.cid, KIND_CLOSE));
      }
    }
  }
}
