//! End-to-end encryption for `bomcad-remote-v1` (Section 3 of `PROTOCOL.md`).
//!
//! Uses P-256 ECDH (ephemeral + host-identity), HKDF-SHA256, and AES-256-GCM
//! with strict monotonic 64-bit sequence numbers and zero-overhead binary frames.

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hkdf::Hkdf;
use p256::{PublicKey, SecretKey, ecdh::diffie_hellman, elliptic_curve::sec1::ToEncodedPoint};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

/// Plaintext frame tag for UTF-8 JSON RPC/events.
pub const FRAME_JSON: u8 = 0x01;
/// Plaintext frame tag for binary asset stream chunks (`[req_id: u32 BE][flags: u8][payload]`).
pub const FRAME_CHUNK: u8 = 0x02;
/// Maximum payload bytes per `0x02` stream chunk (256 KiB).
pub const MAX_CHUNK_PAYLOAD: usize = 256 * 1024;
/// Bit 0 of chunk flags: marks the final chunk of a stream.
pub const CHUNK_FLAG_FINAL: u8 = 0x01;

const PROTOCOL_DOMAIN: &[u8] = b"bomcad-remote-v1";
const ROOM_AUTH_PREFIX: &[u8] = b"bomcad-room-v1:";
const INFO_C2S: &[u8] = b"bomcad-c2s-v1";
const INFO_S2C: &[u8] = b"bomcad-s2c-v1";
const HOST_PROOF_PLAINTEXT: &[u8] = b"bomcad-host-ok";

pub fn b64u_encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn b64u_decode(text: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text.as_bytes()).map_err(|e| anyhow!("invalid base64url: {e}"))
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(text: &str) -> Result<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        bail!("hex string has odd length");
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => bail!("invalid hex byte"),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&sha256(bytes))
}

pub fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|e| anyhow!("OS randomness failed: {e}"))?;
    Ok(buf)
}

/// Constant-time byte-slice equality.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Validates a host rendezvous ID (`^[A-Za-z0-9_-]{16,64}$`).
pub fn valid_host_id(id: &str) -> bool {
    (16..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn generate_p256_keypair() -> Result<(SecretKey, [u8; 32], [u8; 65])> {
    for _ in 0..64 {
        let raw = random_bytes::<32>()?;
        if let Ok(sk) = SecretKey::from_slice(&raw) {
            let pk = sec1_uncompressed(&sk)?;
            return Ok((sk, raw, pk));
        }
    }
    bail!("failed to sample a valid P-256 scalar")
}

fn sec1_uncompressed(sk: &SecretKey) -> Result<[u8; 65]> {
    let point = sk.public_key().to_encoded_point(false);
    let bytes = point.as_bytes();
    if bytes.len() != 65 || bytes[0] != 0x04 {
        bail!("unexpected P-256 uncompressed SEC1 encoding");
    }
    let mut out = [0u8; 65];
    out.copy_from_slice(bytes);
    Ok(out)
}

/// Persistent identity of this Mac host for remote rendezvous and E2EE key pinning.
#[derive(Clone)]
pub struct HostIdentity {
    /// 22-char base64url of 16 random bytes (128-bit rendezvous room ID).
    pub host_id: String,
    /// 32-byte P-256 secret scalar.
    pub host_sk: [u8; 32],
    /// 65-byte uncompressed SEC1 P-256 public key (`0x04 || X || Y`).
    pub host_pk: [u8; 65],
    /// `base64url(SHA-256("bomcad-room-v1:" || host_sk))` used to authenticate with the relay.
    pub room_auth: String,
}

impl fmt::Debug for HostIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostIdentity")
            .field("host_id", &self.host_id)
            .field("host_pk", &self.host_pk_b64u())
            .field("host_sk", &"<redacted>")
            .finish()
    }
}

impl HostIdentity {
    pub fn generate() -> Result<Self> {
        let id_bytes = random_bytes::<16>()?;
        let host_id = b64u_encode(&id_bytes);
        let (_, host_sk, host_pk) = generate_p256_keypair()?;
        let room_auth = compute_room_auth(&host_sk);
        Ok(Self { host_id, host_sk, host_pk, room_auth })
    }

    pub fn from_stored(host_id: String, host_sk_b64u: &str) -> Result<Self> {
        if !valid_host_id(&host_id) {
            bail!("stored host_id is invalid");
        }
        let sk_vec = b64u_decode(host_sk_b64u).context("decode stored host_sk")?;
        if sk_vec.len() != 32 {
            bail!("stored host_sk must be 32 bytes, got {}", sk_vec.len());
        }
        let mut host_sk = [0u8; 32];
        host_sk.copy_from_slice(&sk_vec);
        let sk = SecretKey::from_slice(&host_sk).map_err(|_| anyhow!("stored host_sk is not a valid P-256 scalar"))?;
        let host_pk = sec1_uncompressed(&sk)?;
        let room_auth = compute_room_auth(&host_sk);
        Ok(Self { host_id, host_sk, host_pk, room_auth })
    }

