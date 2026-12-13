//! Local transport for the signed Operations pages in the Mac app. A request goes directly
//! to the existing route handler, without a listener or a workspace-provided web root.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, Uri},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bomcad_erp_core::Role;
use bomcad_server::{AppState, DefaultActorConfig, ServerConfig, WorkspaceMode, build_router};
use serde_json::{Map, Value, json};
use tower::ServiceExt;

use super::{
    Answer, Erp, SUPPORTED_PDF_KINDS, allow, optional_text, required_text, required_workspace,
};

const OP: &str = "erp.workbench";
const REVISIONS: &str = "/api/engineering/revisions";

#[derive(Default)]
pub(super) struct Workbench {
    page: Mutex<Option<Page>>,
    states: Mutex<BTreeMap<PathBuf, Weak<bomcad_server::state::ServerState>>>,
}

impl Erp {
    pub(crate) fn operations_state(&self, root: &Path, refresh: bool) -> anyhow::Result<AppState> {
        let root = root.canonicalize()?;
        check_workspace(&root).map_err(|(_, message)| anyhow::anyhow!(message))?;
        if refresh {
            let mut page = self
                .workbench
                .page
                .lock()
                .map_err(|_| anyhow::anyhow!("Workspace unavailable."))?;
            if page.as_ref().is_some_and(|p| p.root == root) {
                *page = None;
            }
        }
        self.workbench.state(&root)
    }
}

struct Page {
    root: PathBuf,
    id: String,
    router: Router,
    mode: WorkspaceMode,
}

/// Accept a single id, never a free-form suffix or a different resource.
fn item_path(path: &str, prefix: &str, suffix: &str) -> bool {
    path.strip_prefix(prefix)
        .and_then(|p| p.strip_suffix(suffix))
        .is_some_and(|id| !id.is_empty() && !id.contains('/') && !id.contains(".."))
}

/// JavaScript cannot supply an actor, a role, custom headers or a destination outside these
/// routes. Every persistent operation requires a separate, native confirmation.
fn permission(
    method: &str,
    path: &str,
    body: &str,
) -> Result<Option<&'static str>, (&'static str, String)> {
    let denied = || {
        (
            "forbidden",
            "This request is unavailable in Operations.".to_owned(),
        )
    };
    if method == "GET" {
        return match path {
            "/api/overview"
            | "/api/events"
            | "/api/ledger/stock"
            | "/api/procure/orders"
            | "/api/procure/homesodamachine"
            | "/api/finance/trial-balance"
            | "/api/finance/statements"
            | "/api/finance/consolidation"
            | "/api/finance/journal"
            | "/api/finance/periods"
            | "/api/mrp/md04"
            | "/api/compliance/artifacts"
            | "/api/docs/catalog"
            | "/api/copilots/queue"
            | "/api/eto/projects"
            | "/api/ecm/ecos"
            | "/api/sap/audit"
            | "/api/wire/samples"
            | "/api/mes/stations"
            | "/api/field/assets"
            | "/api/wms/overview"
            | "/api/maintenance/overview" => Ok(None),
            p if p
                .strip_prefix("/api/docs/pdf/")
                .is_some_and(|kind| SUPPORTED_PDF_KINDS.contains(&kind)) =>
            {
                Ok(None)
            }
            p if item_path(p, "/api/compliance/artifact/", "/xml") => Ok(None),
            p if p.starts_with("/sap/opu/odata4/bomcad/") && !p.contains("..") => Ok(None),
            p if item_path(p, "/cad/", ".mesh") => Ok(None),
            _ => Err(denied()),
        };
    }
    if method != "POST" {
        return Err(denied());
    }
    let data: Value = serde_json::from_str(body)
        .map_err(|_| ("bad_request", "Expected a JSON request.".to_owned()))?;
    let action = match path {
        "/api/mrp/what-if"
        | "/api/compliance/validate"
        | "/api/sales/atp"
        | "/api/wire/parse"
        | "/api/wms/putaway" => return Ok(None),
        "/api/field/pick-spare" if data["preview_only"] == true => return Ok(None),
        "/api/wms/scan"
            if data["command"]
                .as_str()
                .is_some_and(|c| c.eq_ignore_ascii_case("ParseBarcode")) =>
        {
            return Ok(None);
        }
        "/api/sales/sto-rescue" => "Transfer stock",
        "/api/field/pick-spare" => "Record spare part",
        "/api/mes/operation" => "Record shop floor operation",
        "/api/mes/genealogy" => "Link lot or serial number",
        "/api/mes/qa" => "Record quality check",
        "/api/wms/scan" => "Record warehouse scan",
        "/api/maintenance/meter" => "Update equipment meter",
        "/api/maintenance/breakdown" => "Record equipment breakdown",
        "/api/finance/journal" => "Post journal entry",
        "/api/procure/orders" if data["auto_approve"] == true => {
            "Create and approve purchase order"
        }
        "/api/procure/orders" => "Create purchase order",
        "/api/procure/receive" => "Receive goods",
        "/api/copilots/run/shortage" => "Create shortage proposals",
        "/api/copilots/run/invoice-match" => "Create invoice proposals",
        "/api/copilots/run/sap-repair" => "Create SAP repair proposals",
        p if item_path(p, "/api/finance/journal/", "/reverse") => "Reverse journal entry",
        p if item_path(p, "/api/copilots/proposals/", "/approve") => "Approve proposal",
        p if item_path(p, "/api/copilots/proposals/", "/reject") => "Reject proposal",
        p if item_path(p, "/api/copilots/proposals/", "/execute") => "Execute proposal",
        _ => return Err(denied()),
    };
    Ok(Some(action))
}

