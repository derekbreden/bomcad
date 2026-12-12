import test from "node:test";
import assert from "node:assert/strict";
import worker, {
  RelayRoom,
  KIND_OPEN,
  KIND_DATA,
  KIND_CLOSE,
  KIND_PING,
  KIND_PONG,
  CLOSE_REVOKED,
  CLOSE_LAPTOP_OFFLINE,
  encodeRelayFrame,
} from "../src/index.mjs";

// Faithful in-memory mock of Cloudflare Workers WebSocketPair + Hibernation DO API.
const NativeResponse = globalThis.Response;

class MockResponse {
  constructor(body, init = {}) {
    if (init.status === 101 && init.webSocket) {
      this.status = 101;
      this.webSocket = init.webSocket;
      this.headers = new Headers(init.headers || {});
      return;
    }
    return new NativeResponse(body, init);
  }
}

class MockWebSocket {
  constructor() {
    this.readyState = 1; // OPEN
    this.peer = null;
    this.accepted = false;
    this.hibernatedOwner = null;
    this.attachment = null;
    this.messages = [];
    this.closeEvent = null;
    this.listeners = { message: [], close: [], error: [] };
  }

  accept() {
    this.accepted = true;
  }

  serializeAttachment(value) {
    this.attachment = structuredClone(value);
  }

  deserializeAttachment() {
    return this.attachment === null ? null : structuredClone(this.attachment);
  }

  addEventListener(type, fn) {
    if (this.listeners[type]) this.listeners[type].push(fn);
  }

  send(data) {
    if (this.readyState !== 1) throw new Error("WebSocket is not open");
    const peer = this.peer;
    if (!peer || peer.readyState !== 1) return;
    const delivered =
      typeof data === "string"
        ? data
        : data instanceof Uint8Array
          ? data.slice().buffer
          : data instanceof ArrayBuffer
            ? data.slice(0)
            : new Uint8Array(data.buffer, data.byteOffset, data.byteLength).slice().buffer;
    peer._receiveMessage(delivered);
  }

  close(code = 1000, reason = "") {
    if (this.readyState === 3) return;
    this.readyState = 3;
    const peer = this.peer;
    if (peer && peer.readyState !== 3) {
      peer.readyState = 3;
      peer._receiveClose(code, reason, true);
    }
  }

  _receiveMessage(data) {
    this.messages.push(data);
    if (this.hibernatedOwner) {
      this.hibernatedOwner.deliverMessage(this, data);
    }
    for (const fn of this.listeners.message) fn({ data });
  }

  _receiveClose(code, reason, wasClean) {
    this.closeEvent = { code, reason, wasClean };
    if (this.hibernatedOwner) {
      this.hibernatedOwner.deliverClose(this, code, reason, wasClean);
    }
    for (const fn of this.listeners.close) fn({ code, reason, wasClean });
  }
}

class MockWebSocketPair {
  constructor() {
    const a = new MockWebSocket();
    const b = new MockWebSocket();
    a.peer = b;
    b.peer = a;
    this[0] = a;
    this[1] = b;
  }
}

class MockDurableObjectState {
  constructor() {
    this._sockets = []; // { ws, tags: Set<string> }
    this._room = null;
  }

  attachRoom(room) {
    this._room = room;
  }

  acceptWebSocket(ws, tags = []) {
    ws.accepted = true;
    ws.hibernatedOwner = this;
    this._sockets.push({ ws, tags: new Set(tags) });
  }

  getWebSockets(tag) {
    this._sockets = this._sockets.filter((entry) => entry.ws.readyState === 1);
    if (!tag) return this._sockets.map((e) => e.ws);
    return this._sockets.filter((e) => e.tags.has(tag)).map((e) => e.ws);
  }

  deliverMessage(ws, data) {
    this._room.webSocketMessage(ws, data);
  }

  deliverClose(ws, code, reason, wasClean) {
    this._sockets = this._sockets.filter((e) => e.ws !== ws);
    this._room.webSocketClose(ws, code, reason, wasClean);
  }
}

