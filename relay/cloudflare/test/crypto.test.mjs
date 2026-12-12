import test from "node:test";
import assert from "node:assert/strict";
import {
  b64uEncode,
  b64uDecode,
  makeAad,
  makeNonce,
  importP256PublicKey,
  ecdhSharedSecret,
  deriveSessionKeys,
  encryptFrame,
  decryptFrame,
  EncryptedChannel,
  performClientHandshake,
} from "../../../docs/remote/crypto.mjs";

const enc = new TextEncoder();
const dec = new TextDecoder();

async function generateHostIdentity() {
  const kp = await crypto.subtle.generateKey(
    { name: "ECDH", namedCurve: "P-256" },
    false,
    ["deriveBits"],
  );
  const pubRaw = new Uint8Array(await crypto.subtle.exportKey("raw", kp.publicKey));
  return { keyPair: kp, pubRaw, pubB64u: b64uEncode(pubRaw) };
}

async function serverHandshake(hostId, hostIdentity, clientHelloBytes, overrides = {}) {
  const hello = JSON.parse(dec.decode(clientHelloBytes));
  assert.equal(hello.t, "hello");
  assert.equal(hello.v, 1);

  const cEphPk = b64uDecode(hello.cpk);
  const cNonce = b64uDecode(hello.cn);
  assert.equal(cEphPk.byteLength, 65);
  assert.equal(cNonce.byteLength, 16);

  const sEphKp = await crypto.subtle.generateKey(
    { name: "ECDH", namedCurve: "P-256" },
    false,
    ["deriveBits"],
  );
  const sEphPk = new Uint8Array(await crypto.subtle.exportKey("raw", sEphKp.publicKey));
  const sNonce = new Uint8Array(16);
  crypto.getRandomValues(sNonce);

  const clientEphKey = await importP256PublicKey(cEphPk);
  const ssEph = await ecdhSharedSecret(sEphKp.privateKey, clientEphKey);
  const ssId = await ecdhSharedSecret(hostIdentity.keyPair.privateKey, clientEphKey);

  const { c2sKey, s2cKey } = await deriveSessionKeys({
    ssEph,
    ssId,
    hostId: overrides.hostId ?? hostId,
    hostPk: overrides.hostPk ?? hostIdentity.pubRaw,
    cEphPk,
    sEphPk,
    cNonce,
    sNonce,
  });

  const proofPlain = enc.encode(overrides.proofText ?? "bomcad-host-ok");
  const proofCt = new Uint8Array(
    await crypto.subtle.encrypt(
      { name: "AES-GCM", iv: makeNonce(0n), additionalData: makeAad(0n), tagLength: 128 },
      s2cKey,
      proofPlain,
    ),
  );
  if (overrides.tamperProof) {
    proofCt[0] ^= 0xff;
  }

  const serverHelloBytes = enc.encode(
    JSON.stringify({
      t: "hello_ack",
      v: 1,
      spk: b64uEncode(sEphPk),
      sn: b64uEncode(sNonce),
      proof: b64uEncode(proofCt),
    }),
  );

  // Server sends with s2cKey starting at seq 1 (seq 0 was used by proof)
  // and receives with c2sKey starting at seq 0.
  const channel = new EncryptedChannel({
    sendKey: s2cKey,
    recvKey: c2sKey,
    sendSeq: 1n,
    recvSeq: 0n,
  });

  return { serverHelloBytes, channel, c2sKey, s2cKey };
}

test("base64url encode/decode round-trip and validation", () => {
  for (const len of [0, 1, 2, 3, 16, 32, 65, 257, 70000]) {
    const raw = new Uint8Array(len);
    for (let i = 0; i < len; i++) raw[i] = (i * 131 + 17) & 0xff;
    const encoded = b64uEncode(raw);
    assert.ok(!encoded.includes("="));
    assert.ok(!encoded.includes("+"));
    assert.ok(!encoded.includes("/"));
    assert.deepEqual(b64uDecode(encoded), raw);
  }

  assert.throws(() => b64uDecode("abc="));
  assert.throws(() => b64uDecode("ab+c"));
  assert.throws(() => b64uDecode("a"));
});

test("nonce and AAD wire layouts match big-endian u64 specification", () => {
  assert.deepEqual(makeAad(0n), new Uint8Array([0, 0, 0, 0, 0, 0, 0, 0]));
  assert.deepEqual(makeNonce(0n), new Uint8Array([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));

  const seq = 0x0102030405060708n;
  assert.deepEqual(makeAad(seq), new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]));
  assert.deepEqual(makeNonce(seq), new Uint8Array([0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]));
});

test("full P-256 ECDH + HKDF + AES-256-GCM handshake and bidirectional encrypted frames", async () => {
  const hostId = "aB3dE6gH9jK2mN5pQ8sT1v";
  const host = await generateHostIdentity();
  let serverState = null;

  const clientState = await performClientHandshake({
    hostId,
    hostPk: host.pubB64u,
    exchange: async (clientHelloBytes) => {
      serverState = await serverHandshake(hostId, host, clientHelloBytes);
      return serverState.serverHelloBytes;
    },
  });

  // Client -> Server frames (seq 0, 1, 2)
  for (let i = 0; i < 3; i++) {
    const msg = enc.encode(JSON.stringify({ id: i + 1, op: "api.call", method: "projects.list" }));
    const payload = new Uint8Array(1 + msg.byteLength);
    payload[0] = 0x01;
    payload.set(msg, 1);

    const wire = await clientState.channel.encrypt(payload);
    assert.equal(new DataView(wire.buffer, wire.byteOffset, 8).getBigUint64(0, false), BigInt(i));
    const decoded = await serverState.channel.decrypt(wire);
    assert.deepEqual(decoded, payload);
  }

  // Server -> Client frames (seq 1, 2, 3)
  for (let i = 1; i <= 3; i++) {
    const payload = new Uint8Array([0x02, 0, 0, 0, i, 1, 0xca, 0xfe, i]);
    const wire = await serverState.channel.encrypt(payload);
    assert.equal(new DataView(wire.buffer, wire.byteOffset, 8).getBigUint64(0, false), BigInt(i));
    const decoded = await clientState.channel.decrypt(wire);
    assert.deepEqual(decoded, payload);
  }
});