    pub fn host_sk_b64u(&self) -> String {
        b64u_encode(&self.host_sk)
    }

    pub fn host_pk_b64u(&self) -> String {
        b64u_encode(&self.host_pk)
    }
}

fn compute_room_auth(host_sk: &[u8; 32]) -> String {
    let mut h = Sha256::new();
    h.update(ROOM_AUTH_PREFIX);
    h.update(host_sk);
    b64u_encode(&h.finalize())
}

#[derive(Debug, Serialize, Deserialize)]
struct ClientHello {
    t: String,
    v: u32,
    cpk: String,
    cn: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ServerHello {
    t: String,
    v: u32,
    spk: String,
    sn: String,
    proof: String,
}

fn nonce_for_seq(seq: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..12].copy_from_slice(&seq.to_be_bytes());
    nonce
}

struct KeyDerivationInput<'a> {
    host_id: &'a str,
    host_pk: &'a [u8; 65],
    c_eph_pk: &'a [u8; 65],
    s_eph_pk: &'a [u8; 65],
    c_nonce: &'a [u8; 16],
    s_nonce: &'a [u8; 16],
    ss_eph: &'a [u8; 32],
    ss_id: &'a [u8; 32],
}

fn derive_keys(input: KeyDerivationInput<'_>) -> Result<([u8; 32], [u8; 32])> {
    let mut ikm = [0u8; 64];
    ikm[..32].copy_from_slice(input.ss_eph);
    ikm[32..].copy_from_slice(input.ss_id);

    let mut hasher = Sha256::new();
    hasher.update(PROTOCOL_DOMAIN);
    hasher.update(input.host_id.as_bytes());
    hasher.update(input.host_pk);
    hasher.update(input.c_eph_pk);
    hasher.update(input.s_eph_pk);
    hasher.update(input.c_nonce);
    hasher.update(input.s_nonce);
    let salt: [u8; 32] = hasher.finalize().into();

    let hk = Hkdf::<Sha256>::new(Some(&salt), &ikm);
    let mut c2s_key = [0u8; 32];
    let mut s2c_key = [0u8; 32];
    hk.expand(INFO_C2S, &mut c2s_key).map_err(|_| anyhow!("HKDF expand c2s failed"))?;
    hk.expand(INFO_S2C, &mut s2c_key).map_err(|_| anyhow!("HKDF expand s2c failed"))?;
    Ok((c2s_key, s2c_key))
}

fn ecdh_raw_x(sk: &SecretKey, peer_pk: &PublicKey) -> [u8; 32] {
    let shared = diffie_hellman(sk.to_nonzero_scalar(), peer_pk.as_affine());
    let mut out = [0u8; 32];
    out.copy_from_slice(shared.raw_secret_bytes());
    out
}

fn decode_fixed<const N: usize>(b64: &str, label: &str) -> Result<[u8; N]> {
    let bytes = b64u_decode(b64).with_context(|| format!("decode {label}"))?;
    if bytes.len() != N {
        bail!("{label} must be {N} bytes, got {}", bytes.len());
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes);
    Ok(out)
}