function createHarness() {
  globalThis.WebSocketPair = MockWebSocketPair;
  globalThis.Response = MockResponse;

  const rooms = new Map();
  const env = {
    RELAY_ROOM: {
      idFromName(name) {
        return name;
      },
      get(id) {
        if (!rooms.has(id)) {
          const state = new MockDurableObjectState();
          const room = new RelayRoom(state, env);
          state.attachRoom(room);
          rooms.set(id, { state, room });
        }
        return {
          fetch: (req) => rooms.get(id).room.fetch(req),
        };
      },
    },
  };

  return {
    env,
    rooms,
    simulateHibernation(hostId) {
      const entry = rooms.get(hostId);
      assert.ok(entry, "room must exist to hibernate");
      const freshRoom = new RelayRoom(entry.state, env);
      entry.state.attachRoom(freshRoom);
      entry.room = freshRoom;
    },
  };
}

function decodeRelayFrame(buf) {
  const bytes = buf instanceof Uint8Array ? buf : new Uint8Array(buf);
  assert.ok(bytes.byteLength >= 5, "relay frame must be at least 5 bytes");
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return {
    cid: view.getUint32(0, false),
    kind: bytes[4],
    payload: bytes.subarray(5),
  };
}

function wsRequest(path, headers = {}) {
  return new Request(`https://relay.bomcad.com${path}`, {
    method: "GET",
    headers: { Upgrade: "websocket", ...headers },
  });
}

const VALID_HOST_ID = "abcDEF0123456789_-xyZW";

test("GET /v1/health returns service info with CORS and validates bad routes", async () => {
  const { env } = createHarness();

  const res = await worker.fetch(new Request("https://relay.bomcad.com/v1/health"), env);
  assert.equal(res.status, 200);
  assert.equal(res.headers.get("Access-Control-Allow-Origin"), "*");
  assert.deepEqual(await res.json(), { ok: true, service: "bomcad-relay", version: 1 });

  const opt = await worker.fetch(new Request("https://relay.bomcad.com/v1/health", { method: "OPTIONS" }), env);
  assert.equal(opt.status, 204);
  assert.equal(opt.headers.get("Access-Control-Allow-Origin"), "*");

  const badId = await worker.fetch(wsRequest("/v1/client/too_short"), env);
  assert.equal(badId.status, 400);

  const noUpgrade = await worker.fetch(new Request(`https://relay.bomcad.com/v1/client/${VALID_HOST_ID}`), env);
  assert.equal(noUpgrade.status, 426);

  const noAuth = await worker.fetch(wsRequest(`/v1/host/${VALID_HOST_ID}`), env);
  assert.equal(noAuth.status, 401);

  const notFound = await worker.fetch(new Request("https://relay.bomcad.com/unknown"), env);
  assert.equal(notFound.status, 404);
});

test("client connecting while laptop is offline receives 4004 laptop_offline", async () => {
  const { env } = createHarness();
  const res = await worker.fetch(wsRequest(`/v1/client/${VALID_HOST_ID}`), env);
  assert.equal(res.status, 101);
  assert.equal(res.webSocket.readyState, 3);
  assert.deepEqual(res.webSocket.closeEvent, {
    code: CLOSE_LAPTOP_OFFLINE,
    reason: "laptop_offline",
    wasClean: true,
  });
});

test("host rejects conflicting room auth with 403 and replaces stale same-auth host cleanly", async () => {
  const { env } = createHarness();

  const r1 = await worker.fetch(
    wsRequest(`/v1/host/${VALID_HOST_ID}`, { Authorization: "Bearer secret_room_token_A" }),
    env,
  );
  assert.equal(r1.status, 101);
  const host1 = r1.webSocket;
  assert.equal(host1.readyState, 1);

  // Conflicting auth must be rejected with 403 while host1 stays connected.
  const rWrong = await worker.fetch(
    wsRequest(`/v1/host/${VALID_HOST_ID}`, { Authorization: "Bearer wrong_token_B" }),
    env,
  );
  assert.equal(rWrong.status, 403);
  assert.equal(host1.readyState, 1);

  // Same auth via query param replaces stale host cleanly.
  const r2 = await worker.fetch(
    wsRequest(`/v1/host/${VALID_HOST_ID}?auth=secret_room_token_A`),
    env,
  );
  assert.equal(r2.status, 101);
  const host2 = r2.webSocket;
  assert.equal(host2.readyState, 1);
  assert.equal(host1.readyState, 3);
  assert.deepEqual(host1.closeEvent, { code: 1000, reason: "replaced", wasClean: true });

  // New client connects to host2 without interference.
  const rc = await worker.fetch(wsRequest(`/v1/client/${VALID_HOST_ID}`), env);
  assert.equal(rc.status, 101);
  assert.equal(rc.webSocket.readyState, 1);
  assert.equal(host2.messages.length, 1);
  const openFrame = decodeRelayFrame(host2.messages[0]);
  assert.equal(openFrame.kind, KIND_OPEN);
  assert.ok(openFrame.cid > 0);
});