test("rejects wrong pinned host public key (MITM protection)", async () => {
  const hostId = "aB3dE6gH9jK2mN5pQ8sT1v";
  const realHost = await generateHostIdentity();
  const attackerHost = await generateHostIdentity();

  await assert.rejects(
    () =>
      performClientHandshake({
        hostId,
        hostPk: realHost.pubB64u,
        exchange: async (clientHelloBytes) => {
          const { serverHelloBytes } = await serverHandshake(hostId, attackerHost, clientHelloBytes);
          return serverHelloBytes;
        },
      }),
    (err) => err.code === "host_proof_invalid",
  );
});

test("rejects mismatched hostId, tampered proof, or wrong proof plaintext", async () => {
  const hostId = "aB3dE6gH9jK2mN5pQ8sT1v";
  const host = await generateHostIdentity();

  await assert.rejects(
    () =>
      performClientHandshake({
        hostId,
        hostPk: host.pubB64u,
        exchange: async (clientHelloBytes) => {
          const { serverHelloBytes } = await serverHandshake(hostId, host, clientHelloBytes, {
            hostId: "differentHostId1234567",
          });
          return serverHelloBytes;
        },
      }),
    (err) => err.code === "host_proof_invalid",
  );

  await assert.rejects(
    () =>
      performClientHandshake({
        hostId,
        hostPk: host.pubB64u,
        exchange: async (clientHelloBytes) => {
          const { serverHelloBytes } = await serverHandshake(hostId, host, clientHelloBytes, {
            tamperProof: true,
          });
          return serverHelloBytes;
        },
      }),
    (err) => err.code === "host_proof_invalid",
  );

  await assert.rejects(
    () =>
      performClientHandshake({
        hostId,
        hostPk: host.pubB64u,
        exchange: async (clientHelloBytes) => {
          const { serverHelloBytes } = await serverHandshake(hostId, host, clientHelloBytes, {
            proofText: "bomcad-host-no",
          });
          return serverHelloBytes;
        },
      }),
    (err) => err.code === "host_proof_invalid",
  );
});

test("rejects replay, out-of-order sequence numbers, tampered ciphertext, tampered seq, and truncated frames", async () => {
  const hostId = "aB3dE6gH9jK2mN5pQ8sT1v";
  const host = await generateHostIdentity();
  let serverState = null;

  const clientState = await performClientHandshake({
    hostId,
    hostPk: host.pubB64u,
    exchange: async (clientHelloBytes) => {
      serverState = await serverHandshake(hostId, host, clientHelloBytes);
      return serverState.serverHelloBytes;
    },
  });

  const frame1 = await serverState.channel.encrypt(enc.encode("first"));
  const frame2 = await serverState.channel.encrypt(enc.encode("second"));

  // Out-of-order frame 2 before frame 1 must fail.
  await assert.rejects(() => clientState.channel.decrypt(frame2), (e) => e.code === "seq_mismatch");

  // Legitimate frame 1 still decrypts because failed decrypt did not advance recvSeq.
  assert.equal(dec.decode(await clientState.channel.decrypt(frame1)), "first");

  // Replaying frame 1 must fail.
  await assert.rejects(() => clientState.channel.decrypt(frame1), (e) => e.code === "seq_mismatch");

  // Tampering with ciphertext body must fail AES-GCM tag check.
  const tamperedBody = frame2.slice();
  tamperedBody[10] ^= 0x01;
  await assert.rejects(() => clientState.channel.decrypt(tamperedBody));

  // Tampering with auth tag must fail.
  const tamperedTag = frame2.slice();
  tamperedTag[tamperedTag.length - 1] ^= 0x80;
  await assert.rejects(() => clientState.channel.decrypt(tamperedTag));

  // Tampering with seq header (modifying seq to 2 on a frame encrypted with seq 1) fails AAD check.
  const forgedSeq = frame1.slice();
  new DataView(forgedSeq.buffer).setBigUint64(0, 2n, false);
  await assert.rejects(() => decryptFrame(clientState.s2cKey, 2n, forgedSeq));

  // Truncated frame fails cleanly.
  await assert.rejects(
    () => decryptFrame(clientState.s2cKey, 2n, new Uint8Array(23)),
    (e) => e.code === "frame_truncated",
  );

  // Genuine frame 2 still succeeds.
  assert.equal(dec.decode(await clientState.channel.decrypt(frame2)), "second");

  // Direct encryptFrame / decryptFrame check.
  const directWire = await encryptFrame(clientState.c2sKey, 99n, enc.encode("hello"));
  assert.equal(dec.decode(await decryptFrame(clientState.c2sKey, 99n, directWire)), "hello");
});