/// Revision requests are scoped to one part selected in Engineering. The project-wide
/// role and selected part come from the native sheet, independent of the Operations picker.
fn revision_permission(
    uri: &Uri,
    method: &str,
    body: &str,
    role: &str,
    part: &str,
) -> Result<Option<&'static str>, (&'static str, String)> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Target {
        part: String,
    }
    if role == "engineer" && uri.path() == REVISIONS {
        if method == "GET"
            && axum::extract::Query::<Target>::try_from_uri(uri).is_ok_and(|q| q.part == part)
        {
            return Ok(None);
        }
        if method == "POST"
            && uri.query().is_none()
            && let Ok(value) = serde_json::from_str::<Value>(body)
            && value["part"] == part
        {
            let action = match value["action"].as_str() {
                Some("request" | "create") => "Add revision request",
                Some("correct" | "update") => "Correct revision request",
                Some("withdraw") => "Withdraw revision request",
                Some("approve") if value["confirm"] == true => "Approve revision proposal",
                Some("reject") => "Reject revision proposal",
                _ => return Err(("forbidden", "Select a valid revision action.".into())),
            };
            return Ok(Some(action));
        }
    }
    Err((
        "forbidden",
        "Open this part’s revision requests as Engineer.".into(),
    ))
}

fn check_workspace(root: &Path) -> Result<(), (&'static str, String)> {
    if !root.is_dir() {
        return Err(("not_found", "Choose an existing workspace folder.".into()));
    }
    if root.join("vault.json").is_file() {
        return Err(("forbidden", "Open this company in Books.".into()));
    }
    for file in [
        "server.sqlite",
        "server.sqlite-shm",
        "server.sqlite-wal",
        "server.sqlite-journal",
    ] {
        if root.join(file).is_symlink() {
            return Err(("forbidden", "Open the original workspace folder.".into()));
        }
    }
    Ok(())
}

impl Workbench {
    /// Keep one shared transaction lock per workspace while a page or a paired device uses it.
    fn state(&self, root: &Path) -> anyhow::Result<AppState> {
        let mut states = self
            .states
            .lock()
            .map_err(|_| anyhow::anyhow!("Workspace unavailable."))?;
        if let Some(inner) = states.get(root).and_then(Weak::upgrade) {
            return Ok(AppState { inner });
        }
        states.retain(|_, state| state.strong_count() != 0);
        let actor = DefaultActorConfig {
            role: Role::Auditor,
            actor_id: "mac-auditor".into(),
            display_name: "Mac reader".into(),
        };
        let config = ServerConfig::new(root)
            .with_default_actor(actor)
            .with_hsm_path(Some(root.to_owned()));
        let state = AppState::open_embedded(config)?;
        states.insert(root.to_owned(), Arc::downgrade(&state.inner));
        Ok(state)
    }

    pub(super) fn close(&self, fields: &Map<String, Value>) -> Answer {
        let op = "erp.workbench.close";
        allow(op, fields, &["page"])?;
        let id = required_text(fields, "page", op)?;
        let mut page = self
            .page
            .lock()
            .map_err(|_| ("internal", "Workspace unavailable.".to_owned()))?;
        if page.as_ref().is_some_and(|p| p.id == id) {
            *page = None;
        }
        Ok(Value::Bool(true))
    }

