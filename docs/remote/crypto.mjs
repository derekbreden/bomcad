// Bomcad Remote Access — End-to-End Encryption (bomcad-remote-v1)
// Pure WebCrypto implementation: P-256 ECDH + HKDF-SHA256 + AES-256-GCM.

const PROTOCOL_DOMAIN = "bomcad-remote-v1";
const INFO_C2S = "bomcad-c2s-v1";
const INFO_S2C = "bomcad-s2c-v1";
const HOST_PROOF_TEXT = "bomcad-host-ok";

const B64U_RE = /^[A-Za-z0-9_-]*$/;
const U64_MAX = 0xffffffffffffffffn;

const enc = new TextEncoder();
const dec = new TextDecoder();
const HOST_PROOF_BYTES = enc.encode(HOST_PROOF_TEXT);

function getCrypto() {
  const c = globalThis.crypto;
  if (!c || !c.subtle) {
    throw new Error("WebCrypto API (crypto.subtle) is required for end-to-end encryption");
  }
  return c;
}

export function b64uEncode(input) {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function b64uDecode(str) {
  if (typeof str !== "string" || !B64U_RE.test(str) || str.length % 4 === 1) {
    throw new Error("Invalid base64url string");
  }
  const padLen = (4 - (str.length % 4)) % 4;
  const std = str.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat(padLen);
  const binary = atob(std);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

function concatBytes(...parts) {
  let total = 0;
  for (const p of parts) total += p.byteLength;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const p of parts) {
    out.set(p, offset);
    offset += p.byteLength;
  }
  return out;
}

function bytesEqual(a, b) {
  if (a.byteLength !== b.byteLength) return false;
  let diff = 0;
  for (let i = 0; i < a.byteLength; i++) diff |= a[i] ^ b[i];
  return diff === 0;
}

function normalizeSeq(seq) {
  const s = typeof seq === "bigint" ? seq : BigInt(seq);
  if (s < 0n || s > U64_MAX) {
    throw new RangeError("Frame sequence number out of u64 range");
  }
  return s;
}

export function makeAad(seq) {
  const s = normalizeSeq(seq);
  const aad = new Uint8Array(8);
  new DataView(aad.buffer).setBigUint64(0, s, false);
  return aad;
}

export function makeNonce(seq) {
  const s = normalizeSeq(seq);
  const nonce = new Uint8Array(12);
  new DataView(nonce.buffer).setBigUint64(4, s, false);
  return nonce;
}

export function validateUncompressedP256PublicKey(bytes) {
  if (!(bytes instanceof Uint8Array) || bytes.byteLength !== 65 || bytes[0] !== 0x04) {
    throw new Error("Expected 65-byte uncompressed P-256 public key");
  }
  return bytes;
}

export async function importP256PublicKey(rawBytes) {
  const bytes = validateUncompressedP256PublicKey(rawBytes);
  return getCrypto().subtle.importKey(
    "raw",
    bytes,
    { name: "ECDH", namedCurve: "P-256" },
    true,
    [],
  );
}

export async function ecdhSharedSecret(privateKey, publicKey) {
  const bits = await getCrypto().subtle.deriveBits(
    { name: "ECDH", public: publicKey },
    privateKey,
    256,
  );
  return new Uint8Array(bits);
}

export async function deriveSessionKeys({
  ssEph,
  ssId,
  hostId,
  hostPk,
  cEphPk,
  sEphPk,
  cNonce,
  sNonce,
}) {
  const subtle = getCrypto().subtle;
  if (!(ssEph instanceof Uint8Array) || ssEph.byteLength !== 32) {
    throw new Error("ssEph must be 32 bytes");
  }
  if (!(ssId instanceof Uint8Array) || ssId.byteLength !== 32) {
    throw new Error("ssId must be 32 bytes");
  }
  if (typeof hostId !== "string" || hostId.length === 0) {
    throw new Error("hostId must be a non-empty string");
  }
  validateUncompressedP256PublicKey(hostPk);
  validateUncompressedP256PublicKey(cEphPk);
  validateUncompressedP256PublicKey(sEphPk);
  if (!(cNonce instanceof Uint8Array) || cNonce.byteLength !== 16) {
    throw new Error("cNonce must be 16 bytes");
  }
  if (!(sNonce instanceof Uint8Array) || sNonce.byteLength !== 16) {
    throw new Error("sNonce must be 16 bytes");
  }

  const ikm = concatBytes(ssEph, ssId);
  const saltInput = concatBytes(
    enc.encode(PROTOCOL_DOMAIN),
    enc.encode(hostId),
    hostPk,
    cEphPk,
    sEphPk,
    cNonce,
    sNonce,
  );
  const salt = new Uint8Array(await subtle.digest("SHA-256", saltInput));

  const hkdfKey = await subtle.importKey("raw", ikm, "HKDF", false, ["deriveKey"]);
  const c2sKey = await subtle.deriveKey(
    { name: "HKDF", hash: "SHA-256", salt, info: enc.encode(INFO_C2S) },
    hkdfKey,
    { name: "AES-GCM", length: 256 },
    false,
    ["encrypt", "decrypt"],
  );
  const s2cKey = await subtle.deriveKey(
    { name: "HKDF", hash: "SHA-256", salt, info: enc.encode(INFO_S2C) },
    hkdfKey,
    { name: "AES-GCM", length: 256 },
    false,
    ["encrypt", "decrypt"],
  );

  return { c2sKey, s2cKey, salt };
}

export async function encryptFrame(key, seq, plaintext) {
  const s = normalizeSeq(seq);
  const pt = plaintext instanceof Uint8Array ? plaintext : new Uint8Array(plaintext);
  const aad = makeAad(s);
  const nonce = makeNonce(s);
  const ct = new Uint8Array(
    await getCrypto().subtle.encrypt(
      { name: "AES-GCM", iv: nonce, additionalData: aad, tagLength: 128 },
      key,
      pt,
    ),
  );
  return concatBytes(aad, ct);
}

export async function decryptFrame(key, expectedSeq, frameBytes) {
  const expected = normalizeSeq(expectedSeq);
  const bytes = frameBytes instanceof Uint8Array ? frameBytes : new Uint8Array(frameBytes);
  if (bytes.byteLength < 24) {
    const err = new Error("Encrypted frame is truncated");
    err.code = "frame_truncated";
    throw err;
  }
  const wireSeq = new DataView(bytes.buffer, bytes.byteOffset, 8).getBigUint64(0, false);
  if (wireSeq !== expected) {
    const err = new Error(`Unexpected frame sequence ${wireSeq}, expected ${expected}`);
    err.code = "seq_mismatch";
    throw err;
  }
  const aad = bytes.subarray(0, 8);
  const nonce = makeNonce(wireSeq);
  const ciphertext = bytes.subarray(8);
  const pt = await getCrypto().subtle.decrypt(
    { name: "AES-GCM", iv: nonce, additionalData: aad, tagLength: 128 },
    key,
    ciphertext,
  );
  return new Uint8Array(pt);
}

export class EncryptedChannel {
  constructor({ sendKey, recvKey, sendSeq = 0n, recvSeq = 1n }) {
    this.sendKey = sendKey;
    this.recvKey = recvKey;
    this.sendSeq = normalizeSeq(sendSeq);
    this.recvSeq = normalizeSeq(recvSeq);
  }

  async encrypt(plaintext) {
    const seq = this.sendSeq;
    this.sendSeq = seq + 1n;
    return encryptFrame(this.sendKey, seq, plaintext);
  }

  async decrypt(frameBytes) {
    const pt = await decryptFrame(this.recvKey, this.recvSeq, frameBytes);
    this.recvSeq += 1n;
    return pt;
  }
}

export async function createClientHello() {
  const c = getCrypto();
  const keyPair = await c.subtle.generateKey(
    { name: "ECDH", namedCurve: "P-256" },
    false,
    ["deriveBits"],
  );
  const cEphPk = new Uint8Array(await c.subtle.exportKey("raw", keyPair.publicKey));
  validateUncompressedP256PublicKey(cEphPk);
  const cNonce = new Uint8Array(16);
  c.getRandomValues(cNonce);

  const helloBytes = enc.encode(
    JSON.stringify({
      t: "hello",
      v: 1,
      cpk: b64uEncode(cEphPk),
      cn: b64uEncode(cNonce),
    }),
  );

  return { keyPair, cEphPk, cNonce, helloBytes };
}

export async function completeClientHandshake({
  hostId,
  hostPk,
  keyPair,
  cEphPk,
  cNonce,
  serverHelloBytes,
}) {
  const hostPkBytes =
    typeof hostPk === "string" ? b64uDecode(hostPk) : new Uint8Array(hostPk);
  validateUncompressedP256PublicKey(hostPkBytes);

  let ack;
  try {
    const raw =
      serverHelloBytes instanceof Uint8Array
        ? serverHelloBytes
        : new Uint8Array(serverHelloBytes);
    ack = JSON.parse(dec.decode(raw));
  } catch {
    const err = new Error("Malformed ServerHello message");
    err.code = "handshake_failed";
    throw err;
  }

  if (!ack || ack.t !== "hello_ack" || ack.v !== 1) {
    const err = new Error("Unexpected ServerHello envelope");
    err.code = "handshake_failed";
    throw err;
  }

  const sEphPk = validateUncompressedP256PublicKey(b64uDecode(ack.spk));
  const sNonce = b64uDecode(ack.sn);
  if (sNonce.byteLength !== 16) {
    const err = new Error("Invalid ServerHello nonce length");
    err.code = "handshake_failed";
    throw err;
  }
  const proofBytes = b64uDecode(ack.proof);
  if (proofBytes.byteLength !== HOST_PROOF_BYTES.byteLength + 16) {
    const err = new Error("Invalid ServerHello proof length");
    err.code = "handshake_failed";
    throw err;
  }

  const [pinnedHostKey, serverEphKey] = await Promise.all([
    importP256PublicKey(hostPkBytes),
    importP256PublicKey(sEphPk),
  ]);

  const [ssEph, ssId] = await Promise.all([
    ecdhSharedSecret(keyPair.privateKey, serverEphKey),
    ecdhSharedSecret(keyPair.privateKey, pinnedHostKey),
  ]);

  const { c2sKey, s2cKey, salt } = await deriveSessionKeys({
    ssEph,
    ssId,
    hostId,
    hostPk: hostPkBytes,
    cEphPk,
    sEphPk,
    cNonce,
    sNonce,
  });

  // Verify host identity proof encrypted with s2cKey at seq = 0.
  let proofPlain;
  try {
    proofPlain = new Uint8Array(
      await getCrypto().subtle.decrypt(
        { name: "AES-GCM", iv: makeNonce(0n), additionalData: makeAad(0n), tagLength: 128 },
        s2cKey,
        proofBytes,
      ),
    );
  } catch {
    const err = new Error("Host identity verification failed");
    err.code = "host_proof_invalid";
    throw err;
  }

  if (!bytesEqual(proofPlain, HOST_PROOF_BYTES)) {
    const err = new Error("Host identity proof mismatch");
    err.code = "host_proof_invalid";
    throw err;
  }

  const channel = new EncryptedChannel({
    sendKey: c2sKey,
    recvKey: s2cKey,
    sendSeq: 0n,
    recvSeq: 1n,
  });

  return { c2sKey, s2cKey, salt, channel };
}

export async function performClientHandshake({ hostId, hostPk, exchange }) {
  const { keyPair, cEphPk, cNonce, helloBytes } = await createClientHello();
  const serverHelloBytes = await exchange(helloBytes);
  return completeClientHandshake({
    hostId,
    hostPk,
    keyPair,
    cEphPk,
    cNonce,
    serverHelloBytes,
  });
}
