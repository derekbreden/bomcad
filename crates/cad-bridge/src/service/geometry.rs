//! 3D model `.mesh` payload serving, CAD project sync, CNC/NC analysis,
//! fit/clearance verification, all-pairs clash scans, and persisted fit rules/runs.

use std::collections::BTreeSet;
use std::sync::Arc;

use bomcad_erp_core::Permission;
use bomcad_fit::{Kind as FitKind, Meant as FitMeant, Options as FitOptions, State as FitState};
use bomcad_ledger::inventory_service::{
    enforce_read, enforce_write, enforce_write_any, resolve_company_code,
};
use bomcad_master::{ItemRecord, ListQuery, MasterStore};
use bomcad_platform_db::{CadFitRuleRow, CadFitRunRow, TenantDb};
use bomcad_print::{NcAnalysisOptions, parse_nc_str};
use bomcad_query::{
    DisplayUnits, Prepared, StockAllowances, analyze_scene, geometry as cad_geometry,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::sync_cad_project_to_tenant_db_checked;

use super::{
    CadBinaryReply, CadCaller, CadOutcome, CadServiceError, CadServiceResult, CompanyOnlyQuery,
    InlineSceneInput, PERMS_ENGINEERING_WRITE, SceneOrPath, confine_host_path,
    load_scene_from_bytes, load_tenant_file_row, read_tenant_file_bytes, resolve_default_plant,
    resolve_scene_with_file_id,
};

#[derive(Debug, Deserialize)]
pub struct CadSyncRequest {
    pub project_root: String,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CncAnalyzeRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
    #[serde(default)]
    pub scene: Option<InlineSceneInput>,
    #[serde(default, alias = "path")]
    pub cad_path: Option<String>,
    #[serde(default)]
    pub display_units: Option<String>,
    #[serde(default)]
    pub allowances: Option<StockAllowances>,
}

#[derive(Debug, Deserialize)]
pub struct NcAnalyzeRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
    #[serde(default, alias = "gcode")]
    pub source: Option<String>,
    #[serde(default)]
    pub nc_path: Option<String>,
    #[serde(default)]
    pub options: Option<NcAnalysisOptions>,
    #[serde(default)]
    pub expected_cad_sha256: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CadFitRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
    #[serde(default)]
    pub scene: Option<SceneOrPath>,
    #[serde(default, alias = "path")]
    pub cad_path: Option<String>,
    pub part_a: String,
    pub part_b: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub min_clearance_mm: Option<f64>,
    #[serde(default)]
    pub max_clearance_mm: Option<f64>,
    #[serde(default)]
    pub pull: Option<[f64; 3]>,
    #[serde(default)]
    pub travel_mm: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub struct CadClashScanRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub scene: Option<SceneOrPath>,
    #[serde(default, alias = "path")]
    pub cad_path: Option<String>,
    #[serde(default)]
    pub clearance_threshold_mm: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListFitRulesQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpsertFitRuleRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub rule_id: Option<String>,
    pub part_id: String,
    pub name: String,
    pub solid_a: String,
    pub solid_b: String,
    pub min_clearance_mm: f64,
    #[serde(default)]
    pub max_clearance_mm: Option<f64>,
    #[serde(default)]
    pub gate_eco: bool,
}

#[derive(Debug, Deserialize)]
pub struct RunFitRulesRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub rule_ids: Vec<String>,
    #[serde(default)]
    pub scene: Option<SceneOrPath>,
    #[serde(default, alias = "path")]
    pub cad_path: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListFitRunsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
}

fn match_solids_flex(prepared: &Prepared, selector: &str) -> Vec<usize> {
    let direct = prepared.matches(selector);
    if !direct.is_empty() {
        return direct;
    }
    let needle = selector.trim().to_ascii_lowercase();
    prepared
        .names()
        .iter()
        .enumerate()
        .filter(|(_, name)| name.to_ascii_lowercase().contains(&needle))
        .map(|(idx, _)| idx)
        .collect()
}

fn aabb_distance_mm(a: [[f64; 3]; 2], b: [[f64; 3]; 2]) -> f64 {
    (0..3)
        .map(|k| (b[0][k] - a[1][k]).max(a[0][k] - b[1][k]).max(0.0).powi(2))
        .sum::<f64>()
        .sqrt()
}

/// Synchronizes a CAD project directory read-only into `MasterStore` (`ItemRecord` + `BomRecord`).
pub fn sync_project(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    req: CadSyncRequest,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let plant = resolve_default_plant(db, &company, req.plant.as_deref())?;
    enforce_write_any(lc, &company, Some(&plant), PERMS_ENGINEERING_WRITE)?;

    let root = confine_host_path(caller.host_roots, &req.project_root)?;
    if !root.is_dir() {
        return Err(CadServiceError::Validation(
            "project_root must point to an existing CAD project directory".into(),
        ));
    }

    let report = sync_cad_project_to_tenant_db_checked(&root, company.as_str(), plant.as_str(), db)?;
    let data = serde_json::to_value(&report)
        .map_err(|e| CadServiceError::Internal(format!("serializing CAD sync report: {e}")))?;

    let event = json!({
        "kind": "cad.project_synced",
        "company": company.as_str(),
        "plant": plant.as_str(),
        "project_id": report.project_id,
        "items_created": report.items_created,
        "items_updated": report.items_updated,
        "boms_created": report.boms_created,
        "boms_updated": report.boms_updated,
        "actor": caller.actor.id,
    });
    Ok(CadOutcome::with_event(data, event))
}

/// Analyzes a 3D scene for CNC machining properties (OBB, MRR, billet sizing, holes/pockets, mass).
pub fn cnc_analyze(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    req: CncAnalyzeRequest,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_read(lc, &company)?;

    let units = match req.display_units.as_deref() {
        None => DisplayUnits::Dual,
        Some(raw) => DisplayUnits::parse(raw).ok_or_else(|| {
            CadServiceError::Validation(format!(
                "invalid display_units '{raw}'; expected 'mm', 'in', or 'dual'"
            ))
        })?,
    };
    let allowances = req.allowances.unwrap_or_default();
    let scene = resolve_scene_with_file_id(
        caller.host_roots,
        db,
        &company,
        req.file_id.as_deref(),
        req.scene,
        req.cad_path.as_deref(),
        "scene",
    )?;
    let analysis = analyze_scene(&scene, units, &allowances);
    let data = serde_json::to_value(&analysis)
        .map_err(|e| CadServiceError::Internal(format!("serializing CNC analysis: {e}")))?;
    Ok(CadOutcome::ok(data))
}

