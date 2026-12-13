//! Strict CORS origin allowlist policy (permanently replacing `CorsLayer::permissive()`).
//!
//! Security guarantees:
//! - Exact origin matching only (`scheme://host[:port]`) — never prefix or suffix matching.
//! - Explicitly rejects wildcard `*` and wildcard patterns (especially incompatible with
//!   credentialed `HttpOnly` cookie sessions).
//! - Explicitly rejects the `null` origin, `file://`, `javascript:`, userinfo (`@`), paths,
//!   queries, fragments, and control characters.
//! - Defaults strictly to loopback (`http://127.0.0.1:<port>`, `http://localhost:<port>`) and
//!   Tauri webview (`tauri://localhost`, `https://tauri.localhost`) origins plus explicit
//!   user-configured origins.

use std::collections::BTreeSet;

use bomcad_erp_core::{ErpError, ErpResult};
use serde::{Deserialize, Serialize};

/// Strict exact-match CORS origin allowlist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorsPolicy {
    allowed_origins: BTreeSet<String>,
    allow_credentials: bool,
}

impl CorsPolicy {
    /// Builds the default strict policy for a server bound to `port`:
    /// - `http://127.0.0.1:<port>`
    /// - `http://localhost:<port>`
    /// - `tauri://localhost`
    /// - `https://tauri.localhost`
    ///
    /// Credentials (`HttpOnly` cookies / `Authorization` header) are enabled by default.
    pub fn for_local_port(port: u16) -> Self {
        let mut allowed_origins = BTreeSet::new();
        allowed_origins.insert(format!("http://127.0.0.1:{port}"));
        allowed_origins.insert(format!("http://localhost:{port}"));
        if port == 80 {
            allowed_origins.insert("http://127.0.0.1".to_string());
            allowed_origins.insert("http://localhost".to_string());
        }
        allowed_origins.insert("tauri://localhost".to_string());
        allowed_origins.insert("https://tauri.localhost".to_string());
        Self {
            allowed_origins,
            allow_credentials: true,
        }
    }