test("full binary multiplexing between two concurrent clients and host", async () => {
  const { env } = createHarness();

  const hostRes = await worker.fetch(
    wsRequest(`/v1/host/${VALID_HOST_ID}`, { Authorization: "Bearer auth_token_1" }),
    env,
  );
  const host = hostRes.webSocket;

  const c1Res = await worker.fetch(wsRequest(`/v1/client/${VALID_HOST_ID}`), env);
  const c2Res = await worker.fetch(wsRequest(`/v1/client/${VALID_HOST_ID}`), env);
  const c1 = c1Res.webSocket;
  const c2 = c2Res.webSocket;

  assert.equal(host.messages.length, 2);
  const open1 = decodeRelayFrame(host.messages[0]);
  const open2 = decodeRelayFrame(host.messages[1]);
  assert.equal(open1.kind, KIND_OPEN);
  assert.equal(open2.kind, KIND_OPEN);
  assert.notEqual(open1.cid, open2.cid);
  assert.ok(open1.cid > 0 && open2.cid > 0);

  // Both clients send distinct binary payloads.
  const p1 = new Uint8Array([1, 2, 3, 4]);
  const p2 = new Uint8Array([9, 8, 7, 6, 5]);
  c1.send(p1);
  c2.send(p2);

  assert.equal(host.messages.length, 4);
  const data1 = decodeRelayFrame(host.messages[2]);
  const data2 = decodeRelayFrame(host.messages[3]);
  assert.equal(data1.cid, open1.cid);
  assert.equal(data1.kind, KIND_DATA);
  assert.deepEqual(data1.payload, p1);
  assert.equal(data2.cid, open2.cid);
  assert.equal(data2.kind, KIND_DATA);
  assert.deepEqual(data2.payload, p2);

  // Host replies to each client independently.
  const reply1 = new Uint8Array([0xaa, 0xbb]);
  const reply2 = new Uint8Array([0xcc, 0xdd, 0xee]);
  host.send(encodeRelayFrame(open2.cid, KIND_DATA, reply2));
  host.send(encodeRelayFrame(open1.cid, KIND_DATA, reply1));

  assert.equal(c1.messages.length, 1);
  assert.equal(c2.messages.length, 1);
  assert.deepEqual(new Uint8Array(c1.messages[0]), reply1);
  assert.deepEqual(new Uint8Array(c2.messages[0]), reply2);

  // Client 1 closes -> host receives CLOSE for cid1, client 2 unaffected.
  c1.close(1000, "bye");
  assert.equal(host.messages.length, 5);
  const close1 = decodeRelayFrame(host.messages[4]);
  assert.equal(close1.cid, open1.cid);
  assert.equal(close1.kind, KIND_CLOSE);
  assert.equal(c2.readyState, 1);
});

test("PING replies with PONG echoing optional payload on cid 0", async () => {
  const { env } = createHarness();
  const host = (await worker.fetch(
    wsRequest(`/v1/host/${VALID_HOST_ID}`, { Authorization: "Bearer auth_ping" }),
    env,
  )).webSocket;

  const pingPayload = new Uint8Array([0xde, 0xad, 0xbe, 0xef]);
  host.send(encodeRelayFrame(0, KIND_PING, pingPayload));

  assert.equal(host.messages.length, 1);
  const pong = decodeRelayFrame(host.messages[0]);
  assert.equal(pong.cid, 0);
  assert.equal(pong.kind, KIND_PONG);
  assert.deepEqual(pong.payload, pingPayload);
});