/// Parses NC/G-code source text or stored file for tool tables, RPMs, feeds, work offsets, and staleness.
pub fn nc_analyze(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    req: NcAnalyzeRequest,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_read(lc, &company)?;

    let source = if let Some(s) = req.source.filter(|s| !s.trim().is_empty()) {
        s
    } else if let Some(fid) = req
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (_meta, bytes) = read_tenant_file_bytes(caller.host_roots, db, &company, fid)?;
        String::from_utf8(bytes)
            .map_err(|_| CadServiceError::Validation("stored NC file is not valid UTF-8 text".into()))?
    } else if let Some(path_str) = req
        .nc_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = confine_host_path(caller.host_roots, path_str)?;
        if !p.is_file() {
            return Err(CadServiceError::NotFound("NC program file not found".into()));
        }
        std::fs::read_to_string(&p)
            .map_err(|e| CadServiceError::Validation(format!("cannot read NC file: {e}")))?
    } else {
        return Err(CadServiceError::Validation(
            "nc-analyze requires non-empty 'source' text, 'file_id', or 'nc_path'".into(),
        ));
    };

    let options = req.options.unwrap_or_default();
    let analysis = parse_nc_str(&source, &options)
        .map_err(|e| CadServiceError::Validation(format!("NC G-code analysis failed: {e}")))?;
    let staleness = req
        .expected_cad_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|expected| analysis.check_cad_staleness(expected));

    Ok(CadOutcome::ok(json!({
        "analysis": analysis,
        "staleness": staleness,
    })))
}

/// Returns a binary `.mesh` payload for `<bomcad-viewer>`, converting non-`.mesh` CAD formats on the fly.
pub fn get_model_mesh(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    file_id: &str,
    query: &CompanyOnlyQuery,
) -> CadServiceResult<CadBinaryReply> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let (meta, raw_bytes) = read_tenant_file_bytes(caller.host_roots, db, &company, file_id)?;
    let mesh_bytes = if meta.filename.to_ascii_lowercase().ends_with(".mesh") {
        raw_bytes
    } else {
        let scene = load_scene_from_bytes(&raw_bytes, &meta.filename)?;
        bomcad_io::write_payload(&scene).map_err(|e| {
            CadServiceError::Internal(format!("serializing .mesh payload failed: {e}"))
        })?
    };

    let sha256 = format!("{:x}", Sha256::digest(&mesh_bytes));
    Ok(CadBinaryReply {
        content_type: "application/octet-stream".to_string(),
        filename: None,
        sha256,
        cache_control: Some("private, max-age=300".to_string()),
        bytes: mesh_bytes,
    })
}

/// Evaluates pairwise 3D clearance and interference between `part_a` and `part_b`.
pub fn check_fit(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    req: CadFitRequest,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_read(lc, &company)?;

    let (inline_scene, scene_path) = match req.scene {
        Some(SceneOrPath::Inline(s)) => (Some(s), req.cad_path),
        Some(SceneOrPath::Path(p)) => (None, Some(p)),
        None => (None, req.cad_path),
    };
    let scene = resolve_scene_with_file_id(
        caller.host_roots,
        db,
        &company,
        req.file_id.as_deref(),
        inline_scene,
        scene_path.as_deref(),
        "scene",
    )?;

    let prepared = Prepared::new(Arc::new(scene));
    let a_ids = match_solids_flex(&prepared, &req.part_a);
    let b_ids = match_solids_flex(&prepared, &req.part_b);
    if a_ids.is_empty() {
        return Err(CadServiceError::Validation(format!(
            "part_a '{}' matched zero solids in scene (available: {:?})",
            req.part_a,
            prepared.names()
        )));
    }
    if b_ids.is_empty() {
        return Err(CadServiceError::Validation(format!(
            "part_b '{}' matched zero solids in scene (available: {:?})",
            req.part_b,
            prepared.names()
        )));
    }

    let kind = match req.kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(k) => FitKind::parse(k).ok_or_else(|| {
            CadServiceError::Validation(format!(
                "invalid fit kind '{k}'; expected fixed, sliding, press, or clear"
            ))
        })?,
        None => FitKind::Clear,
    };
    let gap = match (req.min_clearance_mm, req.max_clearance_mm) {
        (Some(lo), Some(hi)) => Some([lo, hi]),
        (Some(lo), None) => Some([lo, f64::INFINITY]),
        (None, Some(hi)) => Some([kind.gap()[0], hi]),
        (None, None) => None,
    };
    let meant = FitMeant {
        kind,
        gap,
        pull: req.pull,
        travel: req.travel_mm,
    };

    let around: Vec<usize> = (0..prepared.names().len())
        .filter(|i| !a_ids.contains(i) && !b_ids.contains(i))
        .collect();
    let report = bomcad_fit::measure(
        &prepared,
        &a_ids,
        &b_ids,
        &around,
        &meant,
        &FitOptions::default(),
    )
    .map_err(|e| CadServiceError::Validation(format!("fit clearance check failed: {e}")))?;

    let least_clearance_mm = report.least.as_ref().map(|l| l.mm);
    let passed = report.state == FitState::Fits;
    let summary = report.summary_of(&req.part_a, &req.part_b);
    let reasons = report.reasons_of(&req.part_a, &req.part_b);

    Ok(CadOutcome::ok(json!({
        "company": company.as_str(),
        "part_a": req.part_a,
        "part_b": req.part_b,
        "state": report.state,
        "passed": passed,
        "least_clearance_mm": least_clearance_mm,
        "interference_mm3": report.interference_mm3,
        "summary": summary,
        "reasons": reasons,
        "report": report,
    })))
}

fn fit_part(
    db: &TenantDb,
    company: &super::CompanyCode,
    file_id: Option<&str>,
    has_other_source: bool,
    requested: Option<&str>,
) -> CadServiceResult<Option<String>> {
    let requested = requested.map(str::trim).filter(|s| !s.is_empty());
    let Some(file_id) = file_id else {
        return Ok(requested.map(str::to_owned));
    };
    if has_other_source {
        return Err(CadServiceError::Validation(
            "Choose one assembly source for this check.".into(),
        ));
    }
    let file = load_tenant_file_row(db, company, file_id)?;
    let kind = file.linked_entity_kind.as_deref().unwrap_or_default().trim().to_ascii_lowercase();
    let linked = file.linked_entity_id.as_deref().map(str::trim)
        .filter(|id| !id.is_empty() && matches!(kind.as_str(), "item" | "part" | "cad_model"));
    let part = if let Some(id) = linked {
        Some(id.to_owned())
    } else {
        db.with_reader(|conn| {
            let mut query = ListQuery {
                company: Some(company.as_str().to_owned()),
                limit: Some(1000),
                ..Default::default()
            };
            let mut found = None;
            loop {
                let page = MasterStore::list::<ItemRecord>(conn, &query)?;
                if page.items.is_empty() { break; }
                query.offset += page.items.len();
                for row in page.items {
                    let item = row.data;
                    if item.cad_file.as_deref() != Some(file_id) { continue; }
                    if let Some(digest) = item.cad_digest.as_deref().map(str::trim).filter(|s| !s.is_empty())
                        && !digest.trim_start_matches("sha256:").eq_ignore_ascii_case(&file.sha256)
                    {
                        continue;
                    }
                    if found.is_some() { return Ok(None); }
                    found = Some(item.id.to_string());
                }
                if query.offset as u64 >= page.total { break; }
            }
            Ok(found)
        })?
    };
    if requested.is_some() && requested != part.as_deref() {
        return Err(CadServiceError::Validation(
            "The selected file is not linked to the requested part.".into(),
        ));
    }
    Ok(part)
}

