//! Static web application and 3D viewer asset serving with SPA fallback.
//!
//! Unknown `/api/*` paths always return structured JSON 404 errors rather than falling back to
//! `index.html`.

use std::path::{Path, PathBuf};

use axum::Router;
use axum::extract::Request;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

use crate::envelope::ApiError;

mod embedded_web_dist {
    include!(concat!(env!("OUT_DIR"), "/embedded_web_dist.rs"));
}

/// An explicit directory overrides the packaged app. Development builds can discover a local one.
pub fn locate_web_app_dir(explicit: Option<&Path>, workspace: &Path) -> Option<PathBuf> {
    if let Some(dir) = explicit
        && dir.is_dir()
    {
        return Some(dir.to_path_buf());
    }
    if embedded_web_dist::has_embedded() {
        return None;
    }
    let mut roots = vec![workspace.to_path_buf()];
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().take(5) {
            roots.push(anc.to_path_buf());
        }
    }
    if let Some(repo) = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2) {
        roots.push(repo.to_path_buf());
    }
    for root in roots {
        let dist = root.join("web").join("app").join("dist");
        if dist.join("index.html").is_file() {
            return Some(dist);
        }
    }
    None
}

/// Locates the optional `web/viewer/` directory for the standalone 3D viewer bundle.
pub fn locate_web_viewer_dir(web_app_dir: Option<&Path>, workspace: &Path) -> Option<PathBuf> {
    if web_app_dir.is_none() && embedded_web_dist::has_embedded() {
        return None;
    }
    let mut candidates = Vec::new();
    if let Some(app_dir) = web_app_dir
        && let Some(parent) = app_dir.parent()
    {
        candidates.push(app_dir.join("viewer"));
        candidates.push(parent.join("viewer"));
        if let Some(grandparent) = parent.parent() {
            candidates.push(grandparent.join("viewer"));
        }
    }
    candidates.push(workspace.join("web").join("viewer"));
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("web").join("viewer"));
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().take(5) {
            candidates.push(anc.join("web").join("viewer"));
        }
    }
    if let Some(repo) = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2) {
        candidates.push(repo.join("web").join("viewer"));
    }
    candidates.into_iter().find(|p| p.is_dir())
}

fn is_api_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

fn api_not_found(path: &str) -> Response {
    ApiError::not_found("NOT_FOUND", format!("route '{path}' not found")).into_response()
}

fn serve_embedded_response(path: &str) -> Response {
    if is_api_path(path) {
        return api_not_found(path);
    }
    let trimmed = path.trim_start_matches('/');
    if let Some((bytes, mime)) = embedded_web_dist::lookup(trimmed) {
        let cache = if trimmed.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return (
            StatusCode::OK,
            [
                (CONTENT_TYPE, HeaderValue::from_static(mime)),
                (CACHE_CONTROL, HeaderValue::from_static(cache)),
            ],
            bytes,
        )
            .into_response();
    }
    let looks_like_file = trimmed
        .rsplit('/')
        .next()
        .is_some_and(|seg| seg.contains('.'));
    if !looks_like_file
        && let Some((index_bytes, mime)) = embedded_web_dist::lookup("index.html")
    {
        return (
            StatusCode::OK,
            [
                (CONTENT_TYPE, HeaderValue::from_static(mime)),
                (CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            ],
            index_bytes,
        )
            .into_response();
    }
    (StatusCode::NOT_FOUND, "not found").into_response()
}

async fn status_landing_page() -> Html<&'static str> {
    Html(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Bomcad</title></head>\
         <body><h1>Bomcad</h1><p>This copy of Bomcad has no web app built. In the repository, run \
         <code>npm --prefix web/app ci</code> and <code>npm --prefix web/app run build</code>, then \
         start the server again.</p><p>The API answers at <code>/api/status</code>.</p></body></html>",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_viewer_and_app_come_from_the_same_build() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("web/app/dist");
        let viewer = app.join("viewer");
        std::fs::create_dir_all(&viewer).unwrap();
        std::fs::create_dir_all(root.path().join("web/viewer")).unwrap();
        std::fs::write(app.join("index.html"), "development").unwrap();

        let selected = locate_web_app_dir(None, root.path());
        let selected_viewer = locate_web_viewer_dir(selected.as_deref(), root.path());
        if embedded_web_dist::has_embedded() {
            assert!(selected.is_none());
            assert!(selected_viewer.is_none());
        } else {
            assert_eq!(selected.as_ref(), Some(&app));
            assert_eq!(selected_viewer.as_ref(), Some(&viewer));
        }
        let selected = locate_web_app_dir(Some(&app), root.path());
        assert_eq!(selected.as_ref(), Some(&app));
        assert_eq!(locate_web_viewer_dir(selected.as_deref(), root.path()), Some(viewer));
    }
}

/// Attaches optional `/viewer` and web application static asset serving onto an HTTP router.
pub fn attach_static_assets(
    mut router: Router,
    web_dir: Option<PathBuf>,
    viewer_dir: Option<PathBuf>,
    serve_assets: bool,
) -> Router {
    if let Some(vdir) = viewer_dir {
        router = router.nest_service("/viewer", ServeDir::new(vdir));
    }

    if (serve_assets || web_dir.is_some())
        && let Some(dir) = bomcad_cad_bridge::discover_step_web_dir(&web_dir.as_deref().into_iter().collect::<Vec<_>>())
    {
        for name in ["occt-import-js.js", "occt-import-js.wasm", "license.occt-import-js.txt", "license.occt.txt"] {
            router = router.route_service(&format!("/step/{name}"), ServeFile::new(dir.join(name)));
        }
    }
    if let Some(dir) = web_dir {
        let index_path = dir.join("index.html");
        let has_index = index_path.is_file();
        return router.fallback(move |req: Request| {
            let dir = dir.clone();
            let index_path = index_path.clone();
            async move {
                let path = req.uri().path().to_string();
                if is_api_path(&path) {
                    return api_not_found(&path);
                }
                if has_index {
                    let svc = ServeDir::new(dir).fallback(ServeFile::new(index_path));
                    match svc.oneshot(req).await {
                        Ok(resp) => resp.into_response(),
                        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "asset error").into_response(),
                    }
                } else {
                    match ServeDir::new(dir).oneshot(req).await {
                        Ok(resp) => resp.into_response(),
                        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "asset error").into_response(),
                    }
                }
            }
        });
    }

    if serve_assets && embedded_web_dist::has_embedded() {
        return router.fallback(|req: Request| async move {
            serve_embedded_response(req.uri().path())
        });
    }

    router.fallback(|req: Request| async move {
        let path = req.uri().path();
        if path == "/" {
            status_landing_page().await.into_response()
        } else {
            api_not_found(path)
        }
    })
}
