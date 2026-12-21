//! SSRF-safe HTTP product URL metadata fetcher and filament attribute extractor.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use reqwest::Url;
use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, CONTENT_TYPE, LOCATION};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::service::{IntegrationError, IntegrationResult};

/// Maximum accepted URL length in bytes.
pub const MAX_URL_LEN: usize = 2048;

/// Maximum response body bytes buffered while streaming HTML or JSON.
pub const MAX_BODY_BYTES: usize = 512 * 1024;

/// Maximum manual HTTP redirect hops allowed per request.
pub const MAX_REDIRECTS: usize = 5;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(8);
const USER_AGENT: &str = "Mozilla/5.0 (compatible; Bomcad/1.0; +https://bomcad.com)";
const VALID_SPOOL_GRAMS: &[u32] = &[250, 500, 750, 1000, 2000, 3000, 5000];

/// Request body for fetching metadata from a supplier or store product URL.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ProductUrlRequest {
    pub url: String,
}

/// Structured product metadata extracted from a supplier or store page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductUrlMetadata {
    pub url: String,
    pub canonical_url: String,
    pub title: Option<String>,
    pub vendor: Option<String>,
    pub price: Option<String>,
    pub currency: Option<String>,
    pub spool_grams: Option<u32>,
    pub material: Option<String>,
    pub color: Option<String>,
    pub image_url: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone)]
enum TargetHost {
    Domain(String),
    Ip(IpAddr),
}

#[derive(Debug, Clone)]
struct ValidatedUrl {
    url: Url,
    host: TargetHost,
    port: u16,
}

/// Returns true when an IP address belongs to a private, loopback, link-local,
/// metadata, multicast, documentation, benchmarking, CGNAT, or reserved range.
pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => ipv4_is_blocked(v4),
        IpAddr::V6(v6) => ipv6_is_blocked(v6),
    }
}

fn ipv4_is_blocked(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 240
}

fn ipv6_is_blocked(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return ipv4_is_blocked(v4);
    }
    let s = ip.segments();
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return true;
    }
    // ULA fc00::/7
    if (s[0] & 0xfe00) == 0xfc00 {
        return true;
    }
    // Link-local fe80::/10 and site-local fec0::/10
    if (s[0] & 0xffc0) == 0xfe80 || (s[0] & 0xffc0) == 0xfec0 {
        return true;
    }
    // Documentation 2001:db8::/32 and Teredo 2001::/32
    if s[0] == 0x2001 && (s[1] == 0x0db8 || s[1] == 0x0000) {
        return true;
    }
    // Discard-only 100::/64
    if s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0 {
        return true;
    }
    // Reserved ::/96 (includes IPv4-compatible forms)
    if s[0..6] == [0; 6] {
        return true;
    }
    // IPv4-translated ::ffff:0:0/96
    if s[0..4] == [0; 4] && s[4] == 0xffff && s[5] == 0 {
        let embedded = Ipv4Addr::from(((s[6] as u32) << 16) | (s[7] as u32));
        return ipv4_is_blocked(embedded);
    }
    // NAT64 well-known prefix 64:ff9b::/96 and local-use 64:ff9b:1::/48
    if s[0] == 0x0064 && s[1] == 0xff9b {
        if s[2] == 0x0001 {
            return true;
        }
        if s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0 {
            let embedded = Ipv4Addr::from(((s[6] as u32) << 16) | (s[7] as u32));
            return ipv4_is_blocked(embedded);
        }
    }
    // 6to4 2002::/16 carrying a blocked IPv4 address
    if s[0] == 0x2002 {
        let embedded = Ipv4Addr::from(((s[1] as u32) << 16) | (s[2] as u32));
        return ipv4_is_blocked(embedded);
    }
    false
}

fn is_blocked_hostname(host: &str) -> bool {
    let norm = host.trim_end_matches('.').to_ascii_lowercase();
    norm.is_empty()
        || norm == "localhost"
        || norm == "localhost.localdomain"
        || norm == "metadata.goog"
        || norm.ends_with(".localhost")
        || norm.ends_with(".local")
        || norm.ends_with(".internal")
}

fn validate_url(raw: &str) -> IntegrationResult<ValidatedUrl> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IntegrationError::Validation("url is required".to_string()));
    }
    if trimmed.len() > MAX_URL_LEN {
        return Err(IntegrationError::Validation(format!(
            "url exceeds maximum length of {MAX_URL_LEN} bytes"
        )));
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(IntegrationError::Validation(
            "url contains invalid control characters".to_string(),
        ));
    }

    let url = Url::parse(trimmed)
        .map_err(|e| IntegrationError::Validation(format!("invalid url: {e}")))?;

    if !matches!(url.scheme(), "http" | "https") {
        return Err(IntegrationError::Validation(format!(
            "unsupported url scheme '{}'; only http and https are allowed",
            url.scheme()
        )));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(IntegrationError::Validation(
            "url credentials (userinfo) are not allowed".to_string(),
        ));
    }

    let port = url
        .port_or_known_default()
        .ok_or_else(|| IntegrationError::Validation("url is missing a valid port".to_string()))?;
    if port != 80 && port != 443 {
        return Err(IntegrationError::Validation(format!(
            "port {port} is not allowed; only ports 80 and 443 are permitted"
        )));
    }

    let host_str = url
        .host_str()
        .ok_or_else(|| IntegrationError::Validation("url is missing a host".to_string()))?;

    let host = if host_str.starts_with('[') && host_str.ends_with(']') {
        let inner = &host_str[1..host_str.len() - 1];
        let v6: Ipv6Addr = inner.parse().map_err(|_| {
            IntegrationError::Validation(format!("invalid ipv6 host '{host_str}'"))
        })?;
        if is_blocked_ip(IpAddr::V6(v6)) {
            return Err(IntegrationError::Validation(format!(
                "ip address '{v6}' is blocked"
            )));
        }
        TargetHost::Ip(IpAddr::V6(v6))
    } else if let Ok(v4) = host_str.parse::<Ipv4Addr>() {
        if is_blocked_ip(IpAddr::V4(v4)) {
            return Err(IntegrationError::Validation(format!(
                "ip address '{v4}' is blocked"
            )));
        }
        TargetHost::Ip(IpAddr::V4(v4))
    } else {
        if is_blocked_hostname(host_str) {
            return Err(IntegrationError::Validation(format!(
                "host '{host_str}' is not allowed"
            )));
        }
        TargetHost::Domain(host_str.to_string())
    };

    Ok(ValidatedUrl { url, host, port })
}