/// Runs an all-pairs interference and clearance scan across solids in a 3D scene and
/// persists the run in `cad_fit_runs`.
pub fn clash_scan(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    req: CadClashScanRequest,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::WriteDraft)?;

    let file_id_str = req
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let part_id = fit_part(
        db, &company, file_id_str.as_deref(), req.scene.is_some() || req.cad_path.is_some(),
        req.part_id.as_deref(),
    )?;

    let (inline_scene, scene_path) = match req.scene {
        Some(SceneOrPath::Inline(s)) => (Some(s), req.cad_path),
        Some(SceneOrPath::Path(p)) => (None, Some(p)),
        None => (None, req.cad_path),
    };
    let scene = resolve_scene_with_file_id(
        caller.host_roots,
        db,
        &company,
        file_id_str.as_deref(),
        inline_scene,
        scene_path.as_deref(),
        "scene",
    )?;

    let prepared = Prepared::new(Arc::new(scene));
    let names = prepared.names();
    let solid_count = names.len();
    let threshold_mm = req
        .clearance_threshold_mm
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.0);

    let mut pairs_checked: usize = 0;
    let mut clash_count: usize = 0;
    let mut tight_count: usize = 0;
    let mut min_clearance_mm: Option<f64> = None;
    let mut pairs_out: Vec<Value> = Vec::new();

    for i in 0..solid_count {
        for j in (i + 1)..solid_count {
            pairs_checked += 1;
            let box_dist = match (prepared.bounds(i), prepared.bounds(j)) {
                (Some(ba), Some(bb)) => aabb_distance_mm(ba, bb),
                _ => 0.0,
            };

            let measure_exact = box_dist <= threshold_mm.max(0.001) || solid_count <= 25;
            if !measure_exact {
                min_clearance_mm = Some(match min_clearance_mm {
                    Some(cur) => cur.min(box_dist),
                    None => box_dist,
                });
                continue;
            }

            let (mesh_a, mesh_b) = match (prepared.mesh(i), prepared.mesh(j)) {
                (Ok(a), Ok(b)) => (a, b),
                (Err(e), _) | (_, Err(e)) => {
                    pairs_out.push(json!({
                        "solid_a": names[i],
                        "solid_b": names[j],
                        "status": "unknown",
                        "clash": false,
                        "clearance_mm": null,
                        "intersection_volume_mm3": null,
                        "error": format!("{e:#}"),
                    }));
                    continue;
                }
            };

            match cad_geometry::gap(&mesh_a, &mesh_b, [0.0; 3]) {
                Ok(gap) => {
                    let overlap_vol = gap.intersection_volume_mm3.unwrap_or(0.0);
                    let is_clash = overlap_vol > cad_geometry::CONTACT_RESIDUE_MM3;
                    let clearance = gap.clearance_mm.unwrap_or(gap.surface_distance_mm);
                    let is_tight = !is_clash && threshold_mm > 0.0 && clearance < threshold_mm;

                    if is_clash {
                        clash_count += 1;
                    } else if is_tight {
                        tight_count += 1;
                    }
                    min_clearance_mm = Some(match min_clearance_mm {
                        Some(cur) => cur.min(clearance),
                        None => clearance,
                    });

                    let status = if is_clash {
                        "clash"
                    } else if is_tight {
                        "tight"
                    } else {
                        "clear"
                    };

                    pairs_out.push(json!({
                        "solid_a": names[i],
                        "solid_b": names[j],
                        "status": status,
                        "clash": is_clash,
                        "clearance_mm": (clearance * 10000.0).round() / 10000.0,
                        "surface_distance_mm": (gap.surface_distance_mm * 10000.0).round() / 10000.0,
                        "intersection_volume_mm3": (overlap_vol * 10000.0).round() / 10000.0,
                        "point_a": gap.point_a,
                        "point_b": gap.point_b,
                        "volume_error": gap.volume_error,
                    }));
                }
                Err(e) => {
                    pairs_out.push(json!({
                        "solid_a": names[i],
                        "solid_b": names[j],
                        "status": "unknown",
                        "clash": false,
                        "clearance_mm": null,
                        "intersection_volume_mm3": null,
                        "error": format!("{e:#}"),
                    }));
                }
            }
        }
    }

    pairs_out.sort_by(|a, b| {
        let a_clash = a["clash"].as_bool().unwrap_or(false);
        let b_clash = b["clash"].as_bool().unwrap_or(false);
        b_clash
            .cmp(&a_clash)
            .then_with(|| {
                let av = a["intersection_volume_mm3"].as_f64().unwrap_or(0.0);
                let bv = b["intersection_volume_mm3"].as_f64().unwrap_or(0.0);
                bv.total_cmp(&av)
            })
            .then_with(|| {
                let ac = a["clearance_mm"].as_f64().unwrap_or(f64::INFINITY);
                let bc = b["clearance_mm"].as_f64().unwrap_or(f64::INFINITY);
                ac.total_cmp(&bc)
            })
    });

    let incomplete = pairs_checked == 0 || pairs_out.iter().any(|pair| pair["status"] == "unknown");
    let verdict = if clash_count > 0 {
        "fail"
    } else if incomplete {
        "unmeasured"
    } else if tight_count > 0 {
        "warn"
    } else {
        "pass"
    };
    let passed = verdict == "pass";
    let rounded_min = min_clearance_mm.map(|v| (v * 10000.0).round() / 10000.0);

    let seq = db.next_sequence(&format!("FITRUN-{}", company.as_str()))?;
    let run_id = format!("FITRUN-{seq:06}");
    let results_payload = json!({
        "kind": "clash_scan",
        "solid_count": solid_count,
        "pairs_checked": pairs_checked,
        "clash_count": clash_count,
        "tight_count": tight_count,
        "clearance_threshold_mm": threshold_mm,
        "min_clearance_mm": rounded_min,
        "pairs": pairs_out,
    });
    let run_row = CadFitRunRow {
        run_id: run_id.clone(),
        company: company.clone(),
        file_id: file_id_str.clone().unwrap_or_else(|| "inline".to_string()),
        part_id: part_id.clone(),
        verdict: verdict.to_string(),
        results_json: serde_json::to_string(&results_payload)
            .map_err(|e| CadServiceError::Internal(format!("serializing clash scan run: {e}")))?,
        created_at: Utc::now().to_rfc3339(),
        actor_id: caller.user_id.to_string(),
    };
    db.insert_cad_fit_run(&run_row)?;

    let event = json!({
        "kind": "cad.clash_scan_completed",
        "company": company.as_str(),
        "run_id": run_id,
        "file_id": run_row.file_id,
        "part_id": part_id,
        "clash_count": clash_count,
        "verdict": verdict,
        "actor": caller.user_id,
    });
    Ok(CadOutcome::with_event(
        json!({
            "run_id": run_id,
            "company": company.as_str(),
            "file_id": run_row.file_id,
            "part_id": part_id,
            "solid_count": solid_count,
            "pairs_checked": pairs_checked,
            "clash_count": clash_count,
            "tight_count": tight_count,
            "clearance_threshold_mm": threshold_mm,
            "min_clearance_mm": rounded_min,
            "verdict": verdict,
            "passed": passed,
            "pairs": pairs_out,
        }),
        event,
    ))
}

