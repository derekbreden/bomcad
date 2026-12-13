//! HS256 JWT bearer token verification for enterprise OIDC/SSO gateways.
//!
//! Uses `hmac` + `sha2` + strict unpadded RFC 4648 base64url decoding with zero heavy external
//! JWT dependencies. Every check fails closed:
//! - Only `alg = "HS256"` is accepted (`alg = "none"` and algorithm confusion are rejected).
//! - Signature verification uses constant-time HMAC comparison (`Mac::verify_slice`) before any
//!   claim is trusted.
//! - `iss`, `aud`, and `tenant` claims are verified in constant time.
//! - `exp` is mandatory and strictly enforced; `nbf` is strictly enforced when present.
//! - Agent-flagged JWTs (`is_agent: true`) may ONLY carry `Role::Agent`.

use std::fmt;

use bomcad_erp_core::{CompanyCode, ErpError, ErpResult, PlantId, Role};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::store::{constant_time_eq, validate_tenant_slug};

type HmacSha256 = Hmac<Sha256>;

const MIN_HS256_SECRET_BYTES: usize = 16;

const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Encodes `input` as RFC 4648 §5 unpadded base64url.
pub fn base64url_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let chunks = input.chunks_exact(3);
    let rem = chunks.remainder();

    for chunk in chunks {
        let b0 = chunk[0];
        let b1 = chunk[1];
        let b2 = chunk[2];
        out.push(B64URL_ALPHABET[(b0 >> 2) as usize] as char);
        out.push(B64URL_ALPHABET[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        out.push(B64URL_ALPHABET[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        out.push(B64URL_ALPHABET[(b2 & 0x3f) as usize] as char);
    }

    match rem {
        [] => {}
        [b0] => {
            out.push(B64URL_ALPHABET[(b0 >> 2) as usize] as char);
            out.push(B64URL_ALPHABET[((b0 & 0x03) << 4) as usize] as char);
        }
        [b0, b1] => {
            out.push(B64URL_ALPHABET[(b0 >> 2) as usize] as char);
            out.push(B64URL_ALPHABET[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            out.push(B64URL_ALPHABET[((b1 & 0x0f) << 2) as usize] as char);
        }
        _ => unreachable!(),
    }

    out
}

/// Decodes RFC 4648 §5 unpadded base64url, rejecting padding, non-alphabet bytes, and
/// non-canonical trailing bits.
pub fn base64url_decode(input: &str) -> Result<Vec<u8>, &'static str> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err("invalid base64url length");
    }

    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let chunks = bytes.chunks_exact(4);
    let rem = chunks.remainder();

    for chunk in chunks {
        let v0 = decode_b64url_byte(chunk[0]).ok_or("invalid base64url character")?;
        let v1 = decode_b64url_byte(chunk[1]).ok_or("invalid base64url character")?;
        let v2 = decode_b64url_byte(chunk[2]).ok_or("invalid base64url character")?;
        let v3 = decode_b64url_byte(chunk[3]).ok_or("invalid base64url character")?;
        out.push((v0 << 2) | (v1 >> 4));
        out.push(((v1 & 0x0f) << 4) | (v2 >> 2));
        out.push(((v2 & 0x03) << 6) | v3);
    }

    match rem {
        [] => {}
        [c0, c1] => {
            let v0 = decode_b64url_byte(*c0).ok_or("invalid base64url character")?;
            let v1 = decode_b64url_byte(*c1).ok_or("invalid base64url character")?;
            if (v1 & 0x0f) != 0 {
                return Err("non-canonical base64url trailing bits");
            }
            out.push((v0 << 2) | (v1 >> 4));
        }
        [c0, c1, c2] => {
            let v0 = decode_b64url_byte(*c0).ok_or("invalid base64url character")?;
            let v1 = decode_b64url_byte(*c1).ok_or("invalid base64url character")?;
            let v2 = decode_b64url_byte(*c2).ok_or("invalid base64url character")?;
            if (v2 & 0x03) != 0 {
                return Err("non-canonical base64url trailing bits");
            }
            out.push((v0 << 2) | (v1 >> 4));
            out.push(((v1 & 0x0f) << 4) | (v2 >> 2));
        }
        _ => return Err("invalid base64url length"),
    }

    Ok(out)
}

fn decode_b64url_byte(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

/// RFC 7519 `aud` claim supporting either a single string or an array of audience strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JwtAudience {
    Single(String),
    Multiple(Vec<String>),
}

impl JwtAudience {
    /// Checks whether `expected` is present in the audience claim using constant-time equality.
    pub fn contains_constant_time(&self, expected: &str) -> bool {
        let target = expected.as_bytes();
        match self {
            Self::Single(s) => constant_time_eq(s.as_bytes(), target),
            Self::Multiple(list) => {
                let mut matched = false;
                for item in list {
                    matched |= constant_time_eq(item.as_bytes(), target);
                }
                matched
            }
        }
    }
}

/// Verified JWT claims payload for Bomcad OIDC/SSO bearer tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JwtClaims {
    pub sub: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub iss: String,
    pub aud: JwtAudience,
    pub exp: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nbf: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iat: Option<i64>,
    pub tenant: String,
    pub roles: Vec<Role>,
    #[serde(default)]
    pub companies: Vec<CompanyCode>,
    #[serde(default)]
    pub plants: Vec<PlantId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_agent: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
struct JwtHeader {
    alg: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    typ: Option<String>,
}

/// Constant-time HS256 JWT verifier configured with a shared gateway secret, issuer, and audience.
#[derive(Clone)]
pub struct JwtVerifier {
    secret: Vec<u8>,
    expected_issuer: String,
    expected_audience: String,
    leeway_secs: u64,
}

impl fmt::Debug for JwtVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JwtVerifier")
            .field("secret", &"[REDACTED]")
            .field("expected_issuer", &self.expected_issuer)
            .field("expected_audience", &self.expected_audience)
            .field("leeway_secs", &self.leeway_secs)
            .finish()
    }
}

impl JwtVerifier {
    /// Creates an HS256 JWT verifier requiring a secret of at least 16 bytes and non-empty
    /// `expected_issuer` and `expected_audience`. Defaults to `0` seconds clock leeway.
    pub fn new_hs256(
        secret: impl Into<Vec<u8>>,
        expected_issuer: impl Into<String>,
        expected_audience: impl Into<String>,
    ) -> ErpResult<Self> {
        let secret = secret.into();
        if secret.len() < MIN_HS256_SECRET_BYTES {
            return Err(ErpError::Validation(format!(
                "JWT HS256 secret must be at least {MIN_HS256_SECRET_BYTES} bytes"
            )));
        }
        let expected_issuer = expected_issuer.into().trim().to_string();
        if expected_issuer.is_empty() {
            return Err(ErpError::Validation(
                "JWT expected_issuer must not be empty".into(),
            ));
        }
        let expected_audience = expected_audience.into().trim().to_string();
        if expected_audience.is_empty() {
            return Err(ErpError::Validation(
                "JWT expected_audience must not be empty".into(),
            ));
        }
        Ok(Self {
            secret,
            expected_issuer,
            expected_audience,
            leeway_secs: 0,
        })
    }

    /// Configures clock-skew leeway in seconds for `exp` and `nbf` verification.
    pub fn with_leeway_secs(mut self, leeway_secs: u64) -> Self {
        self.leeway_secs = leeway_secs;
        self
    }

    /// Returns the expected `iss` claim.
    pub fn expected_issuer(&self) -> &str {
        &self.expected_issuer
    }

    /// Returns the expected `aud` claim.
    pub fn expected_audience(&self) -> &str {
        &self.expected_audience
    }

    /// Returns configured clock leeway in seconds.
    pub fn leeway_secs(&self) -> u64 {
        self.leeway_secs
    }

    /// Signs `claims` as a compact HS256 JWT (`header.payload.signature`).
    pub fn sign_hs256(&self, claims: &JwtClaims) -> ErpResult<String> {
        let header = JwtHeader {
            alg: "HS256".to_string(),
            typ: Some("JWT".to_string()),
        };
        let header_json = serde_json::to_vec(&header)?;
        let payload_json = serde_json::to_vec(claims)?;
        let header_b64 = base64url_encode(&header_json);
        let payload_b64 = base64url_encode(&payload_json);
        let signing_input = format!("{header_b64}.{payload_b64}");

        let mut mac = HmacSha256::new_from_slice(&self.secret)
            .map_err(|_| ErpError::Validation("invalid HS256 signing key".into()))?;
        mac.update(signing_input.as_bytes());
        let sig_bytes = mac.finalize().into_bytes();
        let sig_b64 = base64url_encode(&sig_bytes);

        Ok(format!("{signing_input}.{sig_b64}"))
    }

    /// Verifies `token` against `expected_tenant` at the current UTC time.
    pub fn verify_now(&self, token: &str, expected_tenant: &str) -> ErpResult<JwtClaims> {
        self.verify(token, expected_tenant, Utc::now())
    }

    /// Verifies an HS256 JWT's header, HMAC-SHA256 signature (constant-time), `exp`, `nbf`,
    /// `iss`, `aud`, `sub`, `tenant`, `roles`, `companies`, and `plants` claims at `now`.
    pub fn verify(
        &self,
        token: &str,
        expected_tenant: &str,
        now: DateTime<Utc>,
    ) -> ErpResult<JwtClaims> {
        let tenant = validate_tenant_slug(expected_tenant)
            .map_err(|_| jwt_unauthorized("anonymous", expected_tenant))?;

        let mut parts = token.split('.');
        let Some(header_b64) = parts.next() else {
            return Err(jwt_unauthorized("anonymous", &tenant));
        };
        let Some(payload_b64) = parts.next() else {
            return Err(jwt_unauthorized("anonymous", &tenant));
        };
        let Some(sig_b64) = parts.next() else {
            return Err(jwt_unauthorized("anonymous", &tenant));
        };
        if parts.next().is_some()
            || header_b64.is_empty()
            || payload_b64.is_empty()
            || sig_b64.is_empty()
        {
            return Err(jwt_unauthorized("anonymous", &tenant));
        }

        // 1. Validate JWT header strictly before accepting algorithm.
        let header_bytes = base64url_decode(header_b64)
            .map_err(|_| jwt_unauthorized("anonymous", &tenant))?;
        let header: JwtHeader = serde_json::from_slice(&header_bytes)
            .map_err(|_| jwt_unauthorized("anonymous", &tenant))?;
        if !constant_time_eq(header.alg.as_bytes(), b"HS256") {
            return Err(jwt_unauthorized("anonymous", &tenant));
        }
        if let Some(typ) = &header.typ
            && !typ.eq_ignore_ascii_case("jwt")
            && !typ.eq_ignore_ascii_case("at+jwt")
        {
            return Err(jwt_unauthorized("anonymous", &tenant));
        }

        // 2. Verify HMAC-SHA256 signature in constant time before deserializing claims.
        let sig_bytes =
            base64url_decode(sig_b64).map_err(|_| jwt_unauthorized("anonymous", &tenant))?;
        if sig_bytes.len() != 32 {
            return Err(jwt_unauthorized("anonymous", &tenant));
        }
        let signing_input = format!("{header_b64}.{payload_b64}");
        let mut mac = HmacSha256::new_from_slice(&self.secret)
            .map_err(|_| jwt_unauthorized("anonymous", &tenant))?;
        mac.update(signing_input.as_bytes());
        mac.verify_slice(&sig_bytes)
            .map_err(|_| jwt_unauthorized("anonymous", &tenant))?;

        // 3. Parse and validate all security-critical claims.
        let payload_bytes = base64url_decode(payload_b64)
            .map_err(|_| jwt_unauthorized("anonymous", &tenant))?;
        let claims: JwtClaims = serde_json::from_slice(&payload_bytes)
            .map_err(|_| jwt_unauthorized("anonymous", &tenant))?;

        let sub = claims.sub.trim();
        if sub.is_empty() {
            return Err(jwt_unauthorized("anonymous", &tenant));
        }
        if !constant_time_eq(claims.iss.as_bytes(), self.expected_issuer.as_bytes()) {
            return Err(jwt_unauthorized(sub, &tenant));
        }
        if !claims.aud.contains_constant_time(&self.expected_audience) {
            return Err(jwt_unauthorized(sub, &tenant));
        }

        let now_ts = now.timestamp();
        let leeway = i64::try_from(self.leeway_secs).unwrap_or(i64::MAX);
        if now_ts >= claims.exp.saturating_add(leeway) {
            return Err(jwt_unauthorized(sub, &tenant));
        }
        if let Some(nbf) = claims.nbf
            && now_ts.saturating_add(leeway) < nbf
        {
            return Err(jwt_unauthorized(sub, &tenant));
        }

        if !constant_time_eq(claims.tenant.as_bytes(), tenant.as_bytes()) {
            return Err(jwt_unauthorized(sub, &tenant));
        }
        if claims.roles.is_empty() {
            return Err(jwt_unauthorized(sub, &tenant));
        }
        // Hard invariant: agent-flagged JWTs cannot carry elevated commit roles.
        if claims.is_agent == Some(true) && claims.roles.iter().any(|r| *r != Role::Agent) {
            return Err(jwt_unauthorized(sub, &tenant));
        }

        Ok(claims)
    }
}

fn jwt_unauthorized(actor: &str, tenant: &str) -> ErpError {
    ErpError::Unauthorized {
        actor: actor.to_string(),
        permission: "jwt_bearer".to_string(),
        company: tenant.to_string(),
    }
}