async fn resolve_and_pin(validated: &ValidatedUrl) -> IntegrationResult<SocketAddr> {
    match &validated.host {
        TargetHost::Ip(ip) => {
            if is_blocked_ip(*ip) {
                return Err(IntegrationError::Validation(format!(
                    "ip address '{ip}' is blocked"
                )));
            }
            Ok(SocketAddr::new(*ip, validated.port))
        }
        TargetHost::Domain(domain) => {
            let resolved: Vec<SocketAddr> =
                tokio::net::lookup_host((domain.as_str(), validated.port))
                    .await
                    .map_err(|_| {
                        IntegrationError::Validation(format!(
                            "failed to resolve host '{domain}'"
                        ))
                    })?
                    .collect();

            if resolved.is_empty() {
                return Err(IntegrationError::Validation(format!(
                    "host '{domain}' resolved to no addresses"
                )));
            }
            for addr in &resolved {
                if is_blocked_ip(addr.ip()) {
                    return Err(IntegrationError::Validation(format!(
                        "host '{domain}' resolved to a blocked ip address"
                    )));
                }
            }
            // Prefer an IPv4 address when both families resolve cleanly.
            let chosen = resolved
                .iter()
                .copied()
                .find(|a| a.is_ipv4())
                .unwrap_or(resolved[0]);
            Ok(chosen)
        }
    }
}

fn build_pinned_client(
    validated: &ValidatedUrl,
    pinned: SocketAddr,
) -> IntegrationResult<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(TOTAL_TIMEOUT)
        .user_agent(USER_AGENT);

    if let TargetHost::Domain(domain) = &validated.host {
        builder = builder.resolve(domain, pinned);
    }

    builder
        .build()
        .map_err(|e| IntegrationError::Internal(format!("http client init failed: {e}")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyKind {
    Html,
    Json,
}

fn classify_content_type(header_value: Option<&reqwest::header::HeaderValue>) -> Option<BodyKind> {
    let raw = header_value?.to_str().ok()?;
    let essence = raw.split(';').next()?.trim().to_ascii_lowercase();
    match essence.as_str() {
        "text/html" | "application/xhtml+xml" => Some(BodyKind::Html),
        "application/json" | "application/ld+json" => Some(BodyKind::Json),
        other if other.ends_with("+json") => Some(BodyKind::Json),
        _ => None,
    }
}

/// Fetches a supplier or store product URL through strict SSRF controls and extracts
/// structured product and filament metadata.
pub async fn fetch_product_url_metadata(raw_url: &str) -> IntegrationResult<ProductUrlMetadata> {
    let initial = validate_url(raw_url)?;
    let requested_url = initial.url.to_string();
    let mut current = initial;

    for hop in 0..=MAX_REDIRECTS {
        let pinned = resolve_and_pin(&current).await?;
        let client = build_pinned_client(&current, pinned)?;

        let mut resp = client
            .get(current.url.clone())
            .header(
                ACCEPT,
                "text/html,application/xhtml+xml,application/json;q=0.9,*/*;q=0.1",
            )
            .header(ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .send()
            .await
            .map_err(|_| IntegrationError::UpstreamTransport)?;

        let status = resp.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_REDIRECTS {
                return Err(IntegrationError::UpstreamInvalidResponse {
                    provider: "product_url".to_string(),
                    message: format!("exceeded maximum of {MAX_REDIRECTS} redirects"),
                });
            }
            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| IntegrationError::UpstreamInvalidResponse {
                    provider: "product_url".to_string(),
                    message: "redirect response missing Location header".to_string(),
                })?;
            let next_url = current.url.join(loc).map_err(|e| {
                IntegrationError::Validation(format!("invalid redirect target: {e}"))
            })?;
            current = validate_url(next_url.as_str())?;
            continue;
        }

        if !status.is_success() {
            return Err(IntegrationError::UpstreamStatus {
                provider: "product_url".to_string(),
                status: status.as_u16(),
            });
        }

        let body_kind = classify_content_type(resp.headers().get(CONTENT_TYPE)).ok_or_else(|| {
            IntegrationError::UpstreamInvalidResponse {
                provider: "product_url".to_string(),
                message: "unsupported content type; expected HTML, XHTML, or JSON".to_string(),
            }
        })?;

        let mut body = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|_| IntegrationError::UpstreamTransport)?
        {
            let remaining = MAX_BODY_BYTES.saturating_sub(body.len());
            if remaining == 0 {
                break;
            }
            if chunk.len() >= remaining {
                body.extend_from_slice(&chunk[..remaining]);
                break;
            }
            body.extend_from_slice(&chunk);
        }

        let text = String::from_utf8_lossy(&body);
        let final_url = current.url.as_str();
        let mut meta = match body_kind {
            BodyKind::Html => extract_product_metadata_from_html(final_url, &text),
            BodyKind::Json => extract_product_metadata_from_json(final_url, &text),
        };
        meta.url = requested_url;
        return Ok(meta);
    }

    Err(IntegrationError::UpstreamInvalidResponse {
        provider: "product_url".to_string(),
        message: format!("exceeded maximum of {MAX_REDIRECTS} redirects"),
    })
}

