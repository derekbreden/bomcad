//! Zero-plaintext-at-rest device key store and one-time pairing slot manager.
//!
//! Only `host_id`, `host_sk_b64u`, and SHA-256 hashes of issued device tokens are
//! persisted to `<data_dir>/state.json` (with `0o700` dir and `0o600` atomic file writes).
//! One-time pairing secrets (`bcr_p_...`) live only as SHA-256 hashes in memory and are
//! returned in plaintext once by [`DeviceStore::create_pair`], then burned on first use.

use crate::crypto::{HostIdentity, b64u_encode, constant_time_eq, hex_decode, hex_encode, random_bytes, sha256, sha256_hex};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub const DEFAULT_RELAY_URL: &str = "wss://relay.bomcad.com";
pub const DEFAULT_WEB_URL: &str = "https://bomcad.com/remote/";
pub const DEFAULT_PAIR_TTL_SECONDS: u64 = 600;
const MAX_HISTORY_HASHES: usize = 256;
const MAX_REVOKED_IDS: usize = 256;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn now_seconds() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StateFile {
    version: u32,
    host_id: String,
    host_sk_b64u: String,
    #[serde(default)]
    devices: Vec<DeviceRecord>,
    #[serde(default)]
    revoked_ids: Vec<String>,
}

/// Persisted paired device record. Never stores the plaintext `device_token`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub id: String,
    pub prefix: String,
    pub label: String,
    pub platform: Option<String>,
    pub browser: Option<String>,
    pub token_hash_hex: String,
    pub created_at: f64,
    pub last_seen: f64,
    pub requests: u64,
}

/// In-memory one-time pairing slot. Never stores the plaintext `bcr_p_...` secret.
#[derive(Clone, Debug)]
pub struct PendingPair {
    pub id: String,
    pub prefix: String,
    pub label: String,
    pub secret_hash: [u8; 32],
    pub created_at: f64,
    pub expires_at: f64,
}

/// Public summary of a paired device or pending pairing slot (for `RemoteStatus`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceSummary {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    pub prefix: String,
    pub label: String,
    pub status: String,
    pub platform: Option<String>,
    pub browser: Option<String>,
    pub created_at: f64,
    pub last_seen: Option<f64>,
    pub expires_at: Option<f64>,
    pub requests: u64,
}