pub fn list_fit_rules(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    query: &ListFitRulesQuery,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let rules = db.list_cad_fit_rules(&company, query.part_id.as_deref())?;
    Ok(CadOutcome::ok(json!({
        "company": company.as_str(),
        "rules": rules,
    })))
}

pub fn upsert_fit_rule(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    req: UpsertFitRuleRequest,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::EditEngineeringMaster)?;

    let part_id = req.part_id.trim();
    let name = req.name.trim();
    let solid_a = req.solid_a.trim();
    let solid_b = req.solid_b.trim();
    if part_id.is_empty() || name.is_empty() || solid_a.is_empty() || solid_b.is_empty() {
        return Err(CadServiceError::Validation(
            "part_id, name, solid_a, and solid_b must not be empty".into(),
        ));
    }
    if !req.min_clearance_mm.is_finite() {
        return Err(CadServiceError::Validation(
            "min_clearance_mm must be finite".into(),
        ));
    }
    if let Some(max_c) = req.max_clearance_mm
        && (!max_c.is_finite() || max_c < req.min_clearance_mm)
    {
        return Err(CadServiceError::Validation(
            "max_clearance_mm must be finite and >= min_clearance_mm".into(),
        ));
    }

    let rule_id = match req
        .rule_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("FITRULE-{}", company.as_str()))?;
            format!("FITRULE-{seq:05}")
        }
    };

    let row = CadFitRuleRow {
        rule_id,
        company: company.clone(),
        part_id: part_id.to_string(),
        name: name.to_string(),
        solid_a: solid_a.to_string(),
        solid_b: solid_b.to_string(),
        min_clearance_mm: req.min_clearance_mm,
        max_clearance_mm: req.max_clearance_mm,
        gate_eco: req.gate_eco,
        created_at: Utc::now().to_rfc3339(),
    };
    db.upsert_cad_fit_rule(&row)?;

    Ok(CadOutcome::ok(json!({ "rule": row })))
}

pub fn delete_fit_rule(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    rule_id: &str,
    query: &CompanyOnlyQuery,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::EditEngineeringMaster)?;

    let rules = db.list_cad_fit_rules(&company, None)?;
    if !rules.iter().any(|r| r.rule_id == rule_id) {
        return Err(CadServiceError::NotFound(format!(
            "CAD fit rule '{rule_id}' not found"
        )));
    }
    let deleted = db.delete_cad_fit_rule(rule_id)?;
    Ok(CadOutcome::ok(json!({
        "deleted": deleted,
        "rule_id": rule_id,
    })))
}

pub fn run_fit_rules(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    req: RunFitRulesRequest,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::WriteDraft)?;

    let file_id_str = req
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let resolved_part_id = fit_part(
        db, &company, file_id_str.as_deref(), req.scene.is_some() || req.cad_path.is_some(),
        req.part_id.as_deref(),
    )?.ok_or_else(|| CadServiceError::Validation(
        "Choose an assembly linked to the part whose fit rules you want to check.".into(),
    ))?;
    let mut rules = db.list_cad_fit_rules(&company, Some(&resolved_part_id))?;
    if !req.rule_ids.is_empty() {
        let wanted: BTreeSet<&str> = req.rule_ids.iter().map(String::as_str).collect();
        rules.retain(|r| wanted.contains(r.rule_id.as_str()));
        if rules.len() != wanted.len() {
            return Err(CadServiceError::Validation(
                "Every rule must belong to the selected assembly's part.".into(),
            ));
        }
    }
    if rules.is_empty() {
        return Err(CadServiceError::Validation(
            "no CAD fit rules found matching the requested part_id / rule_ids".into(),
        ));
    }

    let (inline_scene, scene_path) = match req.scene {
        Some(SceneOrPath::Inline(s)) => (Some(s), req.cad_path),
        Some(SceneOrPath::Path(p)) => (None, Some(p)),
        None => (None, req.cad_path),
    };
    let scene = resolve_scene_with_file_id(
        caller.host_roots,
        db,
        &company,
        file_id_str.as_deref(),
        inline_scene,
        scene_path.as_deref(),
        "scene",
    )?;
    let prepared = Prepared::new(Arc::new(scene));

    let mut results = Vec::with_capacity(rules.len());
    let mut passed_count: usize = 0;
    let mut failed_count: usize = 0;

    for rule in &rules {
        let a_ids = match_solids_flex(&prepared, &rule.solid_a);
        let b_ids = match_solids_flex(&prepared, &rule.solid_b);
        if a_ids.is_empty() || b_ids.is_empty() {
            failed_count += 1;
            results.push(json!({
                "rule_id": rule.rule_id,
                "name": rule.name,
                "solid_a": rule.solid_a,
                "solid_b": rule.solid_b,
                "min_clearance_mm": rule.min_clearance_mm,
                "max_clearance_mm": rule.max_clearance_mm,
                "gate_eco": rule.gate_eco,
                "state": "unmeasured",
                "passed": false,
                "least_clearance_mm": null,
                "interference_mm3": null,
                "error": format!(
                    "solid selector matched {} solids for '{}' and {} solids for '{}'",
                    a_ids.len(), rule.solid_a, b_ids.len(), rule.solid_b
                ),
            }));
            continue;
        }

        let hi = rule.max_clearance_mm.unwrap_or(f64::INFINITY);
        let meant = FitMeant {
            kind: FitKind::Clear,
            gap: Some([rule.min_clearance_mm, hi]),
            pull: None,
            travel: None,
        };
        let around: Vec<usize> = (0..prepared.names().len())
            .filter(|i| !a_ids.contains(i) && !b_ids.contains(i))
            .collect();

        match bomcad_fit::measure(
            &prepared,
            &a_ids,
            &b_ids,
            &around,
            &meant,
            &FitOptions::default(),
        ) {
            Ok(report) => {
                let passed = report.state == FitState::Fits;
                if passed {
                    passed_count += 1;
                } else {
                    failed_count += 1;
                }
                results.push(json!({
                    "rule_id": rule.rule_id,
                    "name": rule.name,
                    "solid_a": rule.solid_a,
                    "solid_b": rule.solid_b,
                    "min_clearance_mm": rule.min_clearance_mm,
                    "max_clearance_mm": rule.max_clearance_mm,
                    "gate_eco": rule.gate_eco,
                    "state": report.state,
                    "passed": passed,
                    "least_clearance_mm": report.least.as_ref().map(|l| l.mm),
                    "interference_mm3": report.interference_mm3,
                    "summary": report.summary_of(&rule.solid_a, &rule.solid_b),
                    "reasons": report.reasons_of(&rule.solid_a, &rule.solid_b),
                }));
            }
            Err(e) => {
                failed_count += 1;
                results.push(json!({
                    "rule_id": rule.rule_id,
                    "name": rule.name,
                    "solid_a": rule.solid_a,
                    "solid_b": rule.solid_b,
                    "min_clearance_mm": rule.min_clearance_mm,
                    "max_clearance_mm": rule.max_clearance_mm,
                    "gate_eco": rule.gate_eco,
                    "state": "unmeasured",
                    "passed": false,
                    "error": format!("{e:#}"),
                }));
            }
        }
    }

    let passed = failed_count == 0;
    let verdict = if passed { "pass" } else { "fail" };

    let seq = db.next_sequence(&format!("FITRUN-{}", company.as_str()))?;
    let run_id = format!("FITRUN-{seq:06}");
    let run_payload = json!({
        "kind": "fit_rules_run",
        "rules_evaluated": rules.len(),
        "passed_count": passed_count,
        "failed_count": failed_count,
        "results": results,
    });
    let run_row = CadFitRunRow {
        run_id: run_id.clone(),
        company: company.clone(),
        file_id: file_id_str.unwrap_or_else(|| "inline".to_string()),
        part_id: Some(resolved_part_id.clone()),
        verdict: verdict.to_string(),
        results_json: serde_json::to_string(&run_payload)
            .map_err(|e| CadServiceError::Internal(format!("serializing fit rules run: {e}")))?,
        created_at: Utc::now().to_rfc3339(),
        actor_id: caller.user_id.to_string(),
    };
    db.insert_cad_fit_run(&run_row)?;

    Ok(CadOutcome::ok(json!({
        "run_id": run_id,
        "company": company.as_str(),
        "file_id": run_row.file_id,
        "part_id": resolved_part_id,
        "verdict": verdict,
        "passed": passed,
        "rules_evaluated": rules.len(),
        "passed_count": passed_count,
        "failed_count": failed_count,
        "results": results,
    })))
}