/// Extracts product and filament metadata from an HTML document.
pub fn extract_product_metadata_from_html(url: &str, html: &str) -> ProductUrlMetadata {
    let lower = html.to_ascii_lowercase();
    let json_ld_blocks = extract_json_ld_blocks(html, &lower);

    let mut extracted = ExtractedFields::default();
    let mut from_json_ld = false;
    for raw_json in &json_ld_blocks {
        if let Ok(val) = serde_json::from_str::<Value>(raw_json)
            && let Some(ld) = extract_from_json_ld_value(&val, url)
        {
            extracted.merge_missing(ld);
            from_json_ld = true;
        }
    }

    let meta_tags = extract_meta_tags(html, &lower);
    let canonical_link = extract_canonical_link(html, &lower);
    let html_title = extract_title_tag(html, &lower);

    let og_title = meta_tags
        .get("og:title")
        .or_else(|| meta_tags.get("twitter:title"))
        .cloned();
    let og_vendor = meta_tags
        .get("product:brand")
        .or_else(|| meta_tags.get("og:site_name"))
        .cloned();
    let og_price_raw = meta_tags
        .get("product:price:amount")
        .or_else(|| meta_tags.get("og:price:amount"))
        .cloned();
    let og_currency = meta_tags
        .get("product:price:currency")
        .or_else(|| meta_tags.get("og:price:currency"))
        .and_then(|c| normalize_currency(&c));
    let og_image = meta_tags
        .get("og:image:secure_url")
        .or_else(|| meta_tags.get("og:image"))
        .or_else(|| meta_tags.get("twitter:image"))
        .and_then(|img| validate_http_media_url(img, url));
    let og_color = meta_tags.get("product:color").cloned();
    let og_url = meta_tags
        .get("og:url")
        .and_then(|u| validate_http_media_url(u, url));

    let has_og = og_title.is_some()
        || og_vendor.is_some()
        || og_price_raw.is_some()
        || og_image.is_some();

    let (og_price, og_price_currency) = og_price_raw
        .as_deref()
        .map(parse_price_and_currency)
        .unwrap_or((None, None));

    let title = extracted
        .title
        .or(og_title)
        .or_else(|| html_title.clone());
    let vendor = extracted.vendor.or(og_vendor);
    let price = extracted.price.or(og_price);
    let currency = extracted
        .currency
        .or(og_currency)
        .or(og_price_currency);
    let image_url = extracted.image_url.or(og_image);

    let canonical_url = canonical_link
        .as_deref()
        .and_then(|u| validate_http_media_url(u, url))
        .or(extracted.canonical_url)
        .or(og_url)
        .unwrap_or_else(|| url.to_string());

    let url_hint = url_path_and_query(url);
    let material = extracted
        .material
        .as_deref()
        .and_then(infer_material)
        .or_else(|| title.as_deref().and_then(infer_material))
        .or_else(|| html_title.as_deref().and_then(infer_material))
        .or_else(|| infer_material(&url_hint));

    let spool_grams = title
        .as_deref()
        .and_then(infer_spool_grams)
        .or_else(|| html_title.as_deref().and_then(infer_spool_grams))
        .or(extracted.spool_grams)
        .or_else(|| infer_spool_grams(&url_hint));

    let color = extracted
        .color
        .or(og_color)
        .or_else(|| title.as_deref().and_then(infer_color))
        .or_else(|| html_title.as_deref().and_then(infer_color))
        .or_else(|| infer_color(&url_hint));

    let source = if from_json_ld {
        "json-ld"
    } else if has_og {
        "opengraph"
    } else if html_title.is_some() {
        "html-title"
    } else {
        "url-fallback"
    }
    .to_string();

    ProductUrlMetadata {
        url: url.to_string(),
        canonical_url,
        title,
        vendor,
        price,
        currency,
        spool_grams,
        material,
        color,
        image_url,
        source,
    }
}

/// Extracts product and filament metadata from a JSON or JSON-LD document.
pub fn extract_product_metadata_from_json(url: &str, json_text: &str) -> ProductUrlMetadata {
    let mut extracted = ExtractedFields::default();
    let mut source = "url-fallback";

    if let Ok(val) = serde_json::from_str::<Value>(json_text) {
        if let Some(ld) = extract_from_json_ld_value(&val, url) {
            extracted = ld;
            source = "json-ld";
        } else if let Some(shopify) = extract_from_shopify_json(&val, url) {
            extracted = shopify;
            source = "shopify-json";
        }
    }

    let url_hint = url_path_and_query(url);
    let material = extracted
        .material
        .as_deref()
        .and_then(infer_material)
        .or_else(|| extracted.title.as_deref().and_then(infer_material))
        .or_else(|| infer_material(&url_hint));
    let spool_grams = extracted
        .title
        .as_deref()
        .and_then(infer_spool_grams)
        .or(extracted.spool_grams)
        .or_else(|| infer_spool_grams(&url_hint));
    let color = extracted
        .color
        .or_else(|| extracted.title.as_deref().and_then(infer_color))
        .or_else(|| infer_color(&url_hint));

    ProductUrlMetadata {
        url: url.to_string(),
        canonical_url: extracted.canonical_url.unwrap_or_else(|| url.to_string()),
        title: extracted.title,
        vendor: extracted.vendor,
        price: extracted.price,
        currency: extracted.currency,
        spool_grams,
        material,
        color,
        image_url: extracted.image_url,
        source: source.to_string(),
    }
}

#[derive(Debug, Default)]
struct ExtractedFields {
    canonical_url: Option<String>,
    title: Option<String>,
    vendor: Option<String>,
    price: Option<String>,
    currency: Option<String>,
    spool_grams: Option<u32>,
    material: Option<String>,
    color: Option<String>,
    image_url: Option<String>,
}

impl ExtractedFields {
    fn merge_missing(&mut self, other: ExtractedFields) {
        if self.canonical_url.is_none() {
            self.canonical_url = other.canonical_url;
        }
        if self.title.is_none() {
            self.title = other.title;
        }
        if self.vendor.is_none() {
            self.vendor = other.vendor;
        }
        if self.price.is_none() {
            self.price = other.price;
        }
        if self.currency.is_none() {
            self.currency = other.currency;
        }
        if self.spool_grams.is_none() {
            self.spool_grams = other.spool_grams;
        }
        if self.material.is_none() {
            self.material = other.material;
        }
        if self.color.is_none() {
            self.color = other.color;
        }
        if self.image_url.is_none() {
            self.image_url = other.image_url;
        }
    }
}

fn extract_from_json_ld_value(val: &Value, page_url: &str) -> Option<ExtractedFields> {
    let product = find_product_node(val)?;
    let mut out = ExtractedFields::default();

    out.title = non_empty_string(product.get("name"));
    out.vendor = extract_brand_name(product.get("brand"))
        .or_else(|| extract_brand_name(product.get("manufacturer")));
    out.canonical_url = non_empty_string(product.get("url"))
        .and_then(|u| validate_http_media_url(&u, page_url));
    out.image_url = extract_json_ld_image(product.get("image"), page_url);
    out.color = extract_named_or_string(product.get("color"));
    out.material = extract_named_or_string(product.get("material"));
    out.spool_grams = extract_json_ld_weight_grams(product.get("weight"));

    if let Some((price, currency)) = product.get("offers").and_then(extract_offer_price_currency) {
        out.price = price;
        out.currency = currency;
    }

    // For ProductGroup nodes, fill missing offer/image details from the first variant.
    if let Some(variants) = product.get("hasVariant").and_then(Value::as_array) {
        for variant in variants {
            if out.price.is_none()
                && let Some((price, currency)) =
                    variant.get("offers").and_then(extract_offer_price_currency)
            {
                out.price = price;
                if out.currency.is_none() {
                    out.currency = currency;
                }
            }
            if out.image_url.is_none() {
                out.image_url = extract_json_ld_image(variant.get("image"), page_url);
            }
            if out.color.is_none() {
                out.color = extract_named_or_string(variant.get("color"));
            }
            if out.spool_grams.is_none() {
                out.spool_grams = extract_json_ld_weight_grams(variant.get("weight"));
            }
        }
    }

    Some(out)
}