    /// Builds the default strict local-port policy plus explicit user-configured origins.
    pub fn for_local_port_with_origins<I, S>(port: u16, extra_origins: I) -> ErpResult<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut policy = Self::for_local_port(port);
        for origin in extra_origins {
            policy.allow_origin(origin)?;
        }
        Ok(policy)
    }

    /// Builds a strict policy from an explicit list of allowed origins (no implicit loopback
    /// defaults). Rejects `*` and any malformed origin.
    pub fn from_origins<I, S>(origins: I) -> ErpResult<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut policy = Self {
            allowed_origins: BTreeSet::new(),
            allow_credentials: true,
        };
        for origin in origins {
            policy.allow_origin(origin)?;
        }
        Ok(policy)
    }

    /// Builds the default strict local-port policy plus an optional comma-separated list of
    /// additional origins (e.g. from `BOMCAD_CORS_ORIGINS`).
    pub fn from_env_csv(port: u16, extra_csv: Option<&str>) -> ErpResult<Self> {
        let mut policy = Self::for_local_port(port);
        if let Some(csv) = extra_csv {
            for item in csv.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                policy.allow_origin(item)?;
            }
        }
        Ok(policy)
    }

    /// Validates and adds an exact origin to the allowlist.
    ///
    /// Rejects `*`, wildcard patterns, `null`, and any malformed origin.
    pub fn allow_origin(&mut self, origin: impl AsRef<str>) -> ErpResult<&mut Self> {
        let canonical = Self::validate_origin(origin.as_ref())?;
        self.allowed_origins.insert(canonical);
        Ok(self)
    }

    /// Builder variant of [`Self::allow_origin`].
    pub fn with_origin(mut self, origin: impl AsRef<str>) -> ErpResult<Self> {
        self.allow_origin(origin)?;
        Ok(self)
    }

    /// Configures whether credentialed cross-origin requests (`Access-Control-Allow-Credentials`)
    /// are permitted. Note that wildcard `*` remains unconditionally forbidden regardless of this
    /// setting.
    pub fn with_credentials(mut self, allow_credentials: bool) -> Self {
        self.allow_credentials = allow_credentials;
        self
    }

    /// Returns whether credentialed requests are enabled on this policy.
    pub fn allow_credentials(&self) -> bool {
        self.allow_credentials
    }

    /// Returns `true` ONLY when `origin` is a safe, non-wildcard exact match in the allowlist.
    pub fn is_origin_allowed(&self, origin: &str) -> bool {
        if origin.is_empty()
            || origin == "*"
            || origin.contains('*')
            || origin.eq_ignore_ascii_case("null")
            || origin
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return false;
        }
        self.allowed_origins.contains(origin)
    }

    /// Re-validates every entry in the policy (useful after deserializing from external config).
    pub fn validate(&self) -> ErpResult<()> {
        for origin in &self.allowed_origins {
            let canonical = Self::validate_origin(origin)?;
            if canonical != *origin {
                return Err(ErpError::Validation(format!(
                    "non-canonical CORS origin '{origin}' (expected '{canonical}')"
                )));
            }
        }
        Ok(())
    }

    /// Returns the immutable set of allowed origins.
    pub fn allowed_origins(&self) -> &BTreeSet<String> {
        &self.allowed_origins
    }

    /// Returns the allowed origins as a sorted `Vec<String>`.
    pub fn allowed_origins_vec(&self) -> Vec<String> {
        self.allowed_origins.iter().cloned().collect()
    }

    /// Validates and canonicalizes a single origin (`scheme://host[:port]`).
    ///
    /// Explicitly rejects `*`, wildcard subdomains, `null`, non-HTTP(S)/Tauri schemes, userinfo,
    /// paths, queries, fragments, and control/whitespace characters.
    pub fn validate_origin(raw: &str) -> ErpResult<String> {
        if raw.bytes().any(|b| b.is_ascii_control()) {
            return Err(ErpError::Validation(
                "CORS origin must not contain control characters".into(),
            ));
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ErpError::Validation("CORS origin must not be empty".into()));
        }
        if trimmed == "*" || trimmed.contains('*') {
            return Err(ErpError::Validation(format!(
                "wildcard CORS origin '{trimmed}' is strictly forbidden when credentials/cookies are enabled"
            )));
        }
        if trimmed.eq_ignore_ascii_case("null") {
            return Err(ErpError::Validation(
                "CORS origin 'null' is strictly forbidden".into(),
            ));
        }
        if trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err(ErpError::Validation(format!(
                "CORS origin '{trimmed}' must not contain whitespace"
            )));
        }

        let Some((scheme_raw, authority)) = trimmed.split_once("://") else {
            return Err(ErpError::Validation(format!(
                "CORS origin '{trimmed}' must have form '<scheme>://<host>[:<port>]'"
            )));
        };

        let scheme = scheme_raw.to_ascii_lowercase();
        if !matches!(scheme.as_str(), "http" | "https" | "tauri") {
            return Err(ErpError::Validation(format!(
                "unsupported CORS origin scheme '{scheme}' in '{trimmed}'"
            )));
        }

        if authority.is_empty()
            || authority.contains('/')
            || authority.contains('?')
            || authority.contains('#')
            || authority.contains('@')
            || authority.contains('\\')
        {
            return Err(ErpError::Validation(format!(
                "CORS origin '{trimmed}' must contain only scheme, host, and optional port (no path, query, fragment, or userinfo)"
            )));
        }

        let (host_lower, port_opt) = parse_host_and_port(authority, trimmed)?;
        match port_opt {
            Some(port) => Ok(format!("{scheme}://{host_lower}:{port}")),
            None => Ok(format!("{scheme}://{host_lower}")),
        }
    }
}

fn parse_host_and_port(authority: &str, full_origin: &str) -> ErpResult<(String, Option<u16>)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let Some((ipv6, after_bracket)) = rest.split_once(']') else {
            return Err(ErpError::Validation(format!(
                "unclosed IPv6 bracket in CORS origin '{full_origin}'"
            )));
        };
        if ipv6.is_empty()
            || !ipv6
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'))
        {
            return Err(ErpError::Validation(format!(
                "invalid IPv6 host in CORS origin '{full_origin}'"
            )));
        }
        let port = if after_bracket.is_empty() {
            None
        } else if let Some(port_str) = after_bracket.strip_prefix(':') {
            Some(parse_port(port_str, full_origin)?)
        } else {
            return Err(ErpError::Validation(format!(
                "invalid trailing characters after IPv6 host in CORS origin '{full_origin}'"
            )));
        };
        return Ok((format!("[{}]", ipv6.to_ascii_lowercase()), port));
    }

    let (host, port) = match authority.rsplit_once(':') {
        Some((h, port_str)) => (h, Some(parse_port(port_str, full_origin)?)),
        None => (authority, None),
    };

    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || host.contains(':')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
    {
        return Err(ErpError::Validation(format!(
            "invalid host '{host}' in CORS origin '{full_origin}'"
        )));
    }

    Ok((host.to_ascii_lowercase(), port))
}

fn parse_port(port_str: &str, full_origin: &str) -> ErpResult<u16> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ErpError::Validation(format!(
            "invalid port '{port_str}' in CORS origin '{full_origin}'"
        )));
    }
    let port: u16 = port_str.parse().map_err(|_| {
        ErpError::Validation(format!(
            "port '{port_str}' out of range in CORS origin '{full_origin}'"
        ))
    })?;
    if port == 0 || port.to_string() != port_str {
        return Err(ErpError::Validation(format!(
            "invalid port '{port_str}' in CORS origin '{full_origin}'"
        )));
    }
    Ok(port)
}