pub fn list_fit_runs(
    db: &TenantDb,
    caller: &CadCaller<'_>,
    query: &ListFitRunsQuery,
) -> CadServiceResult<CadOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let rows = db.list_cad_fit_runs(
        &company,
        query.part_id.as_deref(),
        query.file_id.as_deref(),
    )?;
    let runs: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let parsed: Value = serde_json::from_str(&r.results_json).unwrap_or(Value::Null);
            json!({
                "run_id": r.run_id,
                "company": r.company.as_str(),
                "file_id": r.file_id,
                "part_id": r.part_id,
                "verdict": r.verdict,
                "results": parsed,
                "created_at": r.created_at,
                "actor_id": r.actor_id,
            })
        })
        .collect();

    Ok(CadOutcome::ok(json!({
        "company": company.as_str(),
        "runs": runs,
    })))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use bomcad_erp_core::{Actor, CompanyCode, ErpError, Role};

    use super::*;
    use crate::service::CadHostRoots;

    fn make_roots() -> CadHostRoots {
        CadHostRoots {
            tenant_dir: PathBuf::from("/tmp/bomcad-cad-geom-test"),
            tenants_dir: PathBuf::from("/tmp/bomcad-cad-geom-test"),
            workspace_root: None,
        }
    }

    #[test]
    fn file_from_vault_follows_a_single_matching_part_in_the_company() {
        let db = TenantDb::open_in_memory().unwrap();
        let company = CompanyCode::new("US01");
        db.with_writer_tx(|tx| MasterStore::init_schema(tx)).unwrap();
        db.insert_tenant_file(&bomcad_platform_db::TenantFileRow {
            file_id: "FILE-HOUSING-A".to_string(),
            company: company.clone(),
            filename: "housing_rev_a.step".to_string(),
            mime_type: "application/step".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 1024,
            storage_rel_path: "files/housing_rev_a.step".to_string(),
            linked_entity_kind: None,
            linked_entity_id: None,
            uploaded_by: "eng-rev".to_string(),
            created_at: "2026-06-01T00:00:00Z".to_string(),
            doc_number: Some("DWG-H1".to_string()),
            revision: Some("A".to_string()),
            pdm_state: "released".to_string(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: None,
            eco_id: None,
        })
        .expect("insert released pdm file");
        let add_part = |id: &str, company: &str, digest: &str| {
            let item: ItemRecord = serde_json::from_value(json!({
                "id": id, "company": company, "sku": id, "name": "Housing",
                "kind": "manufactured", "base_unit": "ea",
                "standard_unit_cost_6dp": "0", "default_sell_price": "0",
                "cad_file": "FILE-HOUSING-A", "cad_digest": digest,
            })).unwrap();
            db.with_writer_tx(|tx| MasterStore::create(tx, &item)).unwrap();
        };
        let part = |requested: Option<&str>| {
            fit_part(&db, &company, Some("FILE-HOUSING-A"), false, requested)
        };
        add_part("OTHER", "DE01", &"a".repeat(64));
        add_part("OLDER", "US01", &"b".repeat(64));
        assert_eq!(part(None).unwrap(), None);
        add_part("HOUSING", "US01", &format!("sha256:{}", "a".repeat(64)));
        assert_eq!(part(None).unwrap().as_deref(), Some("HOUSING"));
        assert!(part(Some("OLDER")).is_err());
        add_part("COPY", "US01", &"a".repeat(64));
        assert_eq!(part(None).unwrap(), None);
        assert!(part(Some("HOUSING")).is_err());
    }

    fn make_caller<'a>(
        actor: &'a Actor,
        is_agent: bool,
        roots: &'a CadHostRoots,
        names: &'a BTreeMap<String, String>,
        resolver: &'a dyn Fn(&str) -> Option<(String, String)>,
    ) -> CadCaller<'a> {
        CadCaller {
            tenant: "test-co",
            user_id: actor.id.as_str(),
            display_name: actor.display_name.as_str(),
            actor,
            is_agent,
            host_roots: roots,
            resolve_user: resolver,
            member_names: names,
        }
    }

    fn is_forbidden(err: &CadServiceError) -> bool {
        matches!(
            err,
            CadServiceError::Forbidden(_) | CadServiceError::Erp(ErpError::Unauthorized { .. })
        )
    }

    #[test]
    fn fit_rule_mutations_require_engineering_master_permission() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        db.with_writer_tx(|tx| MasterStore::init_schema(tx))
            .expect("master schema");
        let company = CompanyCode::new("US01");
        let roots = make_roots();
        let names = BTreeMap::new();
        let resolver = |_: &str| None;

        let make_req = |rule_id: Option<&str>| UpsertFitRuleRequest {
            company: Some("US01".into()),
            rule_id: rule_id.map(ToOwned::to_owned),
            part_id: "ASM-100".into(),
            name: "Housing clearance".into(),
            solid_a: "Housing".into(),
            solid_b: "Cover".into(),
            min_clearance_mm: 1.5,
            max_clearance_mm: Some(5.0),
            gate_eco: true,
        };

        let eng_actor = Actor {
            id: "eng-1".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let eng = make_caller(&eng_actor, false, &roots, &names, &resolver);
        let created = upsert_fit_rule(&db, &eng, make_req(Some("RULE-ENG-1")))
            .expect("engineer should upsert fit rule");
        assert_eq!(created.data["rule"]["rule_id"], "RULE-ENG-1");

        // Agent token is rejected even with engineer role attached.
        let eng_agent = make_caller(&eng_actor, true, &roots, &names, &resolver);
        let err = upsert_fit_rule(&db, &eng_agent, make_req(Some("RULE-AGENT")))
            .expect_err("agent must not upsert fit rule");
        assert!(is_forbidden(&err), "unexpected error: {err:?}");
        let err = delete_fit_rule(
            &db,
            &eng_agent,
            "RULE-ENG-1",
            &CompanyOnlyQuery {
                company: Some("US01".into()),
            },
        )
        .expect_err("agent must not delete fit rule");
        assert!(is_forbidden(&err), "unexpected error: {err:?}");

        for denied_role in [
            Role::SalesRep,
            Role::Accountant,
            Role::WarehouseOperator,
            Role::Buyer,
            Role::Planner,
            Role::ShopFloorOperator,
            Role::QualityInspector,
            Role::Auditor,
            Role::Agent,
        ] {
            let actor = Actor {
                id: format!("user-{denied_role:?}"),
                display_name: format!("User {denied_role:?}"),
                roles: vec![denied_role],
                allowed_companies: vec![company.clone()],
                allowed_plants: vec![],
            };
            let caller = make_caller(&actor, denied_role == Role::Agent, &roots, &names, &resolver);
            let up_err = upsert_fit_rule(&db, &caller, make_req(Some("RULE-DENIED")))
                .expect_err("non-engineering role must not upsert fit rule");
            assert!(
                is_forbidden(&up_err),
                "role {denied_role:?} upsert error={up_err:?}"
            );
            let del_err = delete_fit_rule(
                &db,
                &caller,
                "RULE-ENG-1",
                &CompanyOnlyQuery {
                    company: Some("US01".into()),
                },
            )
            .expect_err("non-engineering role must not delete fit rule");
            assert!(
                is_forbidden(&del_err),
                "role {denied_role:?} delete error={del_err:?}"
            );
        }

        let admin_actor = Actor::system_admin("admin-1");
        let admin = make_caller(&admin_actor, false, &roots, &names, &resolver);
        let deleted = delete_fit_rule(
            &db,
            &admin,
            "RULE-ENG-1",
            &CompanyOnlyQuery {
                company: Some("US01".into()),
            },
        )
        .expect("admin should delete fit rule");
        assert_eq!(deleted.data["deleted"], true);
    }

    fn write_sync_fixture(project_dir: &std::path::Path, rel_qty: i64, draft_qty: i64) {
        std::fs::create_dir_all(project_dir).expect("create project dir");
        std::fs::write(
            project_dir.join("bomcad.toml"),
            "name = \"Valve Fixture\"\nid = \"valve-fixture\"\n[costs]\ncurrency = \"USD\"\n",
        )
        .expect("write bomcad.toml");
        let doc = json!({
            "schema": 1,
            "roots": ["ASM-100"],
            "parts": [
                {
                    "id": "ASM-100",
                    "name": "Valve Assembly",
                    "kind": "assembly",
                    "revision": "A",
                    "bom": [{ "part": "BOLT-M6", "quantity": rel_qty }]
                },
                {
                    "id": "ASM-DRAFT",
                    "name": "Fixture Draft",
                    "kind": "assembly",
                    "revision": "DRAFT",
                    "bom": [{ "part": "BOLT-M6", "quantity": draft_qty }]
                },
                {
                    "id": "BOLT-M6",
                    "name": "M6 Socket Bolt",
                    "kind": "bought",
                    "buy": [{ "from": "Hardware Co", "price": 0.5 }]
                }
            ]
        });
        std::fs::write(
            project_dir.join("parts.json"),
            serde_json::to_string_pretty(&doc).expect("serialize parts"),
        )
        .expect("write parts.json");
    }

    #[test]
    fn sync_project_requires_engineering_master_permission() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        db.with_writer_tx(|tx| MasterStore::init_schema(tx))
            .expect("master schema");
        let tmp = tempfile::tempdir().expect("tempdir");
        let proj = tmp.path().join("valve-fixture");
        write_sync_fixture(&proj, 2, 1);

        let roots = CadHostRoots {
            tenant_dir: tmp.path().to_path_buf(),
            tenants_dir: tmp.path().to_path_buf(),
            workspace_root: Some(tmp.path().to_path_buf()),
        };
        let company = CompanyCode::new("US01");
        let names = BTreeMap::new();
        let resolver = |_: &str| None;
        let make_req = || CadSyncRequest {
            project_root: proj.to_string_lossy().into_owned(),
            company: Some("US01".into()),
            plant: Some("US-01".into()),
        };

        for denied_role in [
            Role::SalesRep,
            Role::Planner,
            Role::Buyer,
            Role::WarehouseOperator,
            Role::ShopFloorOperator,
            Role::Accountant,
            Role::QualityInspector,
            Role::Auditor,
            Role::Agent,
        ] {
            let actor = Actor {
                id: format!("sync-{denied_role:?}"),
                display_name: format!("User {denied_role:?}"),
                roles: vec![denied_role],
                allowed_companies: vec![company.clone()],
                allowed_plants: vec![],
            };
            let caller = make_caller(&actor, denied_role == Role::Agent, &roots, &names, &resolver);
            let err = sync_project(&db, &caller, make_req())
                .expect_err("non-engineering role cannot run CAD sync");
            assert!(
                is_forbidden(&err),
                "role {denied_role:?} unexpected error={err:?}"
            );
        }

        let eng_actor = Actor {
            id: "eng-sync".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![company],
            allowed_plants: vec![],
        };
        let eng_agent = make_caller(&eng_actor, true, &roots, &names, &resolver);
        let agent_err =
            sync_project(&db, &eng_agent, make_req()).expect_err("agent cannot run CAD sync");
        assert!(is_forbidden(&agent_err), "unexpected error={agent_err:?}");

        let eng = make_caller(&eng_actor, false, &roots, &names, &resolver);
        let synced = sync_project(&db, &eng, make_req()).expect("engineer runs CAD sync");
        assert_eq!(synced.data["items_created"], 3);
        assert_eq!(synced.data["boms_created"], 2);

        let admin_actor = Actor::system_admin("admin-sync");
        let admin = make_caller(&admin_actor, false, &roots, &names, &resolver);
        let resync = sync_project(&db, &admin, make_req()).expect("admin runs CAD sync");
        assert_eq!(resync.data["boms_unchanged"], 2);
    }

    #[test]
    fn sync_project_rejects_released_bom_conflict_and_allows_draft_bom_update() {
        use bomcad_master::BomRecord;
        use rust_decimal::Decimal;

        let db = TenantDb::open_in_memory().expect("in-memory db");
        db.with_writer_tx(|tx| MasterStore::init_schema(tx))
            .expect("master schema");
        let tmp = tempfile::tempdir().expect("tempdir");
        let proj = tmp.path().join("valve-fixture");
        write_sync_fixture(&proj, 2, 1);

        let roots = CadHostRoots {
            tenant_dir: tmp.path().to_path_buf(),
            tenants_dir: tmp.path().to_path_buf(),
            workspace_root: Some(tmp.path().to_path_buf()),
        };
        let company = CompanyCode::new("US01");
        let names = BTreeMap::new();
        let resolver = |_: &str| None;
        let eng_actor = Actor {
            id: "eng-1".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![company],
            allowed_plants: vec![],
        };
        let eng = make_caller(&eng_actor, false, &roots, &names, &resolver);
        let make_req = || CadSyncRequest {
            project_root: proj.to_string_lossy().into_owned(),
            company: Some("US01".into()),
            plant: Some("US-01".into()),
        };

        // Initial sync creates ASM-100 (revision A on ItemRecord and BomRecord) and ASM-DRAFT (DRAFT).
        sync_project(&db, &eng, make_req()).expect("initial sync");

        // Changing only the draft BOM succeeds even while ASM-100 revision A is released.
        write_sync_fixture(&proj, 2, 3);
        let draft_out = sync_project(&db, &eng, make_req()).expect("draft BOM update succeeds");
        assert_eq!(draft_out.data["boms_updated"], 1);
        assert_eq!(draft_out.data["boms_unchanged"], 1);

        // Changing the released ASM-100 revision A BOM fails with Conflict (HTTP 409).
        write_sync_fixture(&proj, 5, 3);
        let conflict =
            sync_project(&db, &eng, make_req()).expect_err("released BOM overwrite fails");
        assert!(
            matches!(conflict, CadServiceError::Conflict(ref msg) if msg.contains("ECO")),
            "expected Conflict mentioning ECO, got {conflict:?}"
        );

        // Released BOM remains untouched in SQLite while the draft BOM keeps its updated quantity.
        db.with_reader(|conn| {
            let released_bom = MasterStore::get::<BomRecord>(conn, "BOM-US-01-ASM-100-A")?
                .expect("released bom exists");
            assert_eq!(released_bom.version, 1);
            assert_eq!(released_bom.data.lines[0].qty_per, Decimal::from(2));

            let draft_bom = MasterStore::get::<BomRecord>(conn, "BOM-US-01-ASM-DRAFT-DRAFT")?
                .expect("draft bom exists");
            assert_eq!(draft_bom.version, 2);
            assert_eq!(draft_bom.data.lines[0].qty_per, Decimal::from(3));
            Ok(())
        })
        .expect("read boms");
    }

    #[test]
    fn sync_project_protects_custom_id_released_bom_without_creating_duplicates() {
        use bomcad_master::{BomRecord, ItemRecord, ListQuery};
        use rust_decimal::Decimal;

        let db = TenantDb::open_in_memory().expect("in-memory db");
        let company = CompanyCode::new("US01");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            let item: ItemRecord = serde_json::from_value(json!({
                "id": "ASM-100",
                "company": "US01",
                "sku": "ASM-100",
                "name": "Valve Assembly",
                "kind": "manufactured",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "1.000000",
                "default_sell_price": "20.00",
                "revision": "A"
            }))
            .expect("item fixture");
            MasterStore::create(tx, &item)?;
            let custom_bom: BomRecord = serde_json::from_value(json!({
                "id": "BOM-MH-001",
                "company": "US01",
                "plant_id": "P100",
                "parent_item_id": "ASM-100",
                "revision": "A",
                "base_qty": "1",
                "lines": [{
                    "component_item_id": "BOLT-M6",
                    "qty_per": "2",
                    "unit": "ea",
                    "component_scrap_pct": "0"
                }]
            }))
            .expect("custom bom fixture");
            MasterStore::create(tx, &custom_bom)?;
            Ok(())
        })
        .expect("seed custom released bom");

        let tmp = tempfile::tempdir().expect("tempdir");
        let proj = tmp.path().join("valve-custom-bom");
        write_sync_fixture(&proj, 2, 1);

        let roots = CadHostRoots {
            tenant_dir: tmp.path().to_path_buf(),
            tenants_dir: tmp.path().to_path_buf(),
            workspace_root: Some(tmp.path().to_path_buf()),
        };
        let names = BTreeMap::new();
        let resolver = |_: &str| None;
        let eng_actor = Actor {
            id: "eng-custom".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![company],
            allowed_plants: vec![],
        };
        let eng = make_caller(&eng_actor, false, &roots, &names, &resolver);
        let make_req = || CadSyncRequest {
            project_root: proj.to_string_lossy().into_owned(),
            company: Some("US01".into()),
            plant: Some("P100".into()),
        };

        // Matching lines reuse BOM-MH-001 as unchanged without creating a duplicate BOM.
        let matching = sync_project(&db, &eng, make_req()).expect("matching lines stay unchanged");
        assert_eq!(matching.data["boms_unchanged"], 1);
        assert_eq!(matching.data["boms_created"], 1);

        // Mutating lines against the custom-ID released BOM returns 409 Conflict and creates no duplicates.
        write_sync_fixture(&proj, 5, 1);
        let err = sync_project(&db, &eng, make_req())
            .expect_err("custom-ID released BOM overwrite rejected");
        assert!(
            matches!(err, CadServiceError::Conflict(ref msg) if msg.contains("BOM-MH-001") && msg.contains("ECO")),
            "expected Conflict naming BOM-MH-001 and ECO, got {err:?}"
        );

        db.with_reader(|conn| {
            let page = MasterStore::list::<BomRecord>(
                conn,
                &ListQuery {
                    company: Some("US01".to_string()),
                    parent_id: Some("ASM-100".to_string()),
                    include_archived: false,
                    limit: Some(100),
                    ..Default::default()
                },
            )?;
            assert_eq!(page.items.len(), 1);
            assert_eq!(page.items[0].data.id, "BOM-MH-001");
            assert_eq!(page.items[0].data.lines[0].qty_per, Decimal::from(2));
            Ok(())
        })
        .expect("verify single untouched bom");
    }

    #[test]
    fn sync_project_preserves_released_item_revision_until_eco_implements_bump() {
        use bomcad_erp_core::Revision;
        use bomcad_master::{BomRecord, ItemRecord};
        use bomcad_platform_db::{EcoRow, TenantFileRow};

        let db = TenantDb::open_in_memory().expect("in-memory db");
        db.with_writer_tx(|tx| MasterStore::init_schema(tx))
            .expect("master schema");
        let tmp = tempfile::tempdir().expect("tempdir");
        let proj = tmp.path().join("valve-rev-protect");
        std::fs::create_dir_all(&proj).expect("create project dir");
        std::fs::write(
            proj.join("bomcad.toml"),
            "name = \"Rev Protect\"\nid = \"valve-rev-protect\"\n[costs]\ncurrency = \"USD\"\n",
        )
        .expect("write bomcad.toml");
        let write_parts = |asm_rev: &str, housing_rev: &str, bolt_qty: i64| {
            let doc = json!({
                "schema": 1,
                "roots": ["ASM-100"],
                "parts": [
                    {
                        "id": "ASM-100",
                        "name": "Valve Assembly",
                        "kind": "assembly",
                        "revision": asm_rev,
                        "bom": [{ "part": "BOLT-M6", "quantity": bolt_qty }]
                    },
                    {
                        "id": "HOUSING-1",
                        "name": "Machined Housing",
                        "kind": "made",
                        "revision": housing_rev
                    },
                    {
                        "id": "BOLT-M6",
                        "name": "M6 Socket Bolt",
                        "kind": "bought",
                        "buy": [{ "from": "Hardware Co", "price": 0.5 }]
                    }
                ]
            });
            std::fs::write(
                proj.join("parts.json"),
                serde_json::to_string_pretty(&doc).expect("serialize parts"),
            )
            .expect("write parts.json");
        };
        write_parts("A", "A", 2);

        let company = CompanyCode::new("US01");
        let roots = CadHostRoots {
            tenant_dir: tmp.path().to_path_buf(),
            tenants_dir: tmp.path().to_path_buf(),
            workspace_root: Some(tmp.path().to_path_buf()),
        };
        let names = BTreeMap::new();
        let resolver = |_: &str| None;
        let eng_actor = Actor {
            id: "eng-rev".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        };
        let eng = make_caller(&eng_actor, false, &roots, &names, &resolver);
        let make_req = || CadSyncRequest {
            project_root: proj.to_string_lossy().into_owned(),
            company: Some("US01".into()),
            plant: Some("P100".into()),
        };

        sync_project(&db, &eng, make_req()).expect("initial rev A sync");

        // Release a PDM file on HOUSING-1 Rev A so the leaf part is also on a released revision.
        db.insert_tenant_file(&TenantFileRow {
            file_id: "FILE-HOUSING-A".to_string(),
            company: company.clone(),
            filename: "housing_rev_a.step".to_string(),
            mime_type: "application/step".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 1024,
            storage_rel_path: "files/housing_rev_a.step".to_string(),
            linked_entity_kind: Some("item".to_string()),
            linked_entity_id: Some("HOUSING-1".to_string()),
            uploaded_by: "eng-rev".to_string(),
            created_at: "2026-06-01T00:00:00Z".to_string(),
            doc_number: Some("DWG-H1".to_string()),
            revision: Some("A".to_string()),
            pdm_state: "released".to_string(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: None,
            eco_id: None,
        })
        .expect("insert released pdm file");

        // Bumping both revisions to B in parts.json without an ECO preserves Rev A on both items.
        write_parts("B", "B", 4);
        let bumped = sync_project(&db, &eng, make_req()).expect("sync preserves released revisions");
        let warnings = bumped.data["warnings"].as_array().expect("warnings array");
        assert!(
            warnings.iter().any(|w| w.as_str().is_some_and(|s| s.contains("ASM-100") && s.contains("ECO"))),
            "expected ECO warning for ASM-100: {warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| w.as_str().is_some_and(|s| s.contains("HOUSING-1") && s.contains("ECO"))),
            "expected ECO warning for HOUSING-1: {warnings:?}"
        );

        db.with_reader(|conn| {
            let asm = MasterStore::get::<ItemRecord>(conn, "ASM-100")?.expect("asm item");
            assert_eq!(asm.data.revision, Some(Revision::new("A")));
            let housing = MasterStore::get::<ItemRecord>(conn, "HOUSING-1")?.expect("housing item");
            assert_eq!(housing.data.revision, Some(Revision::new("A")));
            let rel_bom = MasterStore::get::<BomRecord>(conn, "BOM-P100-ASM-100-A")?.expect("rev A bom");
            assert_eq!(rel_bom.version, 1);
            Ok(())
        })
        .expect("verify released revisions preserved");

        // Implementing an ECO from A to B for ASM-100 authorizes advancing ASM-100 to Rev B only.
        db.upsert_eco(&EcoRow {
            eco_id: "ECO-2026-0001".to_string(),
            company,
            part_id: "ASM-100".to_string(),
            from_rev: "A".to_string(),
            to_rev: "B".to_string(),
            title: "Release Valve Assembly Rev B".to_string(),
            status: "implemented".to_string(),
            process_kind: None,
            before_file_id: None,
            after_file_id: None,
            payload_json: "{}".to_string(),
            created_at: "2026-06-10T00:00:00Z".to_string(),
            updated_at: "2026-06-10T00:00:00Z".to_string(),
        })
        .expect("insert implemented eco");

        sync_project(&db, &eng, make_req()).expect("sync after implemented eco");
        db.with_reader(|conn| {
            let asm = MasterStore::get::<ItemRecord>(conn, "ASM-100")?.expect("asm item");
            assert_eq!(asm.data.revision, Some(Revision::new("B")));
            let housing = MasterStore::get::<ItemRecord>(conn, "HOUSING-1")?.expect("housing item");
            assert_eq!(housing.data.revision, Some(Revision::new("A")));
            Ok(())
        })
        .expect("verify eco-authorized revision advance");
    }
}