/// Completes the server (Mac) side of the E2EE handshake from a client's `hello` JSON bytes.
///
/// Returns `(hello_ack_bytes, session_cipher)` where `session_cipher` sends with `s2c_key`
/// starting at `seq = 1` and receives with `c2s_key` starting at `seq = 0`.
pub fn server_handshake(
    host_id: &str,
    host_sk: &[u8; 32],
    host_pk: &[u8; 65],
    client_hello_bytes: &[u8],
) -> Result<(Vec<u8>, SessionCipher)> {
    let hello: ClientHello = serde_json::from_slice(client_hello_bytes).context("parse client hello JSON")?;
    if hello.t != "hello" || hello.v != 1 {
        bail!("unsupported hello message: t={:?} v={}", hello.t, hello.v);
    }

    let c_eph_pk_bytes = decode_fixed::<65>(&hello.cpk, "cpk")?;
    if c_eph_pk_bytes[0] != 0x04 {
        bail!("cpk must be uncompressed SEC1 P-256");
    }
    let c_eph_pk = PublicKey::from_sec1_bytes(&c_eph_pk_bytes).map_err(|_| anyhow!("invalid P-256 client ephemeral public key"))?;
    let c_nonce = decode_fixed::<16>(&hello.cn, "cn")?;

    let host_secret = SecretKey::from_slice(host_sk).map_err(|_| anyhow!("invalid host secret key"))?;
    let (s_eph_sk, _, s_eph_pk_bytes) = generate_p256_keypair()?;
    let s_nonce = random_bytes::<16>()?;

    let ss_eph = ecdh_raw_x(&s_eph_sk, &c_eph_pk);
    let ss_id = ecdh_raw_x(&host_secret, &c_eph_pk);
    let (c2s_key, s2c_key) = derive_keys(KeyDerivationInput {
        host_id,
        host_pk,
        c_eph_pk: &c_eph_pk_bytes,
        s_eph_pk: &s_eph_pk_bytes,
        c_nonce: &c_nonce,
        s_nonce: &s_nonce,
        ss_eph: &ss_eph,
        ss_id: &ss_id,
    })?;

    let s2c_cipher = Aes256Gcm::new(&s2c_key.into());
    let proof_nonce = nonce_for_seq(0);
    let proof_aad = 0u64.to_be_bytes();
    let proof = s2c_cipher
        .encrypt(
            Nonce::from_slice(&proof_nonce),
            Payload { msg: HOST_PROOF_PLAINTEXT, aad: &proof_aad },
        )
        .map_err(|_| anyhow!("encrypt host proof failed"))?;

    let ack = ServerHello {
        t: "hello_ack".to_owned(),
        v: 1,
        spk: b64u_encode(&s_eph_pk_bytes),
        sn: b64u_encode(&s_nonce),
        proof: b64u_encode(&proof),
    };
    let ack_bytes = serde_json::to_vec(&ack).context("serialize hello_ack")?;

    let cipher = SessionCipher {
        send_cipher: s2c_cipher,
        recv_cipher: Aes256Gcm::new(&c2s_key.into()),
        send_seq: 1,
        recv_seq: 0,
    };
    Ok((ack_bytes, cipher))
}

/// Client-side state held between sending `ClientHello` and verifying `ServerHello`.
pub struct ClientHandshakeState {
    c_eph_sk: SecretKey,
    c_eph_pk_bytes: [u8; 65],
    c_nonce: [u8; 16],
}

/// Starts the client side of the E2EE handshake, returning `(state, client_hello_bytes)`.
pub fn client_handshake_start() -> Result<(ClientHandshakeState, Vec<u8>)> {
    let (c_eph_sk, _, c_eph_pk_bytes) = generate_p256_keypair()?;
    let c_nonce = random_bytes::<16>()?;
    let hello = ClientHello {
        t: "hello".to_owned(),
        v: 1,
        cpk: b64u_encode(&c_eph_pk_bytes),
        cn: b64u_encode(&c_nonce),
    };
    let bytes = serde_json::to_vec(&hello).context("serialize client hello")?;
    Ok((ClientHandshakeState { c_eph_sk, c_eph_pk_bytes, c_nonce }, bytes))
}

/// Finishes the client side of the E2EE handshake, verifying the pinned `host_pk` via `proof`.
pub fn client_handshake_finish(
    state: ClientHandshakeState,
    host_id: &str,
    pinned_host_pk: &[u8; 65],
    server_hello_bytes: &[u8],
) -> Result<SessionCipher> {
    let ack: ServerHello = serde_json::from_slice(server_hello_bytes).context("parse server hello_ack JSON")?;
    if ack.t != "hello_ack" || ack.v != 1 {
        bail!("unsupported hello_ack message: t={:?} v={}", ack.t, ack.v);
    }

    let s_eph_pk_bytes = decode_fixed::<65>(&ack.spk, "spk")?;
    if s_eph_pk_bytes[0] != 0x04 {
        bail!("spk must be uncompressed SEC1 P-256");
    }
    let s_eph_pk = PublicKey::from_sec1_bytes(&s_eph_pk_bytes).map_err(|_| anyhow!("invalid P-256 server ephemeral public key"))?;
    let s_nonce = decode_fixed::<16>(&ack.sn, "sn")?;
    let proof_bytes = b64u_decode(&ack.proof).context("decode proof")?;

    let host_pk = PublicKey::from_sec1_bytes(pinned_host_pk).map_err(|_| anyhow!("invalid pinned host public key"))?;
    let ss_eph = ecdh_raw_x(&state.c_eph_sk, &s_eph_pk);
    let ss_id = ecdh_raw_x(&state.c_eph_sk, &host_pk);
    let (c2s_key, s2c_key) = derive_keys(KeyDerivationInput {
        host_id,
        host_pk: pinned_host_pk,
        c_eph_pk: &state.c_eph_pk_bytes,
        s_eph_pk: &s_eph_pk_bytes,
        c_nonce: &state.c_nonce,
        s_nonce: &s_nonce,
        ss_eph: &ss_eph,
        ss_id: &ss_id,
    })?;

    let s2c_cipher = Aes256Gcm::new(&s2c_key.into());
    let proof_nonce = nonce_for_seq(0);
    let proof_aad = 0u64.to_be_bytes();
    let plaintext = s2c_cipher
        .decrypt(
            Nonce::from_slice(&proof_nonce),
            Payload { msg: &proof_bytes, aad: &proof_aad },
        )
        .map_err(|_| anyhow!("host identity proof failed (wrong host key or tampered handshake)"))?;
    if !constant_time_eq(&plaintext, HOST_PROOF_PLAINTEXT) {
        bail!("host identity proof payload mismatch");
    }

    Ok(SessionCipher {
        send_cipher: Aes256Gcm::new(&c2s_key.into()),
        recv_cipher: s2c_cipher,
        send_seq: 0,
        recv_seq: 1,
    })
}