fn find_product_node(val: &Value) -> Option<&serde_json::Map<String, Value>> {
    match val {
        Value::Object(map) => {
            if is_product_type(map.get("@type")) {
                return Some(map);
            }
            if let Some(graph) = map.get("@graph")
                && let Some(found) = find_product_node(graph)
            {
                return Some(found);
            }
            if let Some(main) = map.get("mainEntity")
                && let Some(found) = find_product_node(main)
            {
                return Some(found);
            }
            None
        }
        Value::Array(items) => items.iter().find_map(find_product_node),
        _ => None,
    }
}

fn is_product_type(ty: Option<&Value>) -> bool {
    match ty {
        Some(Value::String(s)) => type_name_is_product(s),
        Some(Value::Array(arr)) => arr
            .iter()
            .any(|v| v.as_str().is_some_and(type_name_is_product)),
        _ => false,
    }
}

fn type_name_is_product(raw: &str) -> bool {
    let tail = raw.rsplit(['/', '#']).next().unwrap_or(raw).trim();
    tail.eq_ignore_ascii_case("product") || tail.eq_ignore_ascii_case("productgroup")
}

fn extract_brand_name(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) => clean_text(s),
        Value::Object(map) => non_empty_string(map.get("name")),
        Value::Array(arr) => arr.iter().find_map(|v| extract_brand_name(Some(v))),
        _ => None,
    }
}

fn extract_named_or_string(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) => clean_text(s),
        Value::Object(map) => non_empty_string(map.get("name")),
        _ => None,
    }
}

fn extract_json_ld_image(val: Option<&Value>, page_url: &str) -> Option<String> {
    match val? {
        Value::String(s) => validate_http_media_url(s, page_url),
        Value::Object(map) => map
            .get("url")
            .or_else(|| map.get("contentUrl"))
            .and_then(Value::as_str)
            .and_then(|s| validate_http_media_url(s, page_url)),
        Value::Array(arr) => arr
            .iter()
            .find_map(|item| extract_json_ld_image(Some(item), page_url)),
        _ => None,
    }
}

fn extract_offer_price_currency(val: &Value) -> Option<(Option<String>, Option<String>)> {
    match val {
        Value::Object(map) => {
            let direct_currency = map
                .get("priceCurrency")
                .and_then(Value::as_str)
                .and_then(normalize_currency);
            let direct_price_val = map.get("price").or_else(|| map.get("lowPrice"));

            if let Some(p_val) = direct_price_val {
                let (price, inferred_curr) = parse_json_price(p_val);
                if price.is_some() {
                    return Some((price, direct_currency.or(inferred_curr)));
                }
            }

            if let Some(spec) = map.get("priceSpecification")
                && let Some((price, spec_curr)) = extract_offer_price_currency(spec)
                && price.is_some()
            {
                return Some((price, direct_currency.or(spec_curr)));
            }

            if let Some(nested) = map.get("offers")
                && let Some((price, nested_curr)) = extract_offer_price_currency(nested)
            {
                return Some((price, direct_currency.or(nested_curr)));
            }

            None
        }
        Value::Array(arr) => {
            // Prefer an in-stock offer when multiple variants are listed.
            let in_stock = arr.iter().find(|o| {
                o.get("availability")
                    .and_then(Value::as_str)
                    .is_some_and(|a| a.to_ascii_lowercase().contains("instock"))
            });
            if let Some(found) = in_stock.and_then(extract_offer_price_currency) {
                return Some(found);
            }
            arr.iter().find_map(extract_offer_price_currency)
        }
        _ => None,
    }
}