test("host kicking client via 0x03 with close code 4001 closes client without echo", async () => {
  const { env } = createHarness();
  const host = (await worker.fetch(
    wsRequest(`/v1/host/${VALID_HOST_ID}`, { Authorization: "Bearer auth_kick" }),
    env,
  )).webSocket;
  const client = (await worker.fetch(wsRequest(`/v1/client/${VALID_HOST_ID}`), env)).webSocket;
  const { cid } = decodeRelayFrame(host.messages[0]);

  const codePayload = new Uint8Array(2);
  new DataView(codePayload.buffer).setUint16(0, CLOSE_REVOKED, false);
  host.send(encodeRelayFrame(cid, KIND_CLOSE, codePayload));

  assert.equal(client.readyState, 3);
  assert.deepEqual(client.closeEvent, { code: CLOSE_REVOKED, reason: "revoked", wasClean: true });
  // Host should not receive a redundant CLOSE echo back.
  assert.equal(host.messages.length, 1);
});

test("host disconnect kicks all connected clients with 4004 laptop_offline", async () => {
  const { env } = createHarness();
  const host = (await worker.fetch(
    wsRequest(`/v1/host/${VALID_HOST_ID}`, { Authorization: "Bearer auth_drop" }),
    env,
  )).webSocket;
  const c1 = (await worker.fetch(wsRequest(`/v1/client/${VALID_HOST_ID}`), env)).webSocket;
  const c2 = (await worker.fetch(wsRequest(`/v1/client/${VALID_HOST_ID}`), env)).webSocket;

  host.close(1001, "going_away");

  assert.equal(c1.readyState, 3);
  assert.equal(c2.readyState, 3);
  assert.deepEqual(c1.closeEvent, { code: CLOSE_LAPTOP_OFFLINE, reason: "laptop_offline", wasClean: true });
  assert.deepEqual(c2.closeEvent, { code: CLOSE_LAPTOP_OFFLINE, reason: "laptop_offline", wasClean: true });
});

test("enforces 1 MiB client message size limit and binary-only client frames", async () => {
  const { env } = createHarness();
  const host = (await worker.fetch(
    wsRequest(`/v1/host/${VALID_HOST_ID}`, { Authorization: "Bearer auth_limits" }),
    env,
  )).webSocket;

  const c1 = (await worker.fetch(wsRequest(`/v1/client/${VALID_HOST_ID}`), env)).webSocket;
  const { cid: cid1 } = decodeRelayFrame(host.messages[0]);
  c1.send(new Uint8Array(1024 * 1024 + 1));
  assert.equal(c1.readyState, 3);
  assert.equal(c1.closeEvent.code, 1009);
  const closeMsg = decodeRelayFrame(host.messages[1]);
  assert.equal(closeMsg.cid, cid1);
  assert.equal(closeMsg.kind, KIND_CLOSE);

  const c2 = (await worker.fetch(wsRequest(`/v1/client/${VALID_HOST_ID}`), env)).webSocket;
  const { cid: cid2 } = decodeRelayFrame(host.messages[2]);
  c2.send("not binary");
  assert.equal(c2.readyState, 3);
  assert.equal(c2.closeEvent.code, 1003);
  const closeMsg2 = decodeRelayFrame(host.messages[3]);
  assert.equal(closeMsg2.cid, cid2);
  assert.equal(closeMsg2.kind, KIND_CLOSE);
});

test("survives Durable Object hibernation without cid collisions or state loss", async () => {
  const harness = createHarness();
  const host = (await worker.fetch(
    wsRequest(`/v1/host/${VALID_HOST_ID}`, { Authorization: "Bearer auth_hib" }),
    harness.env,
  )).webSocket;
  const c1 = (await worker.fetch(wsRequest(`/v1/client/${VALID_HOST_ID}`), harness.env)).webSocket;
  const cid1 = decodeRelayFrame(host.messages[0]).cid;

  // Simulate DO eviction + wake from hibernation.
  harness.simulateHibernation(VALID_HOST_ID);

  // Connecting a second client must not collide with cid1.
  const c2 = (await worker.fetch(wsRequest(`/v1/client/${VALID_HOST_ID}`), harness.env)).webSocket;
  const cid2 = decodeRelayFrame(host.messages[1]).cid;
  assert.notEqual(cid1, cid2);

  // Existing c1 and new c2 still route cleanly.
  c1.send(new Uint8Array([42]));
  assert.equal(decodeRelayFrame(host.messages[2]).cid, cid1);
  host.send(encodeRelayFrame(cid2, KIND_DATA, new Uint8Array([99])));
  assert.deepEqual(new Uint8Array(c2.messages[0]), new Uint8Array([99]));
});