/// Returned once when creating a pairing slot.
#[derive(Clone, Debug)]
pub struct CreatedPair {
    pub id: String,
    pub prefix: String,
    pub label: String,
    pub secret: String,
    pub expires_at: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairError {
    InvalidSecret,
    Expired,
    AlreadyUsed,
}

impl PairError {
    pub fn code(self) -> &'static str {
        match self {
            PairError::InvalidSecret => "invalid_secret",
            PairError::Expired => "expired",
            PairError::AlreadyUsed => "already_used",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            PairError::InvalidSecret => "This pairing code is not valid for this Mac.",
            PairError::Expired => "This pairing code has expired. Create a new one on the Mac.",
            PairError::AlreadyUsed => "This pairing code was already used. Create a new one on the Mac.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    Revoked,
    Unauthorized,
}

impl SessionError {
    pub fn code(self) -> &'static str {
        match self {
            SessionError::Revoked => "revoked",
            SessionError::Unauthorized => "unauthorized",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            SessionError::Revoked => "Access was revoked on the Mac.",
            SessionError::Unauthorized => "Device credentials are not recognized.",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevokeOutcome {
    Device { id: String, label: String },
    Pending { id: String, label: String },
}

pub struct DeviceStore {
    data_dir: PathBuf,
    identity: HostIdentity,
    devices: Vec<DeviceRecord>,
    pending: Vec<PendingPair>,
    burned_hashes: VecDeque<[u8; 32]>,
    expired_hashes: VecDeque<[u8; 32]>,
    revoked_ids: VecDeque<String>,
}

impl DeviceStore {
    /// Opens `<data_dir>/state.json` or initializes a fresh host identity and persists it.
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self> {
        let data_dir = data_dir.as_ref().to_path_buf();
        ensure_private_dir(&data_dir)?;
        let path = data_dir.join("state.json");
        if path.is_file() {
            let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
            let state: StateFile = serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))?;
            if state.version != 1 {
                bail!("unsupported remote state version {}", state.version);
            }
            let identity = HostIdentity::from_stored(state.host_id, &state.host_sk_b64u)?;
            let mut revoked_ids = VecDeque::from(state.revoked_ids);
            while revoked_ids.len() > MAX_REVOKED_IDS {
                revoked_ids.pop_front();
            }
            Ok(Self {
                data_dir,
                identity,
                devices: state.devices,
                pending: Vec::new(),
                burned_hashes: VecDeque::new(),
                expired_hashes: VecDeque::new(),
                revoked_ids,
            })
        } else {
            let identity = HostIdentity::generate()?;
            let store = Self {
                data_dir,
                identity,
                devices: Vec::new(),
                pending: Vec::new(),
                burned_hashes: VecDeque::new(),
                expired_hashes: VecDeque::new(),
                revoked_ids: VecDeque::new(),
            };
            store.save()?;
            Ok(store)
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn identity(&self) -> &HostIdentity {
        &self.identity
    }

    pub fn devices(&self) -> &[DeviceRecord] {
        &self.devices
    }

    /// Creates a one-time pairing slot and returns the plaintext secret ONCE.
    pub fn create_pair(&mut self, label: Option<&str>, ttl_seconds: u64) -> Result<CreatedPair> {
        self.create_pair_at(label, ttl_seconds, now_seconds())
    }

    pub fn create_pair_at(&mut self, label: Option<&str>, ttl_seconds: u64, now: f64) -> Result<CreatedPair> {
        self.purge_expired_at(now);
        let ttl = ttl_seconds.clamp(1, 86_400);
        let raw_secret = random_bytes::<32>()?;
        let secret = format!("bcr_p_{}", b64u_encode(&raw_secret));
        let prefix = secret[..10].to_owned();
        let secret_hash = sha256(secret.as_bytes());
        let id = format!("pair_{}", hex_encode(&random_bytes::<8>()?));
        let clean_label = label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("New device")
            .to_owned();
        let expires_at = now + ttl as f64;

        self.pending.push(PendingPair {
            id: id.clone(),
            prefix: prefix.clone(),
            label: clean_label.clone(),
            secret_hash,
            created_at: now,
            expires_at,
        });

        Ok(CreatedPair { id, prefix, label: clean_label, secret, expires_at })
    }

    /// Burns a matching one-time pairing slot and issues a persistent device credential.
    ///
    /// Returns `(pair_id, device_record, plaintext_device_token)`.
    pub fn claim_pair(
        &mut self,
        secret: &str,
        platform: Option<&str>,
        browser: Option<&str>,
        label_override: Option<&str>,
    ) -> std::result::Result<(String, DeviceRecord, String), PairError> {
        self.claim_pair_at(secret, platform, browser, label_override, now_seconds())
    }

    pub fn claim_pair_at(
        &mut self,
        secret: &str,
        platform: Option<&str>,
        browser: Option<&str>,
        label_override: Option<&str>,
        now: f64,
    ) -> std::result::Result<(String, DeviceRecord, String), PairError> {
        self.purge_expired_at(now);
        let candidate_hash = sha256(secret.as_bytes());

        // Scan every pending slot in constant time to avoid leaking slot position.
        let mut matched_idx: Option<usize> = None;
        for (idx, slot) in self.pending.iter().enumerate() {
            if constant_time_eq(&slot.secret_hash, &candidate_hash) {
                matched_idx = Some(idx);
            }
        }

        if let Some(idx) = matched_idx {
            let slot = self.pending.remove(idx);
            if now > slot.expires_at {
                push_bounded(&mut self.expired_hashes, slot.secret_hash, MAX_HISTORY_HASHES);
                return Err(PairError::Expired);
            }
            push_bounded(&mut self.burned_hashes, slot.secret_hash, MAX_HISTORY_HASHES);

            let raw_id = random_bytes::<8>().map_err(|_| PairError::InvalidSecret)?;
            let raw_token = random_bytes::<32>().map_err(|_| PairError::InvalidSecret)?;
            let device_id = format!("dev_{}", hex_encode(&raw_id));
            let device_token = format!("bcr_d_{}", b64u_encode(&raw_token));
            let prefix = device_token[..10].to_owned();
            let token_hash_hex = sha256_hex(device_token.as_bytes());

            let clean_platform = platform.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            let clean_browser = browser.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            let clean_override = label_override.map(str::trim).filter(|s| !s.is_empty());

            let label = if let Some(ov) = clean_override {
                ov.to_owned()
            } else if !slot.label.is_empty() && slot.label != "New device" {
                slot.label
            } else if let Some(p) = &clean_platform {
                p.clone()
            } else {
                "Remote Device".to_owned()
            };

            let record = DeviceRecord {
                id: device_id,
                prefix,
                label,
                platform: clean_platform,
                browser: clean_browser,
                token_hash_hex,
                created_at: now,
                last_seen: now,
                requests: 0,
            };
            self.devices.push(record.clone());
            let _ = self.save();
            return Ok((slot.id, record, device_token));
        }

        let was_burned = self.burned_hashes.iter().fold(false, |acc, h| acc | constant_time_eq(h, &candidate_hash));
        if was_burned {
            return Err(PairError::AlreadyUsed);
        }
        let was_expired = self.expired_hashes.iter().fold(false, |acc, h| acc | constant_time_eq(h, &candidate_hash));
        if was_expired {
            return Err(PairError::Expired);
        }
        Err(PairError::InvalidSecret)
    }

    /// Verifies a previously paired device's credentials in constant time.
    pub fn authenticate_device(&mut self, device_id: &str, device_token: &str) -> std::result::Result<DeviceRecord, SessionError> {
        if self.revoked_ids.iter().any(|id| id == device_id) {
            return Err(SessionError::Revoked);
        }
        let Some(pos) = self.devices.iter().position(|d| d.id == device_id) else {
            return Err(SessionError::Unauthorized);
        };
        let expected = hex_decode(&self.devices[pos].token_hash_hex).map_err(|_| SessionError::Unauthorized)?;
        let actual = sha256(device_token.as_bytes());
        if !constant_time_eq(&expected, &actual) {
            return Err(SessionError::Unauthorized);
        }
        self.devices[pos].last_seen = now_seconds();
        let record = self.devices[pos].clone();
        let _ = self.save();
        Ok(record)
    }

    pub fn record_request(&mut self, device_id: &str) -> Option<String> {
        let device = self.devices.iter_mut().find(|d| d.id == device_id)?;
        device.requests = device.requests.saturating_add(1);
        device.last_seen = now_seconds();
        Some(device.label.clone())
    }

    pub fn flush(&self) -> Result<()> {
        self.save()
    }

    pub fn rename(&mut self, id: &str, new_label: &str) -> Result<String> {
        let label = new_label.trim();
        if label.is_empty() {
            bail!("label must not be empty");
        }
        if let Some(dev) = self.devices.iter_mut().find(|d| d.id == id) {
            let updated = label.to_owned();
            dev.label = updated.clone();
            self.save()?;
            return Ok(updated);
        }
        if let Some(slot) = self.pending.iter_mut().find(|p| p.id == id) {
            slot.label = label.to_owned();
            return Ok(slot.label.clone());
        }
        bail!("no device or pending pairing named {id:?}")
    }

    pub fn revoke(&mut self, id: &str) -> Result<RevokeOutcome> {
        if let Some(idx) = self.pending.iter().position(|p| p.id == id) {
            let slot = self.pending.remove(idx);
            push_bounded(&mut self.burned_hashes, slot.secret_hash, MAX_HISTORY_HASHES);
            return Ok(RevokeOutcome::Pending { id: slot.id, label: slot.label });
        }
        if let Some(idx) = self.devices.iter().position(|d| d.id == id) {
            let dev = self.devices.remove(idx);
            if !self.revoked_ids.iter().any(|r| r == &dev.id) {
                push_bounded(&mut self.revoked_ids, dev.id.clone(), MAX_REVOKED_IDS);
            }
            self.save()?;
            return Ok(RevokeOutcome::Device { id: dev.id, label: dev.label });
        }
        bail!("no device or pending pairing named {id:?}")
    }

    /// Burns every pending pairing slot and revokes every paired device.
    /// Returns the IDs of all revoked paired devices.
    pub fn revoke_all(&mut self) -> Result<Vec<(String, String)>> {
        for slot in self.pending.drain(..) {
            push_bounded(&mut self.burned_hashes, slot.secret_hash, MAX_HISTORY_HASHES);
        }
        let mut revoked = Vec::with_capacity(self.devices.len());
        for dev in self.devices.drain(..) {
            if !self.revoked_ids.iter().any(|r| r == &dev.id) {
                push_bounded(&mut self.revoked_ids, dev.id.clone(), MAX_REVOKED_IDS);
            }
            revoked.push((dev.id, dev.label));
        }
        self.save()?;
        Ok(revoked)
    }

    /// Removes expired pending pairing slots, remembering their hashes for `"expired"` replies.
    pub fn purge_expired(&mut self) {
        self.purge_expired_at(now_seconds());
    }

    pub fn purge_expired_at(&mut self, now: f64) {
        let mut kept = Vec::with_capacity(self.pending.len());
        for slot in self.pending.drain(..) {
            if now > slot.expires_at {
                push_bounded(&mut self.expired_hashes, slot.secret_hash, MAX_HISTORY_HASHES);
            } else {
                kept.push(slot);
            }
        }
        self.pending = kept;
    }

    /// Produces the safe public device list (paired devices + active pending slots).
    pub fn summaries(&mut self, connected_device_ids: &HashSet<String>) -> Vec<DeviceSummary> {
        self.summaries_at(connected_device_ids, now_seconds())
    }

    pub fn summaries_at(&mut self, connected_device_ids: &HashSet<String>, now: f64) -> Vec<DeviceSummary> {
        self.purge_expired_at(now);
        let mut out = Vec::with_capacity(self.devices.len() + self.pending.len());
        for d in &self.devices {
            let status = if connected_device_ids.contains(&d.id) { "connected" } else { "paired" };
            out.push(DeviceSummary {
                id: d.id.clone(),
                connection_id: None,
                prefix: d.prefix.clone(),
                label: d.label.clone(),
                status: status.to_owned(),
                platform: d.platform.clone(),
                browser: d.browser.clone(),
                created_at: d.created_at,
                last_seen: Some(d.last_seen),
                expires_at: None,
                requests: d.requests,
            });
        }
        for p in &self.pending {
            out.push(DeviceSummary {
                id: p.id.clone(),
                connection_id: None,
                prefix: p.prefix.clone(),
                label: p.label.clone(),
                status: "pending".to_owned(),
                platform: None,
                browser: None,
                created_at: p.created_at,
                last_seen: None,
                expires_at: Some(p.expires_at),
                requests: 0,
            });
        }
        out
    }

    pub fn summary_for(&self, device: &DeviceRecord, connected: bool) -> DeviceSummary {
        DeviceSummary {
            id: device.id.clone(),
            connection_id: None,
            prefix: device.prefix.clone(),
            label: device.label.clone(),
            status: if connected { "connected" } else { "paired" }.to_owned(),
            platform: device.platform.clone(),
            browser: device.browser.clone(),
            created_at: device.created_at,
            last_seen: Some(device.last_seen),
            expires_at: None,
            requests: device.requests,
        }
    }

    fn save(&self) -> Result<()> {
        ensure_private_dir(&self.data_dir)?;
        let state = StateFile {
            version: 1,
            host_id: self.identity.host_id.clone(),
            host_sk_b64u: self.identity.host_sk_b64u(),
            devices: self.devices.clone(),
            revoked_ids: self.revoked_ids.iter().cloned().collect(),
        };
        let bytes = serde_json::to_vec_pretty(&state).context("serialize remote state")?;
        let tmp_name = format!("state.json.tmp.{}.{}", std::process::id(), TMP_COUNTER.fetch_add(1, Ordering::Relaxed));
        let tmp_path = self.data_dir.join(tmp_name);
        let dst_path = self.data_dir.join("state.json");

        let mut file = create_private_file(&tmp_path)?;
        file.write_all(&bytes).with_context(|| format!("write {}", tmp_path.display()))?;
        file.sync_all().with_context(|| format!("sync {}", tmp_path.display()))?;
        drop(file);

        fs::rename(&tmp_path, &dst_path).with_context(|| format!("rename {} -> {}", tmp_path.display(), dst_path.display()))?;
        Ok(())
    }
}

/// Builds a Section 1 pairing URL with everything in the `#` fragment.
///
/// Omits `&r=...` when `relay_url` is the default `wss://relay.bomcad.com`.
pub fn build_pairing_url(web_url: &str, relay_url: &str, identity: &HostIdentity, secret: &str) -> String {
    let base = web_url.split('#').next().unwrap_or(DEFAULT_WEB_URL);
    let mut url = format!("{base}#h={}&pk={}&p={secret}", identity.host_id, identity.host_pk_b64u());
    let norm_relay = relay_url.trim_end_matches('/');
    if !norm_relay.is_empty() && norm_relay != DEFAULT_RELAY_URL {
        url.push_str("&r=");
        url.push_str(&percent_encode(norm_relay));
    }
    url
}

/// RFC 3986 percent-encoding for URL query/fragment parameter values.
pub fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn push_bounded<T>(queue: &mut VecDeque<T>, item: T, max: usize) {
    if queue.len() >= max {
        queue.pop_front();
    }
    queue.push_back(item);
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod 0700 {}", dir.display()))?;
    }
    Ok(())
}

fn create_private_file(path: &Path) -> Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path).map_err(|e| anyhow!("open {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bomcad-remote-store-{tag}-{}-{}",
            std::process::id(),
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn pairing_secret_lifecycle_zero_plaintext_at_rest_and_reload() {
        let dir = temp_dir("lifecycle");
        let mut store = DeviceStore::open(&dir).unwrap();
        let host_id = store.identity().host_id.clone();
        let host_pk = store.identity().host_pk;

        // Create pairing secret
        let pair = store.create_pair_at(Some("Workshop iPad"), 600, 1000.0).unwrap();
        assert!(pair.id.starts_with("pair_"));
        assert!(pair.secret.starts_with("bcr_p_"));
        assert_eq!(pair.prefix, &pair.secret[..10]);
        assert_eq!(pair.expires_at, 1600.0);

        // Plaintext secret MUST NOT appear in summaries or state.json
        let summaries = store.summaries_at(&HashSet::new(), 1005.0);
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].status, "pending");
        assert!(!serde_json::to_string(&summaries).unwrap().contains(&pair.secret));
        let disk = fs::read_to_string(dir.join("state.json")).unwrap();
        assert!(!disk.contains(&pair.secret));

        // Claim once succeeds
        let (pair_id, device, token) = store
            .claim_pair_at(&pair.secret, Some("iPadOS"), Some("Safari"), None, 1010.0)
            .unwrap();
        assert_eq!(pair_id, pair.id);
        assert!(device.id.starts_with("dev_"));
        assert!(token.starts_with("bcr_d_"));
        assert_eq!(device.prefix, &token[..10]);
        assert_eq!(device.label, "Workshop iPad");

        // Second claim of the same secret fails with already_used
        assert_eq!(
            store.claim_pair_at(&pair.secret, Some("iPadOS"), Some("Safari"), None, 1015.0).unwrap_err(),
            PairError::AlreadyUsed
        );

        // Plaintext device_token MUST NOT appear on disk
        let disk = fs::read_to_string(dir.join("state.json")).unwrap();
        assert!(!disk.contains(&token));
        assert!(!disk.contains(&pair.secret));
        assert!(disk.contains(&device.token_hash_hex));

        // Expired secret fails with expired
        let exp = store.create_pair_at(Some("Old"), 30, 2000.0).unwrap();
        assert_eq!(
            store.claim_pair_at(&exp.secret, None, None, None, 2050.0).unwrap_err(),
            PairError::Expired
        );

        // Random unknown secret fails with invalid_secret
        assert_eq!(
            store.claim_pair_at("bcr_p_not_real", None, None, None, 2050.0).unwrap_err(),
            PairError::InvalidSecret
        );

        // Reload from disk preserves host identity and device hash
        drop(store);
        let mut reloaded = DeviceStore::open(&dir).unwrap();
        assert_eq!(reloaded.identity().host_id, host_id);
        assert_eq!(reloaded.identity().host_pk, host_pk);
        let authed = reloaded.authenticate_device(&device.id, &token).unwrap();
        assert_eq!(authed.label, "Workshop iPad");
        assert_eq!(
            reloaded.authenticate_device(&device.id, "bcr_d_wrong").unwrap_err(),
            SessionError::Unauthorized
        );

        // Rename & revoke
        reloaded.rename(&device.id, "Shop iPad Pro").unwrap();
        assert_eq!(reloaded.devices()[0].label, "Shop iPad Pro");
        reloaded.revoke(&device.id).unwrap();
        assert_eq!(
            reloaded.authenticate_device(&device.id, &token).unwrap_err(),
            SessionError::Revoked
        );

        // Revoked status survives restart
        let mut reloaded2 = DeviceStore::open(&dir).unwrap();
        assert_eq!(
            reloaded2.authenticate_device(&device.id, &token).unwrap_err(),
            SessionError::Revoked
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pairing_url_omits_default_relay_and_encodes_custom_relay() {
        let host = HostIdentity::generate().unwrap();
        let default_url = build_pairing_url(DEFAULT_WEB_URL, DEFAULT_RELAY_URL, &host, "bcr_p_test123");
        assert!(default_url.starts_with("https://bomcad.com/remote/#h="));
        assert!(default_url.contains("&p=bcr_p_test123"));
        assert!(!default_url.contains("&r="));

        let custom_url = build_pairing_url(DEFAULT_WEB_URL, "ws://127.0.0.1:9443", &host, "bcr_p_test123");
        assert!(custom_url.ends_with("&r=ws%3A%2F%2F127.0.0.1%3A9443"), "{custom_url}");
    }
}