    pub(super) fn request(&self, fields: &Map<String, Value>) -> Answer {
        allow(
            OP,
            fields,
            &[
                "workspace",
                "page",
                "method",
                "path",
                "body",
                "role",
                "revision_part",
                "confirm",
            ],
        )?;
        let root = required_workspace(fields, OP)?
            .canonicalize()
            .map_err(|e| ("not_found", e.to_string()))?;
        check_workspace(&root)?;
        let page = required_text(fields, "page", OP)?;
        let method = required_text(fields, "method", OP)?;
        let uri: Uri = required_text(fields, "path", OP)?
            .parse()
            .map_err(|_| ("bad_request", "Invalid Operations path.".to_owned()))?;
        if uri.scheme().is_some() || uri.authority().is_some() {
            return Err((
                "forbidden",
                "Only local Operations paths are available.".into(),
            ));
        }
        let body = optional_text(fields, "body")?.unwrap_or_default();
        let role = optional_text(fields, "role")?.unwrap_or("auditor");
        if !matches!(
            role,
            "auditor"
                | "agent"
                | "planner"
                | "engineer"
                | "buyer"
                | "shop_floor"
                | "warehouse"
                | "quality"
                | "accountant"
                | "sales"
        ) {
            return Err(("forbidden", "Choose a workspace role.".into()));
        }
        let revision = optional_text(fields, "revision_part")?;
        let edit = if let Some(part) = revision {
            revision_permission(&uri, method, body, role, part)?
        } else {
            permission(method, uri.path(), body)?
        };
        let mut current = self
            .page
            .lock()
            .map_err(|_| ("internal", "Workspace unavailable.".to_owned()))?;
        if current
            .as_ref()
            .is_none_or(|p| p.root != root || p.id != page)
        {
            *current = None;
            let state = self
                .state(&root)
                .map_err(|e| ("internal", format!("Opening workspace: {e:#}")))?;
            *current = Some(Page {
                root,
                id: page.to_owned(),
                mode: state.mode(),
                router: build_router(state),
            });
        }
        let current_page = current.as_ref().unwrap();
        if let Some(action) = edit {
            if current_page.mode == WorkspaceMode::BareReadOnly && revision.is_none() {
                return Err((
                    "forbidden",
                    "This project is read-only. Open an Operations workspace to record changes."
                        .into(),
                ));
            }
            if optional_text(fields, "confirm")? != Some(role) {
                return Ok(json!({"action": action, "role": role}));
            }
        }
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .header("x-bomcad-role", role)
            .header("x-bomcad-actor", format!("bomcad-native-{role}"))
            .body(Body::from(body.to_owned()))
            .map_err(|e| ("bad_request", e.to_string()))?;
        let router = current_page.router.clone();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| ("internal", e.to_string()))?;
        let result = runtime.block_on(async {
            let response = router.oneshot(request).await.unwrap();
            let (parts, body) = response.into_parts();
            let bytes = to_bytes(body, 64 * 1024 * 1024)
                .await
                .map_err(|e| ("internal", e.to_string()))?;
            let header = |name: &str| parts.headers.get(name).and_then(|h| h.to_str().ok());
            Ok(json!({
                "status": parts.status.as_u16(),
                "contentType": header("content-type"),
                "odataVersion": header("odata-version"),
                "body": STANDARD.encode(bytes)
            }))
        });
        if edit.is_some() {
            *current = None;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::SqliteWalServerStore;

    fn request(
        workbench: &Workbench,
        root: &Path,
        method: &str,
        path: &str,
        body: Value,
        role: &str,
        confirm: bool,
    ) -> Answer {
        let mut fields = json!({
            "workspace": root, "page": "local-test", "method": method, "path": path,
            "body": body.to_string(), "role": role,
        });
        if confirm {
            fields["confirm"] = json!(role);
        }
        workbench.request(fields.as_object().unwrap())
    }

    fn decoded(result: &Value) -> String {
        String::from_utf8(STANDARD.decode(result["body"].as_str().unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn reads_real_operations_without_changing_a_project() {
        let tmp = tempfile::tempdir().unwrap();
        let page = Workbench::default();
        for path in [
            "/api/eto/projects",
            "/api/ecm/ecos",
            "/api/sap/audit",
            "/api/field/assets",
            "/api/wire/samples",
            "/api/mes/stations",
            "/api/wms/overview",
            "/api/maintenance/overview",
            "/api/copilots/queue",
            "/api/events?limit=1",
            "/api/finance/journal",
            "/api/compliance/artifacts",
            "/sap/opu/odata4/bomcad/$metadata",
        ] {
            let result = request(
                &page,
                tmp.path(),
                "GET",
                path,
                Value::Null,
                "auditor",
                false,
            )
            .unwrap();
            assert_eq!(result["status"], 200, "{path}: {}", decoded(&result));
        }
        assert!(
            request(
                &page,
                tmp.path(),
                "POST",
                "/api/mes/operation",
                json!({}),
                "shop_floor",
                true
            )
            .is_err()
        );
        let close = |id: &str| {
            page.close(json!({"page": id}).as_object().unwrap())
                .unwrap();
        };
        close("another-page");
        assert!(page.page.lock().unwrap().is_some());
        close("local-test");
        assert!(page.page.lock().unwrap().is_none());
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[test]
    fn revisions_require_explicit_engineer_and_the_selected_part() {
        let get: Uri = format!("{REVISIONS}?part=Gear%20A").parse().unwrap();
        let post: Uri = REVISIONS.parse().unwrap();
        let body = r#"{"part":"Gear A","action":"request","prompt":"Check the fit"}"#;
        assert!(permission("POST", REVISIONS, body).is_err());
        assert!(
            revision_permission(&get, "GET", "", "engineer", "Gear A")
                .unwrap()
                .is_none()
        );
        assert!(
            revision_permission(&post, "POST", body, "engineer", "Gear A")
                .unwrap()
                .is_some()
        );
        assert!(revision_permission(&get, "GET", "", "buyer", "Gear A").is_err());
        assert!(revision_permission(&post, "POST", body, "engineer", "Gear B").is_err());
        assert!(revision_permission(&get, "GET", "", "engineer", "Gear B").is_err());
        let other: Uri = "/api/finance/journal".parse().unwrap();
        assert!(revision_permission(&other, "POST", body, "engineer", "Gear A").is_err());
    }

    #[test]
    fn refuses_untrusted_routes_roles_and_company_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let page = Workbench::default();
        let get = |path: &str, role: &str| {
            request(&page, tmp.path(), "GET", path, Value::Null, role, false)
        };
        for path in [
            "/",
            "/api/books/vaults",
            "/api/engineering/catalog",
            "/cad/../evil.mesh",
            "http://example.org/api/mes/stations",
            "/api/stream",
        ] {
            assert!(get(path, "buyer").is_err(), "{path}");
        }
        assert!(get("/api/mes/stations", "admin").is_err());
        assert!(
            request(
                &page,
                tmp.path(),
                "POST",
                "/api/events",
                json!({}),
                "buyer",
                true
            )
            .is_err()
        );
        std::fs::write(tmp.path().join("vault.json"), b"{}").unwrap();
        assert!(get("/api/mes/stations", "auditor").is_err());
    }

    #[test]
    fn native_and_paired_clients_share_approved_transactions_and_rbac() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        SqliteWalServerStore::open(root.join("server.sqlite")).unwrap();
        let erp = Erp::new(root.to_path_buf());
        let grant = erp.operations_state(root, false).unwrap();
        assert!(grant.inner.web_erp_dir.is_none() && grant.inner.web_viewer_dir.is_none());
        assert!(!root.join(".bomcad").exists());
        let post = |role: &str, confirm: bool| {
            request(
                &erp.workbench,
                root,
                "POST",
                "/api/finance/journal",
                json!({
                    "company": "US01", "posting_date": "2027-01-05",
                    "description": "Workspace test", "currency": "USD",
                    "lines": [
                        {"account": "5300", "side": "debit", "amount": "15.00"},
                        {"account": "2100", "side": "credit", "amount": "15.00"}
                    ],
                }),
                role,
                confirm,
            )
            .unwrap()
        };
        let start = grant.store().latest_seq().unwrap();
        assert_eq!(post("accountant", false)["action"], "Post journal entry");
        assert_eq!(post("buyer", true)["status"], 403);
        assert_eq!(grant.store().latest_seq().unwrap(), start);
        let result = post("accountant", true);
        assert_eq!(result["status"], 200, "{}", decoded(&result));
        assert!(grant.store().latest_seq().unwrap() > start);
        let refreshed = erp.operations_state(root, true).unwrap();
        assert!(Arc::ptr_eq(&grant.inner, &refreshed.inner));
    }

    fn revision_req(
        workbench: &Workbench,
        root: &Path,
        method: &str,
        path: &str,
        body: Value,
        role: &str,
        revision_part: &str,
        confirm: bool,
    ) -> Answer {
        let mut fields = json!({
            "workspace": root,
            "page": "revisions-e2e",
            "method": method,
            "path": path,
            "body": if body.is_null() { String::new() } else { body.to_string() },
            "role": role,
            "revision_part": revision_part,
        });
        if confirm {
            fields["confirm"] = json!(role);
        }
        workbench.request(fields.as_object().unwrap())
    }

    fn decoded_json(result: &Value) -> Value {
        serde_json::from_str(&decoded(result)).unwrap()
    }

    fn attach_test_proposal(
        root: &Path,
        request_id: &str,
        part_id: &str,
        proposal_id: &str,
        summary: &str,
    ) -> String {
        use sha2::{Digest, Sha256};
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        #[derive(serde::Serialize)]
        struct FitDigestInput<'a> {
            status: &'a str,
            summary: &'a str,
            min_clearance_mm: f64,
        }

        #[derive(serde::Serialize)]
        struct ProposalDigestInput<'a> {
            request_id: &'a str,
            part_id: &'a str,
            proposal_number: i64,
            agent_name: &'a str,
            summary: &'a str,
            rationale: &'a str,
            affected_files: &'a [String],
            fit: Option<&'a FitDigestInput<'a>>,
            slice: Option<()>,
            cost: Option<()>,
        }

        let agent_name = "local-test-worker";
        let rationale = "Verified bracket clearance and geometry in isolated copy.";
        let affected_files = vec!["pump_mount.py".to_owned()];
        let fit = FitDigestInput {
            status: "fits",
            summary: "Clearance 0.25 mm with zero overlap",
            min_clearance_mm: 0.25,
        };
        let digest_input = ProposalDigestInput {
            request_id,
            part_id,
            proposal_number: 1,
            agent_name,
            summary,
            rationale,
            affected_files: &affected_files,
            fit: Some(&fit),
            slice: None,
            cost: None,
        };
        let canonical = serde_json::to_vec(&digest_input).unwrap();
        let hash = Sha256::digest(&canonical);
        let mut digest = String::with_capacity(64);
        for b in hash {
            use std::fmt::Write as _;
            let _ = write!(&mut digest, "{b:02x}");
        }
        let affected_json = serde_json::to_string(&affected_files).unwrap();
        let fit_json = serde_json::to_string(&fit).unwrap();
        for s in [
            proposal_id,
            request_id,
            part_id,
            agent_name,
            summary,
            rationale,
            &affected_json,
            &fit_json,
            &digest,
        ] {
            assert!(!s.contains('\''), "test SQL value must not contain single quotes: {s}");
        }

        let sql = format!(
            "PRAGMA foreign_keys = ON;\n\
             BEGIN IMMEDIATE;\n\
             INSERT INTO revision_proposals (\
                 id, request_id, part_id, proposal_number, agent_name, summary, rationale, \
                 affected_files_json, fit_evidence_json, slice_evidence_json, cost_evidence_json, \
                 content_digest, created_at\
             ) VALUES (\
                 '{proposal_id}', '{request_id}', '{part_id}', 1, '{agent_name}', '{summary}', '{rationale}', \
                 '{affected_json}', '{fit_json}', NULL, NULL, '{digest}', '2026-12-12T00:00:00Z'\
             );\n\
             UPDATE revision_requests \
             SET status = 'proposed', version = version + 1, proposal_id = '{proposal_id}', \
                 proposal_digest = '{digest}', updated_at = '2026-12-12T00:00:00Z' \
             WHERE id = '{request_id}' AND part_id = '{part_id}' AND status = 'pending';\n\
             INSERT INTO revision_events (\
                 request_id, part_id, event_type, from_status, to_status, \
                 request_version, actor, actor_role, proposal_id, proposal_digest, note, created_at\
             ) VALUES (\
                 '{request_id}', '{part_id}', 'proposed', 'pending', 'proposed', \
                 2, '{agent_name}', 'agent', '{proposal_id}', '{digest}', '{summary}', '2026-12-12T00:00:00Z'\
             );\n\
             COMMIT;\n"
        );
        let db_path = root.join(".bomcad/revisions.sqlite");
        let mut child = Command::new("sqlite3")
            .arg(&db_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sqlite3 CLI to attach local proposal");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(sql.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "sqlite3 failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        digest
    }

    #[test]
    fn revisions_end_to_end_on_bare_cad_project_through_workbench_router() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let toml_bytes = b"name = \"Pump mount\"\n";
        let parts_bytes = serde_json::to_vec(&json!({
            "schema": 1,
            "roots": ["PM-0001"],
            "parts": [
                {"id": "PM-0001", "name": "Pump mount", "kind": "assembly"},
                {"id": "PM-0002", "name": "Base plate", "kind": "made"},
                {"id": "PM-0003", "name": "Bracket", "kind": "made"}
            ]
        }))
        .unwrap();
        std::fs::write(root.join("bomcad.toml"), toml_bytes).unwrap();
        std::fs::write(root.join("parts.json"), &parts_bytes).unwrap();

        let erp = Erp::new(root.to_path_buf());
        let state = erp.operations_state(root, false).unwrap();
        assert_eq!(state.mode(), WorkspaceMode::BareReadOnly);
        let wb = &erp.workbench;

        // Initial GET succeeds as engineer for the selected part without creating .bomcad/revisions.sqlite.
        let initial = revision_req(
            wb,
            root,
            "GET",
            "/api/engineering/revisions?part=PM-0003",
            Value::Null,
            "engineer",
            "PM-0003",
            false,
        )
        .unwrap();
        assert_eq!(initial["status"], 200, "{}", decoded(&initial));
        let initial_body = decoded_json(&initial);
        assert_eq!(initial_body["ok"], json!(true));
        assert_eq!(initial_body["data"]["applies_changes"], json!(false));
        assert_eq!(initial_body["data"]["part"]["id"], "PM-0003");
        assert_eq!(initial_body["data"]["requests"], json!([]));
        assert!(!root.join(".bomcad/revisions.sqlite").exists());

        // Wrong-part requests (GET and POST) are rejected before reaching the router.
        assert_eq!(
            revision_req(
                wb,
                root,
                "GET",
                "/api/engineering/revisions?part=PM-0002",
                Value::Null,
                "engineer",
                "PM-0003",
                false,
            )
            .unwrap_err()
            .0,
            "forbidden"
        );
        assert_eq!(
            revision_req(
                wb,
                root,
                "POST",
                REVISIONS,
                json!({"action": "request", "part": "PM-0002", "prompt": "Wrong part"}),
                "engineer",
                "PM-0003",
                true,
            )
            .unwrap_err()
            .0,
            "forbidden"
        );

        // Non-engineer roles are rejected on both GET and POST.
        for role in ["auditor", "buyer", "agent", "admin"] {
            assert_eq!(
                revision_req(
                    wb,
                    root,
                    "GET",
                    "/api/engineering/revisions?part=PM-0003",
                    Value::Null,
                    role,
                    "PM-0003",
                    false,
                )
                .unwrap_err()
                .0,
                "forbidden",
                "GET must reject role={role}"
            );
            assert_eq!(
                revision_req(
                    wb,
                    root,
                    "POST",
                    REVISIONS,
                    json!({"action": "request", "part": "PM-0003", "prompt": "Blocked"}),
                    role,
                    "PM-0003",
                    true,
                )
                .unwrap_err()
                .0,
                "forbidden",
                "POST must reject role={role}"
            );
        }

        // Non-revision ERP mutations stay blocked on BareReadOnly projects.
        assert_eq!(
            request(
                wb,
                root,
                "POST",
                "/api/finance/journal",
                json!({}),
                "accountant",
                true,
            )
            .unwrap_err()
            .0,
            "forbidden"
        );

        // Native two-step confirmation + request (create) on BareReadOnly project.
        let create_body = json!({
            "action": "request",
            "part": "PM-0003",
            "prompt": "Thicken bracket foot from 4 mm to 6 mm",
            "constraints": "Preserve 0.20 mm pump-on-bracket clearance"
        });
        let prompt_confirm = revision_req(
            wb,
            root,
            "POST",
            REVISIONS,
            create_body.clone(),
            "engineer",
            "PM-0003",
            false,
        )
        .unwrap();
        assert_eq!(prompt_confirm["action"], "Add revision request");
        assert_eq!(prompt_confirm["role"], "engineer");
        assert!(!root.join(".bomcad/revisions.sqlite").exists());

        let created = revision_req(
            wb,
            root,
            "POST",
            REVISIONS,
            create_body,
            "engineer",
            "PM-0003",
            true,
        )
        .unwrap();
        assert_eq!(created["status"], 200, "{}", decoded(&created));
        let created_body = decoded_json(&created);
        assert_eq!(created_body["ok"], json!(true));
        assert_eq!(created_body["data"]["applies_changes"], json!(false));
        assert_eq!(created_body["data"]["request"]["status"], "pending");
        assert_eq!(created_body["data"]["request"]["version"], 1);
        assert!(root.join(".bomcad/revisions.sqlite").is_file());
        let req1_id = created_body["data"]["request"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Correct (two-step confirmation + version 1 -> 2).
        let correct_body = json!({
            "action": "correct",
            "part": "PM-0003",
            "id": req1_id,
            "expected_version": 1,
            "prompt": "Thicken bracket foot to 6 mm and verify PETG slice"
        });
        let correct_prompt = revision_req(
            wb,
            root,
            "POST",
            REVISIONS,
            correct_body.clone(),
            "engineer",
            "PM-0003",
            false,
        )
        .unwrap();
        assert_eq!(correct_prompt["action"], "Correct revision request");
        let corrected = revision_req(
            wb,
            root,
            "POST",
            REVISIONS,
            correct_body,
            "engineer",
            "PM-0003",
            true,
        )
        .unwrap();
        assert_eq!(corrected["status"], 200, "{}", decoded(&corrected));
        let corrected_body = decoded_json(&corrected);
        assert_eq!(corrected_body["data"]["request"]["version"], 2);
        assert_eq!(corrected_body["data"]["request"]["status"], "pending");

        // Withdraw (two-step confirmation + version 2 -> 3).
        let withdraw_body = json!({
            "action": "withdraw",
            "part": "PM-0003",
            "id": req1_id,
            "expected_version": 2,
            "reason": "Superseded by follow-up request"
        });
        let withdraw_prompt = revision_req(
            wb,
            root,
            "POST",
            REVISIONS,
            withdraw_body.clone(),
            "engineer",
            "PM-0003",
            false,
        )
        .unwrap();
        assert_eq!(withdraw_prompt["action"], "Withdraw revision request");
        let withdrawn = revision_req(
            wb,
            root,
            "POST",
            REVISIONS,
            withdraw_body,
            "engineer",
            "PM-0003",
            true,
        )
        .unwrap();
        assert_eq!(withdrawn["status"], 200, "{}", decoded(&withdrawn));
        let withdrawn_body = decoded_json(&withdrawn);
        assert_eq!(withdrawn_body["data"]["request"]["version"], 3);
        assert_eq!(withdrawn_body["data"]["request"]["status"], "withdrawn");

        // Approve flow: create second request, attach verified local-agent proposal,
        // verify confirm:true body requirement + native two-step confirmation.
        let created2 = revision_req(
            wb,
            root,
            "POST",
            REVISIONS,
            json!({
                "action": "create",
                "part": "PM-0003",
                "prompt": "Thicken foot to 6 mm for approval test"
            }),
            "engineer",
            "PM-0003",
            true,
        )
        .unwrap();
        assert_eq!(created2["status"], 200, "{}", decoded(&created2));
        let req2_id = decoded_json(&created2)["data"]["request"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let digest2 = attach_test_proposal(
            root,
            &req2_id,
            "PM-0003",
            "PROP-APPROVE-01",
            "Thickened foot to 6 mm with 0.25 mm clearance",
        );

        // Approve without JSON confirm:true is denied even with native confirm=true.
        assert_eq!(
            revision_req(
                wb,
                root,
                "POST",
                REVISIONS,
                json!({
                    "action": "approve",
                    "part": "PM-0003",
                    "id": req2_id,
                    "expected_version": 2,
                    "proposal_id": "PROP-APPROVE-01",
                    "proposal_digest": digest2,
                }),
                "engineer",
                "PM-0003",
                true,
            )
            .unwrap_err()
            .0,
            "forbidden"
        );

        let approve_body = json!({
            "action": "approve",
            "part": "PM-0003",
            "id": req2_id,
            "expected_version": 2,
            "confirm": true,
            "proposal_id": "PROP-APPROVE-01",
            "proposal_digest": digest2,
            "note": "Looks good after checking fit"
        });
        let approve_prompt = revision_req(
            wb,
            root,
            "POST",
            REVISIONS,
            approve_body.clone(),
            "engineer",
            "PM-0003",
            false,
        )
        .unwrap();
        assert_eq!(approve_prompt["action"], "Approve revision proposal");
        assert_eq!(approve_prompt["role"], "engineer");

        let approved = revision_req(
            wb,
            root,
            "POST",
            REVISIONS,
            approve_body,
            "engineer",
            "PM-0003",
            true,
        )
        .unwrap();
        assert_eq!(approved["status"], 200, "{}", decoded(&approved));
        let approved_body = decoded_json(&approved);
        assert_eq!(approved_body["data"]["applies_changes"], json!(false));
        assert_eq!(approved_body["data"]["request"]["status"], "approved");
        assert_eq!(approved_body["data"]["request"]["version"], 3);
        assert_eq!(approved_body["data"]["request"]["decision_role"], "engineer");
        assert_eq!(approved_body["data"]["request"]["proposal_digest"], digest2);

        // Reject flow: create third request, attach verified local-agent proposal,
        // verify two-step confirmation and rejection decision persistence.
        let created3 = revision_req(
            wb,
            root,
            "POST",
            REVISIONS,
            json!({
                "action": "request",
                "part": "PM-0003",
                "prompt": "Thicken foot to 8 mm for rejection test"
            }),
            "engineer",
            "PM-0003",
            true,
        )
        .unwrap();
        assert_eq!(created3["status"], 200, "{}", decoded(&created3));
        let req3_id = decoded_json(&created3)["data"]["request"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let digest3 = attach_test_proposal(
            root,
            &req3_id,
            "PM-0003",
            "PROP-REJECT-01",
            "Thickened foot to 8 mm",
        );

        let reject_body = json!({
            "action": "reject",
            "part": "PM-0003",
            "id": req3_id,
            "expected_version": 2,
            "proposal_id": "PROP-REJECT-01",
            "proposal_digest": digest3,
            "reason": "Too heavy for A1 mini bracket"
        });
        let reject_prompt = revision_req(
            wb,
            root,
            "POST",
            REVISIONS,
            reject_body.clone(),
            "engineer",
            "PM-0003",
            false,
        )
        .unwrap();
        assert_eq!(reject_prompt["action"], "Reject revision proposal");
        let rejected = revision_req(
            wb,
            root,
            "POST",
            REVISIONS,
            reject_body,
            "engineer",
            "PM-0003",
            true,
        )
        .unwrap();
        assert_eq!(rejected["status"], 200, "{}", decoded(&rejected));
        let rejected_body = decoded_json(&rejected);
        assert_eq!(rejected_body["data"]["applies_changes"], json!(false));
        assert_eq!(rejected_body["data"]["request"]["status"], "rejected");
        assert_eq!(rejected_body["data"]["request"]["version"], 3);
        assert_eq!(
            rejected_body["data"]["request"]["decision_note"],
            "Too heavy for A1 mini bracket"
        );

        // Storage stays confined strictly to .bomcad/revisions.sqlite; source files and workspace stay clean.
        assert!(!root.join("server.sqlite").exists());
        assert!(root.join(".bomcad/revisions.sqlite").is_file());
        assert_eq!(std::fs::read(root.join("bomcad.toml")).unwrap(), toml_bytes);
        assert_eq!(std::fs::read(root.join("parts.json")).unwrap(), parts_bytes);

        // Symlinked .bomcad/ fails closed (HTTP 422) without writing outside the project root.
        #[cfg(unix)]
        {
            let sym_proj = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            std::fs::write(sym_proj.path().join("bomcad.toml"), toml_bytes).unwrap();
            std::fs::write(sym_proj.path().join("parts.json"), &parts_bytes).unwrap();
            std::os::unix::fs::symlink(outside.path(), sym_proj.path().join(".bomcad")).unwrap();
            let sym_wb = Workbench::default();
            let sym_get = revision_req(
                &sym_wb,
                sym_proj.path(),
                "GET",
                "/api/engineering/revisions?part=PM-0003",
                Value::Null,
                "engineer",
                "PM-0003",
                false,
            )
            .unwrap();
            assert_eq!(sym_get["status"], 422, "{}", decoded(&sym_get));
            let sym_post = revision_req(
                &sym_wb,
                sym_proj.path(),
                "POST",
                REVISIONS,
                json!({"action": "request", "part": "PM-0003", "prompt": "Symlink escape"}),
                "engineer",
                "PM-0003",
                true,
            )
            .unwrap();
            assert_eq!(sym_post["status"], 422, "{}", decoded(&sym_post));
            assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        }
    }
}
