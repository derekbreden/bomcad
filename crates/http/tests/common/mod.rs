use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

pub async fn send(router: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let resp = router
        .clone()
        .oneshot(req)
        .await
        .expect("router oneshot");
    let status = resp.status();
    let headers = resp.headers().clone();
    let is_sse = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("text/event-stream"));
    let bytes = if is_sse {
        let mut body = resp.into_body();
        match body.frame().await {
            Some(Ok(frame)) => frame
                .into_data()
                .map(|b| b.to_vec())
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    } else {
        resp.into_body()
            .collect()
            .await
            .expect("collect body")
            .to_bytes()
            .to_vec()
    };
    (status, headers, bytes)
}

pub async fn send_json(router: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Value) {
    let (status, headers, bytes) = send(router, req).await;
    let body: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "expected JSON body (status {status}): {e}; raw={}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, headers, body)
}

pub fn json_req(
    method: Method,
    uri: &str,
    auth_header: Option<&str>,
    cookie: Option<&str>,
    body: Option<Value>,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(a) = auth_header {
        builder = builder.header(AUTHORIZATION, a);
    }
    if let Some(c) = cookie {
        builder = builder.header(COOKIE, c);
    }
    match body {
        Some(v) => builder
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string()))
            .expect("request"),
        None => builder.body(Body::empty()).expect("request"),
    }
}

pub fn assert_matches_openapi(
    spec: &Value,
    path_template: &str,
    method: Method,
    status: StatusCode,
    body: &Value,
) {
    let method_key = method.as_str().to_ascii_lowercase();
    let responses = &spec["paths"][path_template][&method_key]["responses"];
    let status_key = status.as_u16().to_string();
    let resp_obj = responses
        .get(&status_key)
        .or_else(|| responses.get("default"))
        .unwrap_or_else(|| {
            panic!(
                "OpenAPI spec missing response '{status_key}' (or default) for {method} {path_template}"
            )
        });
    let schema = resp_obj
        .pointer("/content/application~1json/schema")
        .unwrap_or_else(|| {
            panic!(
                "OpenAPI spec missing application/json schema for {method} {path_template} {status_key}"
            )
        });
    let mut doc = schema.clone();
    if let Some(map) = doc.as_object_mut() {
        map.insert("components".to_string(), spec["components"].clone());
    }
    let validator = jsonschema::validator_for(&doc).unwrap_or_else(|e| {
        panic!("invalid OpenAPI JSON Schema for {method} {path_template} {status_key}: {e}")
    });
    let errors: Vec<String> = validator
        .iter_errors(body)
        .map(|e| format!("{} at {}", e, e.instance_path))
        .collect();
    assert!(
        errors.is_empty(),
        "live response for {method} {path_template} ({status_key}) drifted from /api/openapi.json:\n  {}\nbody={body}",
        errors.join("\n  ")
    );
}