fn extract_json_ld_weight_grams(val: Option<&Value>) -> Option<u32> {
    match val? {
        Value::String(s) => infer_spool_grams(s),
        Value::Object(map) => {
            let numeric = match map.get("value")? {
                Value::Number(n) => n.as_f64()?,
                Value::String(s) => s.trim().parse::<f64>().ok()?,
                _ => return None,
            };
            let unit = map
                .get("unitCode")
                .or_else(|| map.get("unitText"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let grams = match unit.as_str() {
                "kg" | "kgm" | "kilogram" | "kilograms" => (numeric * 1000.0).round() as u32,
                "g" | "gr" | "grm" | "gram" | "grams" => numeric.round() as u32,
                _ => return None,
            };
            VALID_SPOOL_GRAMS.contains(&grams).then_some(grams)
        }
        _ => None,
    }
}

fn extract_from_shopify_json(val: &Value, page_url: &str) -> Option<ExtractedFields> {
    let product = val.get("product").and_then(Value::as_object)?;
    let mut out = ExtractedFields::default();
    out.title = non_empty_string(product.get("title"));
    out.vendor = non_empty_string(product.get("vendor"));
    out.image_url = product
        .get("image")
        .and_then(|v| v.get("src"))
        .and_then(Value::as_str)
        .and_then(|s| validate_http_media_url(s, page_url))
        .or_else(|| {
            product
                .get("images")
                .and_then(Value::as_array)
                .and_then(|imgs| {
                    imgs.iter().find_map(|img| {
                        img.get("src")
                            .and_then(Value::as_str)
                            .and_then(|s| validate_http_media_url(s, page_url))
                    })
                })
        });

    if let Some(variant) = product
        .get("variants")
        .and_then(Value::as_array)
        .and_then(|v| v.first())
    {
        if let Some(p) = variant.get("price") {
            let (price, curr) = parse_json_price(p);
            out.price = price;
            out.currency = curr;
        }
        if let Some(grams) = variant
            .get("grams")
            .and_then(Value::as_u64)
            .and_then(|g| u32::try_from(g).ok())
            .filter(|g| VALID_SPOOL_GRAMS.contains(g))
        {
            out.spool_grams = Some(grams);
        }
    }

    Some(out)
}

fn parse_json_price(val: &Value) -> (Option<String>, Option<String>) {
    match val {
        Value::Number(n) => {
            if let Some(f) = n.as_f64()
                && f.is_finite()
                && f >= 0.0
            {
                return (Some(n.to_string()), None);
            }
            (None, None)
        }
        Value::String(s) => parse_price_and_currency(s),
        _ => (None, None),
    }
}

fn parse_price_and_currency(raw: &str) -> (Option<String>, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    let currency = if trimmed.contains('$') {
        Some("USD".to_string())
    } else if trimmed.contains('€') {
        Some("EUR".to_string())
    } else if trimmed.contains('£') {
        Some("GBP".to_string())
    } else if trimmed.contains('¥') {
        Some("JPY".to_string())
    } else {
        None
    };

    let filtered: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
        .collect();
    if filtered.is_empty() {
        return (None, currency);
    }

    // Remove thousands separators when a decimal point follows commas (e.g. 1,299.00).
    let normalized = if filtered.contains('.') {
        filtered.replace(',', "")
    } else if filtered.matches(',').count() == 1 {
        let parts: Vec<&str> = filtered.split(',').collect();
        if parts[1].len() == 2 {
            format!("{}.{}", parts[0], parts[1])
        } else {
            filtered.replace(',', "")
        }
    } else {
        filtered.replace(',', "")
    };

    if normalized.parse::<f64>().is_ok_and(|v| v.is_finite() && v >= 0.0) {
        (Some(normalized), currency)
    } else {
        (None, currency)
    }
}

fn normalize_currency(raw: &str) -> Option<String> {
    let cleaned = raw.trim().to_ascii_uppercase();
    if cleaned.len() == 3 && cleaned.bytes().all(|b| b.is_ascii_alphabetic()) {
        Some(cleaned)
    } else {
        None
    }
}

fn validate_http_media_url(raw: &str, page_url: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URL_LEN {
        return None;
    }
    let candidate = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.starts_with("//") {
        let base = Url::parse(page_url).ok()?;
        if !matches!(base.scheme(), "http" | "https") {
            return None;
        }
        format!("{}:{trimmed}", base.scheme())
    } else {
        return None;
    };

    let parsed = Url::parse(&candidate).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    Some(parsed.to_string())
}

fn extract_json_ld_blocks(html: &str, lower: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut cursor = 0;

    while let Some(rel_start) = lower[cursor..].find("<script") {
        let tag_start = cursor + rel_start;
        let after_name = tag_start + "<script".len();
        let next_byte = lower.as_bytes().get(after_name).copied();
        if !matches!(next_byte, Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/')) {
            cursor = after_name;
            continue;
        }
        let Some(tag_end) = find_tag_close(html, after_name) else {
            break;
        };
        let attrs = parse_html_attrs(&html[after_name..tag_end]);
        let is_ld_json = attrs.iter().any(|(k, v)| {
            k == "type"
                && v.split(';')
                    .next()
                    .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/ld+json"))
        });

        let content_start = tag_end + 1;
        let Some(rel_close) = lower[content_start..].find("</script") else {
            break;
        };
        let content_end = content_start + rel_close;
        if is_ld_json {
            let mut slice = html[content_start..content_end].trim();
            if let Some(stripped) = slice.strip_prefix("<!--") {
                slice = stripped.trim();
                if let Some(s2) = slice.strip_suffix("-->") {
                    slice = s2.trim();
                }
            }
            if !slice.is_empty() {
                blocks.push(slice.to_string());
            }
        }
        cursor = content_end + "</script".len();
    }

    blocks
}

fn extract_meta_tags(html: &str, lower: &str) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let mut cursor = 0;

    while let Some(rel_start) = lower[cursor..].find("<meta") {
        let tag_start = cursor + rel_start;
        let after_name = tag_start + "<meta".len();
        let next_byte = lower.as_bytes().get(after_name).copied();
        if !matches!(next_byte, Some(b' ' | b'\t' | b'\n' | b'\r' | b'/' | b'>')) {
            cursor = after_name;
            continue;
        }
        let Some(tag_end) = find_tag_close(html, after_name) else {
            break;
        };
        let attrs = parse_html_attrs(&html[after_name..tag_end]);
        let mut key = None;
        let mut content = None;
        for (k, v) in attrs {
            if (k == "property" || k == "name") && key.is_none() {
                key = Some(v.trim().to_ascii_lowercase());
            } else if k == "content" {
                content = clean_text(&v);
            }
        }
        if let (Some(k), Some(v)) = (key, content) {
            out.entry(k).or_insert(v);
        }
        cursor = tag_end + 1;
    }

    out
}

fn extract_canonical_link(html: &str, lower: &str) -> Option<String> {
    let mut cursor = 0;

    while let Some(rel_start) = lower[cursor..].find("<link") {
        let tag_start = cursor + rel_start;
        let after_name = tag_start + "<link".len();
        let next_byte = lower.as_bytes().get(after_name).copied();
        if !matches!(next_byte, Some(b' ' | b'\t' | b'\n' | b'\r' | b'/' | b'>')) {
            cursor = after_name;
            continue;
        }
        let tag_end = find_tag_close(html, after_name)?;
        let attrs = parse_html_attrs(&html[after_name..tag_end]);
        let is_canonical = attrs.iter().any(|(k, v)| {
            k == "rel"
                && v.split_whitespace()
                    .any(|tok| tok.eq_ignore_ascii_case("canonical"))
        });
        if is_canonical
            && let Some((_, href)) = attrs.iter().find(|(k, _)| k == "href")
            && let Some(cleaned) = clean_text(href)
        {
            return Some(cleaned);
        }
        cursor = tag_end + 1;
    }

    None
}

fn extract_title_tag(html: &str, lower: &str) -> Option<String> {
    let mut cursor = 0;

    while let Some(rel_start) = lower[cursor..].find("<title") {
        let tag_start = cursor + rel_start;
        let after_name = tag_start + "<title".len();
        let next_byte = lower.as_bytes().get(after_name).copied();
        if !matches!(next_byte, Some(b' ' | b'\t' | b'\n' | b'\r' | b'>')) {
            cursor = after_name;
            continue;
        }
        let tag_end = find_tag_close(html, after_name)?;
        let content_start = tag_end + 1;
        let rel_close = lower[content_start..].find("</title")?;
        let raw = &html[content_start..content_start + rel_close];
        if let Some(cleaned) = clean_text(&decode_html_entities(raw)) {
            return Some(cleaned);
        }
        cursor = content_start + rel_close + "</title".len();
    }

    None
}

fn find_tag_close(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut i = start;
    let mut quote: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => match b {
                b'"' | b'\'' => quote = Some(b),
                b'>' => return Some(i),
                _ => {}
            },
        }
        i += 1;
    }
    None
}

