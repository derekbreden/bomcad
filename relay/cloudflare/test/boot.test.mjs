import test from "node:test";
import assert from "node:assert/strict";
import { gzipSync } from "node:zlib";
import {
  b64uEncode,
  b64uDecode,
  makeAad,
  makeNonce,
  importP256PublicKey,
  ecdhSharedSecret,
  deriveSessionKeys,
  EncryptedChannel,
} from "../../../docs/remote/crypto.mjs";
import { parsePairingInput, detectDeviceInfo, BomcadTunnel } from "../../../docs/remote/boot.mjs";

const enc = new TextEncoder();
const dec = new TextDecoder();

class MemoryStorage {
  constructor() {
    this.map = new Map();
  }
  getItem(k) {
    return this.map.has(k) ? this.map.get(k) : null;
  }
  setItem(k, v) {
    this.map.set(k, String(v));
  }
  removeItem(k) {
    this.map.delete(k);
  }
}

async function createMockHostIdentity() {
  const kp = await crypto.subtle.generateKey(
    { name: "ECDH", namedCurve: "P-256" },
    false,
    ["deriveBits"],
  );
  const pubRaw = new Uint8Array(await crypto.subtle.exportKey("raw", kp.publicKey));
  return { kp, pubRaw, pubB64u: b64uEncode(pubRaw) };
}

function installMockBrowserGlobals(wsHandler) {
  const storage = new MemoryStorage();
  globalThis.localStorage = storage;

  class FakeWebSocket {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;

    constructor(url) {
      this.url = url;
      this.binaryType = "blob";
      this.readyState = FakeWebSocket.CONNECTING;
      this.onopen = null;
      this.onmessage = null;
      this.onclose = null;
      this.onerror = null;
      this._peer = wsHandler(this);
      queueMicrotask(() => {
        if (this.readyState !== FakeWebSocket.CONNECTING) return;
        this.readyState = FakeWebSocket.OPEN;
        this.onopen?.({});
        this._peer.onOpen?.();
      });
    }

    send(data) {
      if (this.readyState !== FakeWebSocket.OPEN) throw new Error("Socket not open");
      const bytes =
        data instanceof Uint8Array
          ? data.slice()
          : data instanceof ArrayBuffer
            ? new Uint8Array(data.slice(0))
            : enc.encode(String(data));
      queueMicrotask(() => this._peer.onClientMessage?.(bytes));
    }

    close(code = 1000, reason = "") {
      if (this.readyState === FakeWebSocket.CLOSED) return;
      this.readyState = FakeWebSocket.CLOSED;
      this._peer.onClientClose?.(code, reason);
    }

    _deliverFromServer(bytes) {
      if (this.readyState !== FakeWebSocket.OPEN) return;
      this.onmessage?.({ data: bytes.slice().buffer });
    }

    _closeFromServer(code, reason = "") {
      if (this.readyState === FakeWebSocket.CLOSED) return;
      this.readyState = FakeWebSocket.CLOSED;
      this.onclose?.({ code, reason, wasClean: true });
    }
  }

  globalThis.WebSocket = FakeWebSocket;
  return { storage };
}

test("parsePairingInput validates fragment, full URL, custom relay, and rejects malformed inputs", async () => {
  const host = await createMockHostIdentity();
  const hostId = "aB3dE6gH9jK2mN5pQ8sT1v";
  const secret = "bcr_p_1234567890abcdef1234567890abcdef";

  const fullUrl = `https://bomcad.com/remote/#h=${hostId}&pk=${host.pubB64u}&p=${secret}`;
  const parsed1 = parsePairingInput(fullUrl);
  assert.deepEqual(parsed1, {
    hostId,
    hostPk: host.pubB64u,
    secret,
    relayUrl: "wss://relay.bomcad.com",
  });

  const withRelay = `#h=${hostId}&pk=${host.pubB64u}&p=${secret}&r=${encodeURIComponent("ws://127.0.0.1:8787/")}`;
  const parsed2 = parsePairingInput(withRelay);
  assert.equal(parsed2.relayUrl, "ws://127.0.0.1:8787");

  assert.throws(() => parsePairingInput(""));
  assert.throws(() => parsePairingInput(`#h=short&pk=${host.pubB64u}&p=${secret}`));
  assert.throws(() => parsePairingInput(`#h=${hostId}&pk=notAKey&p=${secret}`));
  assert.throws(() => parsePairingInput(`#h=${hostId}&pk=${host.pubB64u}&p=bad_secret`));
  assert.throws(() => parsePairingInput(`#h=${hostId}&pk=${host.pubB64u}&p=${secret}&r=https://evil.test`));
});

