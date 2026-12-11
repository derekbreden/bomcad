use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Default loopback TCP port for the embedded BOMCAD Streamable HTTP MCP server.
pub const DEFAULT_MCP_PORT: u16 = 48271;

/// Default negotiated MCP protocol version when client proposes an unrecognized version.
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-11-25";

/// All MCP protocol revisions accepted by BOMCAD (ordered newest first).
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[
    "2026-07-28",
    "2025-11-25",
    "2025-03-26",
    "2024-11-05",
];

/// Negotiates a protocol version string from the client's requested version.
pub fn negotiate_protocol_version(requested: Option<&str>) -> String {
    if let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        for &supported in SUPPORTED_PROTOCOL_VERSIONS {
            if supported == req {
                return supported.to_string();
            }
        }
    }
    DEFAULT_PROTOCOL_VERSION.to_string()
}

/// Callback invoked on every MCP tool call and `bomcad_open_tab` UI action.
pub type UiEventCallback = Arc<dyn Fn(&AgentUiEvent) + Send + Sync>;

/// One recorded tool invocation in the server's ring-buffered activity log (last 100 calls).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpActivityItem {
    pub id: String,
    pub timestamp: String,
    pub tool: String,
    pub summary: String,
    pub duration_ms: u64,
    pub target_place: Option<String>,
    pub target_id: Option<String>,
    pub ok: bool,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
}

/// Live status snapshot returned to the desktop UI (`bomcad_mcp_status_json`) and diagnostics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpStatus {
    pub running: bool,
    pub host: String,
    pub port: u16,
    pub endpoint_url: String,
    pub connect_command: String,
    pub connected_clients: usize,
    pub request_count: u64,
    pub tools: Vec<String>,
    pub recent_activity: Vec<McpActivityItem>,
    pub last_error: Option<String>,
}

/// Event emitted to the host desktop UI callback on MCP tool activity or live tab navigation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentUiEvent {
    /// `"activity"` for passive tool execution logging, `"open_tab"` for live UI navigation.
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guide: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pick: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep_link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub universal_link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_place: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
}

/// Formats the current wall-clock UTC timestamp as RFC 3339 / ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`)
/// using pure standard library arithmetic (no external date crate needed).
pub fn now_iso8601_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_secs_iso8601(secs)
}

pub(crate) fn format_unix_secs_iso8601(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil_from_days algorithm (exact proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// RFC 3986 percent-encoding for URL query values.
pub fn url_encode_query_value(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Builds `(bomcad://open?..., https://bomcad.com/open?...)` deep link pair from query params.
pub fn build_open_links(params: &[(&str, &str)]) -> (String, String) {
    let encoded: Vec<String> = params
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| format!("{k}={}", url_encode_query_value(v.trim())))
        .collect();
    if encoded.is_empty() {
        (
            "bomcad://open".to_string(),
            "https://bomcad.com/open".to_string(),
        )
    } else {
        let qs = encoded.join("&");
        (
            format!("bomcad://open?{qs}"),
            format!("https://bomcad.com/open?{qs}"),
        )
    }
}