fn parse_html_attrs(input: &str) -> Vec<(String, String)> {
    let bytes = input.as_bytes();
    let mut attrs = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
            && bytes[i] != b'>'
        {
            i += 1;
        }
        let name = input[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            if !name.is_empty() {
                attrs.push((name, String::new()));
            }
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let value = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            let raw = &input[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            decode_html_entities(raw)
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            decode_html_entities(&input[val_start..i])
        };

        if !name.is_empty() {
            attrs.push((name, value));
        }
    }

    attrs
}

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';')
            && semi > 0
            && semi <= 10
        {
            let entity = &after[..semi];
            if let Some(decoded) = decode_single_entity(entity) {
                out.push_str(&decoded);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn decode_single_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".to_string()),
        "lt" => Some("<".to_string()),
        "gt" => Some(">".to_string()),
        "quot" => Some("\"".to_string()),
        "apos" => Some("'".to_string()),
        "nbsp" => Some(" ".to_string()),
        "ndash" => Some("\u{2013}".to_string()),
        "mdash" => Some("\u{2014}".to_string()),
        "trade" => Some("\u{2122}".to_string()),
        "reg" => Some("\u{00AE}".to_string()),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            let code = u32::from_str_radix(&entity[2..], 16).ok()?;
            char::from_u32(code).map(|c| c.to_string())
        }
        _ if entity.starts_with('#') => {
            let code = entity[1..].parse::<u32>().ok()?;
            char::from_u32(code).map(|c| c.to_string())
        }
        _ => None,
    }
}

fn non_empty_string(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str).and_then(clean_text)
}

fn clean_text(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        None
    } else {
        Some(collapsed)
    }
}

fn url_path_and_query(raw_url: &str) -> String {
    let Ok(parsed) = Url::parse(raw_url) else {
        return String::new();
    };
    let mut s = parsed.path().to_string();
    if let Some(q) = parsed.query() {
        s.push(' ');
        s.push_str(q);
    }
    s.replace("%20", " ").replace("%2B", "+").replace("%2b", "+")
}

fn contains_token(haystack_lower: &str, needle: &str, allow_trailing_digits: bool) -> bool {
    let bytes = haystack_lower.as_bytes();
    let nlen = needle.len();
    let mut start = 0;

    while let Some(pos) = haystack_lower[start..].find(needle) {
        let idx = start + pos;
        let before_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let after_idx = idx + nlen;
        let after_ok = if after_idx >= bytes.len() {
            true
        } else if allow_trailing_digits {
            !bytes[after_idx].is_ascii_alphabetic()
        } else {
            !bytes[after_idx].is_ascii_alphanumeric()
        };
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

/// Infers a canonical 3D-printing filament material code from product text or URL slug.
pub fn infer_material(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let patterns: &[(&str, &[&str], bool)] = &[
        ("PET-GF", &["pet-gf", "pet gf", "petgf"], true),
        ("PET-CF", &["pet-cf", "pet cf", "petcf"], true),
        ("PA12-CF", &["pa12-cf", "pa12 cf", "pa12cf"], true),
        ("PA-CF", &["pa-cf", "pa cf", "pacf", "pa6-cf", "pa6 cf", "nylon-cf", "nylon cf"], true),
        ("PETG-CF", &["petg-cf", "petg cf", "petgcf"], true),
        ("PLA-CF", &["pla-cf", "pla cf", "placf"], true),
        ("PLA+", &["pla+", "pla-plus", "pla plus"], false),
        ("PETG", &["petg", "pet-g"], false),
        ("PLA", &["pla"], false),
        ("ASA", &["asa"], false),
        ("ABS", &["abs"], false),
        ("TPU", &["tpu"], true),
        ("PC", &["polycarbonate", "pc"], false),
    ];

    for (canonical, needles, allow_trailing_digits) in patterns {
        for needle in *needles {
            if contains_token(&lower, needle, *allow_trailing_digits) {
                return Some((*canonical).to_string());
            }
        }
    }
    None
}

/// Infers a standard filament spool weight in grams (`250`, `500`, `750`, `1000`, `2000`,
/// `3000`, `5000`) from product text or URL slug.
pub fn infer_spool_grams(text: &str) -> Option<u32> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        if i > 0 && bytes[i - 1].is_ascii_alphanumeric() {
            while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
                i += 1;
            }
            continue;
        }

        let num_start = i;
        let mut saw_dot = false;
        while i < bytes.len() {
            if bytes[i].is_ascii_digit() {
                i += 1;
            } else if bytes[i] == b'.' && !saw_dot && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                saw_dot = true;
                i += 1;
            } else if bytes[i] == b',' && !saw_dot && i + 3 < bytes.len()
                && bytes[i + 1].is_ascii_digit()
                && bytes[i + 2].is_ascii_digit()
                && bytes[i + 3].is_ascii_digit()
            {
                i += 1;
            } else {
                break;
            }
        }
        let num_str = lower[num_start..i].replace(',', "");
        let Ok(value) = num_str.parse::<f64>() else {
            continue;
        };

        let mut u = i;
        while u < bytes.len() && matches!(bytes[u], b' ' | b'\t' | b'-' | b'_') {
            u += 1;
        }
        let unit_start = u;
        while u < bytes.len() && bytes[u].is_ascii_alphabetic() {
            u += 1;
        }
        // Reject units immediately followed by digits (e.g. "500g2").
        if u < bytes.len() && bytes[u].is_ascii_digit() {
            continue;
        }

        let unit = &lower[unit_start..u];
        let grams_opt = match unit {
            "kg" | "kgs" | "kilogram" | "kilograms" => Some((value * 1000.0).round() as u32),
            "g" | "gr" | "gram" | "grams" => Some(value.round() as u32),
            _ => None,
        };
        if let Some(grams) = grams_opt
            && VALID_SPOOL_GRAMS.contains(&grams)
        {
            return Some(grams);
        }
    }

    None
}