test("detectDeviceInfo classifies platform and browser cleanly", () => {
  const info = detectDeviceInfo();
  assert.equal(typeof info.platform, "string");
  assert.equal(typeof info.browser, "string");
  assert.equal(typeof info.isIOS, "boolean");
});

test("BomcadTunnel pairs, multiplexes concurrent RPCs + gzipped chunked assets, and handles session.revoked", async () => {
  const host = await createMockHostIdentity();
  const hostId = "aB3dE6gH9jK2mN5pQ8sT1v";
  const secret = "bcr_p_1234567890abcdef1234567890abcdef";
  const bigCssText = "body { color: #007670; }\n".repeat(400);
  const bigCssGzip = new Uint8Array(gzipSync(Buffer.from(bigCssText, "utf8")));

  let activeServerSend = null;
  let activeServerChannel = null;
  let activeWs = null;

  const { storage } = installMockBrowserGlobals((ws) => {
    activeWs = ws;
    let channel = null;
    let recvChain = Promise.resolve();
    let sendChain = Promise.resolve();

    const sendPlain = (plaintext) => {
      sendChain = sendChain.then(async () => {
        const wire = await channel.encrypt(plaintext);
        ws._deliverFromServer(wire);
      });
      return sendChain;
    };

    const sendJson = (obj) => {
      const jb = enc.encode(JSON.stringify(obj));
      const pt = new Uint8Array(1 + jb.byteLength);
      pt[0] = 0x01;
      pt.set(jb, 1);
      return sendPlain(pt);
    };

    const sendChunk = (reqId, flags, chunk) => {
      const pt = new Uint8Array(6 + chunk.byteLength);
      pt[0] = 0x02;
      new DataView(pt.buffer).setUint32(1, reqId, false);
      pt[5] = flags;
      pt.set(chunk, 6);
      return sendPlain(pt);
    };

    activeServerSend = sendJson;

    return {
      onClientMessage(bytes) {
        recvChain = recvChain.then(async () => {
          if (!channel) {
            const hello = JSON.parse(dec.decode(bytes));
            const cEphPk = b64uDecode(hello.cpk);
            const cNonce = b64uDecode(hello.cn);
            const sEphKp = await crypto.subtle.generateKey(
              { name: "ECDH", namedCurve: "P-256" },
              false,
              ["deriveBits"],
            );
            const sEphPk = new Uint8Array(await crypto.subtle.exportKey("raw", sEphKp.publicKey));
            const sNonce = new Uint8Array(16);
            crypto.getRandomValues(sNonce);

            const cEphKey = await importP256PublicKey(cEphPk);
            const ssEph = await ecdhSharedSecret(sEphKp.privateKey, cEphKey);
            const ssId = await ecdhSharedSecret(host.kp.privateKey, cEphKey);
            const { c2sKey, s2cKey } = await deriveSessionKeys({
              ssEph,
              ssId,
              hostId,
              hostPk: host.pubRaw,
              cEphPk,
              sEphPk,
              cNonce,
              sNonce,
            });
            const proof = new Uint8Array(
              await crypto.subtle.encrypt(
                { name: "AES-GCM", iv: makeNonce(0n), additionalData: makeAad(0n), tagLength: 128 },
                s2cKey,
                enc.encode("bomcad-host-ok"),
              ),
            );
            channel = new EncryptedChannel({
              sendKey: s2cKey,
              recvKey: c2sKey,
              sendSeq: 1n,
              recvSeq: 0n,
            });
            activeServerChannel = channel;
            ws._deliverFromServer(
              enc.encode(
                JSON.stringify({
                  t: "hello_ack",
                  v: 1,
                  spk: b64uEncode(sEphPk),
                  sn: b64uEncode(sNonce),
                  proof: b64uEncode(proof),
                }),
              ),
            );
            return;
          }

          const pt = await channel.decrypt(bytes);
          assert.equal(pt[0], 0x01);
          const req = JSON.parse(dec.decode(pt.subarray(1)));

          if (req.op === "auth.pair") {
            assert.equal(req.secret, secret);
            await sendJson({
              id: req.id,
              ok: true,
              result: {
                device_id: "dev_123",
                device_token: "bcr_d_tokentest",
                prefix: "bcr_d_toke",
                label: "Test Device",
                host_name: "Derek's MacBook Air",
                app_version: "0.2.0",
              },
            });
          } else if (req.op === "api.call") {
            await sendJson({
              id: req.id,
              ok: true,
              result: { echo: req.method, params: req.params },
            });
          } else if (req.op === "asset.get") {
            if (req.path === "/app/remote.css") {
              await sendJson({
                id: req.id,
                ok: true,
                stream: true,
                content_type: "text/css",
                encoding: "gzip",
                size: bigCssGzip.byteLength,
                etag: "etag-css",
              });
              // Split into two chunks to verify reassembly + gunzip.
              const mid = Math.floor(bigCssGzip.byteLength / 2);
              await sendChunk(req.id, 0, bigCssGzip.subarray(0, mid));
              await sendChunk(req.id, 1, bigCssGzip.subarray(mid));
            } else {
              // Empty payload edge case (1 final chunk with 0 bytes).
              await sendJson({
                id: req.id,
                ok: true,
                stream: true,
                content_type: "application/octet-stream",
                encoding: "identity",
                size: 0,
                etag: "etag-empty",
              });
              await sendChunk(req.id, 1, new Uint8Array(0));
            }
          }
        });
      },
    };
  });

  let authDoneResolve;
  const authDone = new Promise((r) => {
    authDoneResolve = r;
  });
  let revokedReason = null;
  let revokedResolve;
  const revokedDone = new Promise((r) => {
    revokedResolve = r;
  });

  const tunnel = new BomcadTunnel({
    async onAuthenticated(saved) {
      authDoneResolve(saved);
    },
    onRevoked(reason) {
      revokedReason = reason;
      revokedResolve(reason);
    },
  });

  tunnel.startPairing({
    hostId,
    hostPk: host.pubB64u,
    secret,
    relayUrl: "wss://relay.bomcad.com",
  });

  const saved = await authDone;
  assert.equal(saved.deviceId, "dev_123");
  assert.equal(saved.hostName, "Derek's MacBook Air");
  assert.ok(storage.getItem("bomcad.remote.session.v1"));
  assert.ok(!storage.getItem("bomcad.remote.session.v1").includes(secret));

  // Fire concurrent RPC + gzipped asset + empty asset to verify strict send/recv ordering!
  const [rpc1, cssAsset, emptyAsset, rpc2] = await Promise.all([
    tunnel.call("projects.list"),
    tunnel.getAsset("/app/remote.css"),
    tunnel.getAsset("/app/empty.bin"),
    tunnel.call("parts.list", { project: "p1" }),
  ]);

  assert.deepEqual(rpc1, { echo: "projects.list", params: {} });
  assert.deepEqual(rpc2, { echo: "parts.list", params: { project: "p1" } });
  assert.equal(cssAsset.contentType, "text/css");
  assert.equal(cssAsset.etag, "etag-css");
  assert.equal(dec.decode(cssAsset.bytes), bigCssText);
  assert.equal(emptyAsset.bytes.byteLength, 0);

  // Server pushes session.revoked -> must immediately wipe localStorage and fire onRevoked.
  await activeServerSend({ event: "session.revoked", reason: "Revoked in test" });
  await revokedDone;
  assert.equal(revokedReason, "Revoked in test");
  assert.equal(storage.getItem("bomcad.remote.session.v1"), null);
  assert.ok(activeServerChannel);
  assert.equal(activeWs.readyState, 3);
});