/// Bidirectional AES-256-GCM tunnel cipher with strict monotonic sequence counters.
pub struct SessionCipher {
    send_cipher: Aes256Gcm,
    recv_cipher: Aes256Gcm,
    send_seq: u64,
    recv_seq: u64,
}

impl fmt::Debug for SessionCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionCipher")
            .field("send_seq", &self.send_seq)
            .field("recv_seq", &self.recv_seq)
            .finish()
    }
}

impl SessionCipher {
    /// Encrypts `plaintext` into `[seq: u64 BE][ciphertext + 16B tag]`.
    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        let seq = self.send_seq;
        let next_seq = seq.checked_add(1).ok_or_else(|| anyhow!("send sequence overflow"))?;
        let nonce = nonce_for_seq(seq);
        let aad = seq.to_be_bytes();
        let ct = self
            .send_cipher
            .encrypt(Nonce::from_slice(&nonce), Payload { msg: plaintext, aad: &aad })
            .map_err(|_| anyhow!("AES-256-GCM encryption failed"))?;
        self.send_seq = next_seq;
        let mut frame = Vec::with_capacity(8 + ct.len());
        frame.extend_from_slice(&aad);
        frame.extend_from_slice(&ct);
        Ok(frame)
    }

    /// Decrypts `[seq: u64 BE][ciphertext + 16B tag]`, enforcing strict `seq == expected`.
    pub fn decrypt(&mut self, frame: &[u8]) -> Result<Vec<u8>> {
        if frame.len() < 8 + 16 {
            bail!("encrypted frame too short ({} bytes)", frame.len());
        }
        let seq = u64::from_be_bytes(frame[..8].try_into().expect("8 bytes"));
        if seq != self.recv_seq {
            bail!("sequence mismatch: expected {}, got {seq}", self.recv_seq);
        }
        let next_seq = seq.checked_add(1).ok_or_else(|| anyhow!("recv sequence overflow"))?;
        let nonce = nonce_for_seq(seq);
        let aad = &frame[..8];
        let pt = self
            .recv_cipher
            .decrypt(Nonce::from_slice(&nonce), Payload { msg: &frame[8..], aad })
            .map_err(|_| anyhow!("AES-256-GCM authentication failed"))?;
        self.recv_seq = next_seq;
        Ok(pt)
    }

    /// Encrypts a `0x01` JSON frame.
    pub fn encrypt_json(&mut self, value: &serde_json::Value) -> Result<Vec<u8>> {
        let json = serde_json::to_vec(value).context("serialize JSON frame")?;
        let mut pt = Vec::with_capacity(1 + json.len());
        pt.push(FRAME_JSON);
        pt.extend_from_slice(&json);
        self.encrypt(&pt)
    }

    /// Encrypts a `0x02` binary stream chunk frame.
    pub fn encrypt_chunk(&mut self, req_id: u32, is_final: bool, payload: &[u8]) -> Result<Vec<u8>> {
        if payload.len() > MAX_CHUNK_PAYLOAD {
            bail!("chunk payload {} exceeds {MAX_CHUNK_PAYLOAD} bytes", payload.len());
        }
        let mut pt = Vec::with_capacity(1 + 4 + 1 + payload.len());
        pt.push(FRAME_CHUNK);
        pt.extend_from_slice(&req_id.to_be_bytes());
        pt.push(if is_final { CHUNK_FLAG_FINAL } else { 0 });
        pt.extend_from_slice(payload);
        self.encrypt(&pt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn handshake_round_trip_and_encrypted_frames() {
        let host = HostIdentity::generate().unwrap();
        assert_eq!(host.host_id.len(), 22);
        assert_eq!(host.host_pk_b64u().len(), 87);
        assert_eq!(host.room_auth.len(), 43);

        let (c_state, c_hello) = client_handshake_start().unwrap();
        let (s_ack, mut server) = server_handshake(&host.host_id, &host.host_sk, &host.host_pk, &c_hello).unwrap();
        let mut client = client_handshake_finish(c_state, &host.host_id, &host.host_pk, &s_ack).unwrap();

        // Client -> Server (seq starts at 0)
        let f0 = client.encrypt_json(&json!({"id": 1, "op": "ping"})).unwrap();
        assert_eq!(u64::from_be_bytes(f0[..8].try_into().unwrap()), 0);
        let p0 = server.decrypt(&f0).unwrap();
        assert_eq!(p0[0], FRAME_JSON);
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&p0[1..]).unwrap()["op"], "ping");

        // Server -> Client (seq starts at 1, because seq 0 was proof)
        let s1 = server.encrypt_json(&json!({"id": 1, "ok": true})).unwrap();
        assert_eq!(u64::from_be_bytes(s1[..8].try_into().unwrap()), 1);
        let sp1 = client.decrypt(&s1).unwrap();
        assert_eq!(sp1[0], FRAME_JSON);
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&sp1[1..]).unwrap()["ok"], true);

        // Chunk framing
        let ch = server.encrypt_chunk(42, true, b"hello-mesh").unwrap();
        assert_eq!(u64::from_be_bytes(ch[..8].try_into().unwrap()), 2);
        let ch_pt = client.decrypt(&ch).unwrap();
        assert_eq!(ch_pt[0], FRAME_CHUNK);
        assert_eq!(u32::from_be_bytes(ch_pt[1..5].try_into().unwrap()), 42);
        assert_eq!(ch_pt[5], CHUNK_FLAG_FINAL);
        assert_eq!(&ch_pt[6..], b"hello-mesh");
    }

    #[test]
    fn mitm_wrong_host_pk_is_rejected() {
        let real_host = HostIdentity::generate().unwrap();
        let mitm_host = HostIdentity::generate().unwrap();

        let (c_state, c_hello) = client_handshake_start().unwrap();
        // Attacker answers using mitm_host's secret key for real_host's host_id
        let (s_ack, _mitm_cipher) = server_handshake(&real_host.host_id, &mitm_host.host_sk, &mitm_host.host_pk, &c_hello).unwrap();
        // Client pins real_host.host_pk -> proof MUST fail!
        let err = client_handshake_finish(c_state, &real_host.host_id, &real_host.host_pk, &s_ack).unwrap_err();
        assert!(err.to_string().contains("proof failed"), "{err}");
    }

    #[test]
    fn replay_out_of_order_and_tamper_are_rejected() {
        let host = HostIdentity::generate().unwrap();
        let (c_state, c_hello) = client_handshake_start().unwrap();
        let (s_ack, mut server) = server_handshake(&host.host_id, &host.host_sk, &host.host_pk, &c_hello).unwrap();
        let mut client = client_handshake_finish(c_state, &host.host_id, &host.host_pk, &s_ack).unwrap();

        let f0 = client.encrypt(b"\x01{\"a\":1}").unwrap();
        let f1 = client.encrypt(b"\x01{\"a\":2}").unwrap();

        // Out of order (f1 before f0) rejected
        assert!(server.decrypt(&f1).is_err());

        // Valid f0 accepted
        assert_eq!(server.decrypt(&f0).unwrap(), b"\x01{\"a\":1}");

        // Replay of f0 rejected
        let err = server.decrypt(&f0).unwrap_err();
        assert!(err.to_string().contains("sequence mismatch"), "{err}");

        // Tampered ciphertext byte in f1 rejected
        let mut tampered = f1.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert!(server.decrypt(&tampered).is_err());

        // Valid f1 still works because failed decrypt did not advance recv_seq
        assert_eq!(server.decrypt(&f1).unwrap(), b"\x01{\"a\":2}");
    }

    #[test]
    fn host_identity_round_trips_from_stored() {
        let host = HostIdentity::generate().unwrap();
        let restored = HostIdentity::from_stored(host.host_id.clone(), &host.host_sk_b64u()).unwrap();
        assert_eq!(restored.host_id, host.host_id);
        assert_eq!(restored.host_pk, host.host_pk);
        assert_eq!(restored.room_auth, host.room_auth);
    }
}