/// Infers a color hint from product title or URL path/query tokens.
pub fn infer_color(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let colors: &[(&str, &[&str])] = &[
        ("Black", &["black"]),
        ("White", &["white"]),
        ("Gray", &["gray", "grey"]),
        ("Silver", &["silver"]),
        ("Charcoal", &["charcoal"]),
        ("Red", &["red", "crimson", "scarlet"]),
        ("Blue", &["blue"]),
        ("Navy", &["navy"]),
        ("Cyan", &["cyan"]),
        ("Teal", &["teal"]),
        ("Green", &["green"]),
        ("Olive", &["olive"]),
        ("Lime", &["lime"]),
        ("Yellow", &["yellow"]),
        ("Orange", &["orange"]),
        ("Purple", &["purple", "violet"]),
        ("Pink", &["pink"]),
        ("Magenta", &["magenta"]),
        ("Brown", &["brown"]),
        ("Beige", &["beige"]),
        ("Ivory", &["ivory"]),
        ("Gold", &["gold"]),
        ("Bronze", &["bronze"]),
        ("Copper", &["copper"]),
        ("Natural", &["natural"]),
        ("Transparent", &["transparent", "translucent", "clear"]),
    ];

    for (canonical, needles) in colors {
        for needle in *needles {
            if contains_token(&lower, needle, false) {
                return Some((*canonical).to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ip_blocklist_rejects_private_loopback_metadata_cgnat_and_v6_mapped() {
        let blocked = [
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "10.255.255.255",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.254",
            "0.0.0.0",
            "0.1.2.3",
            "255.255.255.255",
            "224.0.0.1",
            "192.0.0.1",
            "192.0.2.1",
            "198.18.0.1",
            "198.19.255.254",
            "198.51.100.1",
            "203.0.113.1",
            "240.0.0.1",
            "::1",
            "::",
            "::ffff:169.254.169.254",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "fc00::1",
            "fd12:3456:789a::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "64:ff9b::169.254.169.254",
        ];

        for raw in blocked {
            let ip: IpAddr = raw.parse().expect("valid ip literal");
            assert!(is_blocked_ip(ip), "expected {raw} to be blocked");
        }

        let allowed = [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "100.63.255.255",
            "100.128.0.1",
            "172.15.255.255",
            "172.32.0.1",
            "198.17.255.255",
            "198.20.0.1",
            "2606:2800:220:1:248:1893:25c8:1946",
            "2001:4860:4860::8888",
        ];

        for raw in allowed {
            let ip: IpAddr = raw.parse().expect("valid ip literal");
            assert!(!is_blocked_ip(ip), "expected public ip {raw} to be allowed");
        }
    }

    #[tokio::test]
    async fn ssrf_rejects_local_private_metadata_schemes_userinfo_and_ports() {
        let rejected_urls = [
            "http://localhost/product",
            "https://sub.localhost/product",
            "http://127.0.0.1/product",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.1/internal",
            "http://172.16.0.1/internal",
            "http://192.168.1.1/admin",
            "http://100.64.0.1/cgnat",
            "http://[::1]/product",
            "http://[::ffff:169.254.169.254]/latest/meta-data/",
            "http://[fc00::1]/ula",
            "http://2130706433/decimal-loopback",
            "file:///etc/passwd",
            "ftp://example.com/file.html",
            "http://user:pass@example.com/product",
            "https://user@example.com/product",
            "https://example.com:8080/product",
            "http://example.com:22/",
            "",
            "not a url",
        ];

        for url in rejected_urls {
            let err = fetch_product_url_metadata(url)
                .await
                .expect_err(&format!("expected {url} to be rejected"));
            assert!(
                matches!(err, IntegrationError::Validation(_)),
                "expected Validation error for {url}, got {err:?}"
            );
        }

        let too_long = format!("https://example.com/{}", "a".repeat(MAX_URL_LEN));
        let err = fetch_product_url_metadata(&too_long)
            .await
            .expect_err("expected oversized url to be rejected");
        assert!(matches!(err, IntegrationError::Validation(_)));
    }

    #[test]
    fn extracts_json_ld_product_and_graph_metadata() {
        let html = r#"<!doctype html>
        <html>
        <head>
            <title>Fallback Title</title>
            <link rel="canonical" href="https://store.example.com/products/polylite-pet-cf-1kg">
            <script type="application/ld+json">
            {
                "@context": "https://schema.org",
                "@graph": [
                    { "@type": "WebSite", "name": "Filament Depot" },
                    {
                        "@type": "Product",
                        "name": "PolyMaker Fiberon PET-CF Black 1kg",
                        "brand": { "@type": "Brand", "name": "Polymaker" },
                        "image": ["https://cdn.example.com/images/pet-cf-black.jpg"],
                        "offers": {
                            "@type": "Offer",
                            "price": "44.99",
                            "priceCurrency": "USD"
                        }
                    }
                ]
            }
            </script>
        </head>
        <body></body>
        </html>"#;

        let meta = extract_product_metadata_from_html(
            "https://store.example.com/products/polylite-pet-cf-1kg?ref=nav",
            html,
        );
        assert_eq!(meta.source, "json-ld");
        assert_eq!(
            meta.canonical_url,
            "https://store.example.com/products/polylite-pet-cf-1kg"
        );
        assert_eq!(
            meta.title.as_deref(),
            Some("PolyMaker Fiberon PET-CF Black 1kg")
        );
        assert_eq!(meta.vendor.as_deref(), Some("Polymaker"));
        assert_eq!(meta.price.as_deref(), Some("44.99"));
        assert_eq!(meta.currency.as_deref(), Some("USD"));
        assert_eq!(meta.spool_grams, Some(1000));
        assert_eq!(meta.material.as_deref(), Some("PET-CF"));
        assert_eq!(meta.color.as_deref(), Some("Black"));
        assert_eq!(
            meta.image_url.as_deref(),
            Some("https://cdn.example.com/images/pet-cf-black.jpg")
        );
    }

    #[test]
    fn extracts_opengraph_and_rejects_non_http_images() {
        let html = r#"<!doctype html>
        <html>
        <head>
            <meta content="Prusament PETG Jet Black 2 kg" property="og:title">
            <meta property="og:site_name" content="Prusa Research &amp; Co">
            <meta property="product:price:amount" content="59.90">
            <meta property="product:price:currency" content="eur">
            <meta property="og:image" content="javascript:alert(1)">
            <title>Ignored Title</title>
        </head>
        </html>"#;

        let meta = extract_product_metadata_from_html(
            "https://www.prusa3d.com/product/prusament-petg-jet-black-2kg/",
            html,
        );
        assert_eq!(meta.source, "opengraph");
        assert_eq!(meta.title.as_deref(), Some("Prusament PETG Jet Black 2 kg"));
        assert_eq!(meta.vendor.as_deref(), Some("Prusa Research & Co"));
        assert_eq!(meta.price.as_deref(), Some("59.90"));
        assert_eq!(meta.currency.as_deref(), Some("EUR"));
        assert_eq!(meta.spool_grams, Some(2000));
        assert_eq!(meta.material.as_deref(), Some("PETG"));
        assert_eq!(meta.color.as_deref(), Some("Black"));
        assert_eq!(meta.image_url, None);
    }

    #[test]
    fn extracts_shopify_style_html_with_aggregate_offer_and_protocol_relative_image() {
        let html = r#"<!doctype html>
        <html>
        <head>
            <title>Bambu PLA-CF 1kg Lava Gray | Bambu Lab US</title>
            <meta property="og:site_name" content="Bambu Lab US">
            <meta property="og:image:secure_url" content="https://cdn.shopify.com/s/files/1/pla-cf.png">
            <meta property="og:price:amount" content="31.99">
            <meta property="og:price:currency" content="USD">
            <script type="application/ld+json">
            {
                "@context": "https://schema.org/",
                "@type": "Product",
                "name": "Bambu PLA-CF 1kg Lava Gray",
                "image": { "@type": "ImageObject", "url": "//cdn.shopify.com/s/files/1/pla-cf-ld.png" },
                "offers": {
                    "@type": "AggregateOffer",
                    "lowPrice": 27.99,
                    "highPrice": 31.99,
                    "priceCurrency": "USD"
                }
            }
            </script>
        </head>
        </html>"#;

        let meta = extract_product_metadata_from_html(
            "https://us.store.bambulab.com/products/pla-cf",
            html,
        );
        assert_eq!(meta.source, "json-ld");
        assert_eq!(meta.title.as_deref(), Some("Bambu PLA-CF 1kg Lava Gray"));
        assert_eq!(meta.vendor.as_deref(), Some("Bambu Lab US"));
        assert_eq!(meta.price.as_deref(), Some("27.99"));
        assert_eq!(meta.currency.as_deref(), Some("USD"));
        assert_eq!(meta.spool_grams, Some(1000));
        assert_eq!(meta.material.as_deref(), Some("PLA-CF"));
        assert_eq!(meta.color.as_deref(), Some("Gray"));
        assert_eq!(
            meta.image_url.as_deref(),
            Some("https://cdn.shopify.com/s/files/1/pla-cf-ld.png")
        );
    }

    #[test]
    fn infers_all_filament_materials_weights_and_avoids_false_positives() {
        let material_cases = [
            ("Bambu PET-GF Orange 1kg", Some("PET-GF")),
            ("Fiberon PET-CF17 Black 500g", Some("PET-CF")),
            ("Polymaker PA12-CF Black 500 g", Some("PA12-CF")),
            ("Bambu PA6-CF 1kg", Some("PA-CF")),
            ("Nylon PA-CF Carbon Spool", Some("PA-CF")),
            ("Bambu PLA-CF Jeans Blue", Some("PLA-CF")),
            ("Tinmorry PETG-CF Dark Gray", Some("PETG-CF")),
            ("eSUN PLA+ Cold White 1kg", Some("PLA+")),
            ("Overture PETG Clear 1kg", Some("PETG")),
            ("Hatchbox PLA True Red 1kg", Some("PLA")),
            ("Polymaker PolyLite ASA White 3 kg", Some("ASA")),
            ("Voron Spec ABS Black 1kg", Some("ABS")),
            ("NinjaFlex TPU 95A 500g", Some("TPU")),
            ("Prusament PC Blend Natural 1kg", Some("PC")),
            ("Display Stand 10pcs Replacement Clips", None),
        ];

        for (title, expected) in material_cases {
            assert_eq!(
                infer_material(title).as_deref(),
                expected,
                "material mismatch for {title}"
            );
        }

        let weight_cases = [
            ("Sample Spool 250g", Some(250)),
            ("Nylon PA12-CF 500 g", Some(500)),
            ("Prusament 0.75 kg", Some(750)),
            ("Filament 750g", Some(750)),
            ("PLA Basic 1kg", Some(1000)),
            ("PETG 1,000 g", Some(1000)),
            ("Bulk Spool 2 kg", Some(2000)),
            ("Production Spool 3 kg", Some(3000)),
            ("Industrial 5kg Spool", Some(5000)),
            ("NVMe SSD 500GB", None),
            ("Nozzle 0.4mm", None),
        ];

        for (title, expected) in weight_cases {
            assert_eq!(
                infer_spool_grams(title),
                expected,
                "weight mismatch for {title}"
            );
        }

        assert_eq!(infer_color("Ordered Standard Hotend"), None);
        assert_eq!(infer_color("PLA Matte White 1kg").as_deref(), Some("White"));
        assert_eq!(
            infer_color("/products/petg-signal-orange-3kg").as_deref(),
            Some("Orange")
        );
    }

    #[test]
    fn extracts_shopify_json_product_document() {
        let json_body = r#"{
            "product": {
                "title": "PolyLite ASA Red 3 kg",
                "vendor": "Polymaker",
                "image": { "src": "https://cdn.shopify.com/asa-red.jpg" },
                "variants": [
                    { "price": "79.99", "grams": 3000 }
                ]
            }
        }"#;

        let meta = extract_product_metadata_from_json(
            "https://us.polymaker.com/products/polylite-asa.json",
            json_body,
        );
        assert_eq!(meta.source, "shopify-json");
        assert_eq!(meta.title.as_deref(), Some("PolyLite ASA Red 3 kg"));
        assert_eq!(meta.vendor.as_deref(), Some("Polymaker"));
        assert_eq!(meta.price.as_deref(), Some("79.99"));
        assert_eq!(meta.spool_grams, Some(3000));
        assert_eq!(meta.material.as_deref(), Some("ASA"));
        assert_eq!(meta.color.as_deref(), Some("Red"));
        assert_eq!(
            meta.image_url.as_deref(),
            Some("https://cdn.shopify.com/asa-red.jpg")
        );
    }

    #[test]
    fn falls_back_to_title_and_url_when_json_ld_is_malformed() {
        let html = r#"<!doctype html>
        <html>
        <head>
            <script type="application/ld+json">{ invalid json </script>
            <title>Industrial PA12-CF Filament</title>
        </head>
        </html>"#;

        let meta = extract_product_metadata_from_html(
            "https://supplier.example.com/catalog/pa12-cf-black-500g",
            html,
        );
        assert_eq!(meta.source, "html-title");
        assert_eq!(meta.title.as_deref(), Some("Industrial PA12-CF Filament"));
        assert_eq!(meta.material.as_deref(), Some("PA12-CF"));
        assert_eq!(meta.spool_grams, Some(500));
        assert_eq!(meta.color.as_deref(), Some("Black"));
    }

    #[test]
    fn content_type_classifier_accepts_html_xhtml_json_only() {
        use reqwest::header::HeaderValue;

        assert_eq!(
            classify_content_type(Some(&HeaderValue::from_static("text/html; charset=utf-8"))),
            Some(BodyKind::Html)
        );
        assert_eq!(
            classify_content_type(Some(&HeaderValue::from_static("application/xhtml+xml"))),
            Some(BodyKind::Html)
        );
        assert_eq!(
            classify_content_type(Some(&HeaderValue::from_static("application/json"))),
            Some(BodyKind::Json)
        );
        assert_eq!(
            classify_content_type(Some(&HeaderValue::from_static("application/ld+json"))),
            Some(BodyKind::Json)
        );
        assert_eq!(
            classify_content_type(Some(&HeaderValue::from_static("application/pdf"))),
            None
        );
        assert_eq!(
            classify_content_type(Some(&HeaderValue::from_static("image/png"))),
            None
        );
        assert_eq!(classify_content_type(None), None);
    }
}
