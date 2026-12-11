use crate::bom_cost::BomLine;
use crate::materials::{MaterialCatalog, build_model_bindings, resolve_body_material};
use crate::stock::{MaterialStockState, plan_material};
use crate::types::{CheckFinding, ChecksReport, FitItem, GuideDocument};
use bomcad_mesh::types::Scene;
use bomcad_print::types::PlateSummary;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// Runs real project-wide engineering health checks across BOM, stock, fits, plates, guides, and 3D scenes.
#[allow(clippy::too_many_arguments)]
pub fn run_project_checks(
    catalog: &MaterialCatalog,
    bom_lines: &[BomLine],
    stock: &MaterialStockState,
    fits: &[FitItem],
    plates: &[PlateSummary],
    guides: &[GuideDocument],
    default_scene: Option<&Scene>,
    finish: &str,
) -> ChecksReport {
    let mut checks: Vec<CheckFinding> = Vec::new();
    let mut next_id = 1usize;
    let mut push = |severity: &str,
                    category: &str,
                    title: String,
                    detail: String,
                    material_id: Option<String>,
                    target_id: Option<String>| {
        checks.push(CheckFinding {
            id: format!("CHK-{next_id:03}"),
            severity: severity.to_string(),
            category: category.to_string(),
            title,
            detail,
            material_id,
            target_id,
        });
        next_id += 1;
    };

    // 1. Catalog integrity (duplicate IDs & dangling BOM references)
    let mut seen_ids = HashSet::new();
    let mut dupes = Vec::new();
    let mut dangling = Vec::new();
    for mat in &catalog.materials {
        if !seen_ids.insert(mat.id.as_str()) {
            dupes.push(mat.id.clone());
        }
        if let Some(bom) = &mat.bom {
            for item in &bom.items {
                if !catalog.contains(&item.material) {
                    dangling.push((mat.id.clone(), item.material.clone()));
                }
            }
        }
    }
    if !dupes.is_empty() {
        push(
            "fail",
            "BOM",
            format!("{} duplicate material ID(s)", dupes.len()),
            format!("Duplicate IDs in catalog: {}", dupes.join(", ")),
            dupes.first().cloned(),
            None,
        );
    } else if !dangling.is_empty() {
        let sample: Vec<String> = dangling
            .iter()
            .take(5)
            .map(|(p, c)| format!("{p} -> {c}"))
            .collect();
        push(
            "fail",
            "BOM",
            format!("{} dangling BOM reference(s)", dangling.len()),
            format!("Referenced material IDs not in catalog: {}", sample.join(", ")),
            dangling.first().map(|(p, _)| p.clone()),
            None,
        );
    } else {
        push(
            "pass",
            "BOM",
            format!("Material catalog intact ({} materials)", catalog.materials.len()),
            "All material IDs are unique and every BOM child reference resolves cleanly.".to_string(),
            catalog.root_id().map(String::from),
            None,
        );
    }

    // 2. Unpriced BOM lines
    let unpriced: Vec<&BomLine> = bom_lines.iter().filter(|l| l.usd.is_none()).collect();
    if bom_lines.is_empty() {
        push(
            "warn",
            "Cost",
            "No BOM ledger loaded".to_string(),
            "Add hardware/ledger/bom.md or bom.csv to track per-unit part costs.".to_string(),
            None,
            None,
        );
    } else if unpriced.is_empty() {
        push(
            "pass",
            "Cost",
            format!("All {} BOM lines priced", bom_lines.len()),
            "Every line in the bill of materials carries a numeric cost.".to_string(),
            None,
            None,
        );
    } else {
        let names: Vec<&str> = unpriced.iter().take(5).map(|l| l.name.as_str()).collect();
        let suffix = if unpriced.len() > 5 {
            format!(" (+{} more)", unpriced.len() - 5)
        } else {
            String::new()
        };
        let first_mat = unpriced
            .first()
            .and_then(|l| l.targets.as_ref())
            .and_then(|t| t.first())
            .map(|t| t.id.clone());
        push(
            "warn",
            "Cost",
            format!("{} unpriced BOM line(s)", unpriced.len()),
            format!("Missing price on: {}{}", names.join("; "), suffix),
            first_mat,
            None,
        );
    }

    // 3. Unit 1 stock readiness check
    if let Some(root_id) = catalog.root_id() {
        if stock.has_stock_file || !stock.resources.is_empty() {
            match plan_material(catalog, stock, root_id, 1, finish) {
                Ok(plan) => {
                    if plan.short_count > 0 {
                        let shorts: Vec<&str> = plan
                            .resources
                            .iter()
                            .filter(|r| r.status == "short")
                            .take(6)
                            .map(|r| r.name.as_str())
                            .collect();
                        push(
                            "fail",
                            "Stock",
                            format!("Unit 1 short on {} stock line(s)", plan.short_count),
                            format!("Shortages blocking Unit 1 ({finish}): {}", shorts.join("; ")),
                            Some(root_id.to_string()),
                            None,
                        );
                    } else if plan.unknown_count > 0 {
                        push(
                            "warn",
                            "Stock",
                            format!(
                                "Unit 1 has {} unconfirmed stock record(s)",
                                plan.unknown_count
                            ),
                            format!(
                                "No confirmed shortages for Unit 1 ({finish}), but {} stock lines or inputs need a count.",
                                plan.unknown_count
                            ),
                            Some(root_id.to_string()),
                            None,
                        );
                    } else {
                        push(
                            "pass",
                            "Stock",
                            format!("Unit 1 stock covered ({finish})"),
                            format!(
                                "All {} required resources are covered for Unit 1 ({}).",
                                plan.resources.len(),
                                plan.stock_summary()
                            ),
                            Some(root_id.to_string()),
                            None,
                        );
                    }
                }
                Err(err) => {
                    push(
                        "warn",
                        "Stock",
                        "Could not compute Unit 1 build plan".to_string(),
                        err.to_string(),
                        Some(root_id.to_string()),
                        None,
                    );
                }
            }
        } else {
            push(
                "warn",
                "Stock",
                "No stock ledger recorded yet".to_string(),
                "Record counts or receipts to track Unit 1 readiness.".to_string(),
                Some(root_id.to_string()),
                None,
            );
        }
    }

    // 4. Fit interference & clearance checks
    if fits.is_empty() {
        push(
            "warn",
            "Fits",
            "No fit clearance pairs recorded".to_string(),
            "Run a live 3D fit check or add fitted-clearances.json to track mating tolerances."
                .to_string(),
            None,
            None,
        );
    } else {
        let mut interferences = Vec::new();
        let mut tight = Vec::new();
        for f in fits {
            if f.status == "interference" || f.measured_gap_mm.is_some_and(|g| g < -0.001) {
                interferences.push(f);
            } else if f.status == "tight" {
                tight.push(f);
            }
        }
        for f in &interferences {
            let gap_str = f
                .measured_gap_mm
                .map(|g| format!("{g:.3} mm"))
                .unwrap_or_else(|| "overlap".to_string());
            push(
                "fail",
                "Fits",
                format!("Interference: {}", f.title),
                format!(
                    "{} ↔ {} measures {gap_str} (recommended {:.2} mm {} allowance).",
                    f.host_name, f.mate_name, f.recommended_allowance_mm, f.motion
                ),
                Some(f.host_material.clone()),
                Some(f.id.clone()),
            );
        }
        for f in &tight {
            let gap_str = f
                .measured_gap_mm
                .map(|g| format!("{g:.3} mm"))
                .unwrap_or_else(|| "tight".to_string());
            push(
                "warn",
                "Fits",
                format!("Tight fit: {}", f.title),
                format!(
                    "{} ↔ {} measures {gap_str} vs {:.2} mm recommended {} clearance.",
                    f.host_name, f.mate_name, f.recommended_allowance_mm, f.motion
                ),
                Some(f.host_material.clone()),
                Some(f.id.clone()),
            );
        }
        if interferences.is_empty() && tight.is_empty() {
            push(
                "pass",
                "Fits",
                format!("All {} fit pairs within clearance", fits.len()),
                "Zero interferences detected across recorded and computed fit pairs.".to_string(),
                None,
                None,
            );
        }
    }

    // 5. Print plate artifacts check
    if !plates.is_empty() {
        let mut missing_plate_files = Vec::new();
        for plate in plates {
            if let Some(ref tp) = plate.thumbnail_path
                && !Path::new(tp).is_file()
            {
                missing_plate_files.push(format!("{} thumbnail", plate.label));
            }
            if let Some(ref rp) = plate.replay_path
                && !Path::new(rp).is_file()
            {
                missing_plate_files.push(format!("{} replay", plate.label));
            }
            if let Some(ref op) = plate.resolved_open_path
                && !op.starts_with("http://")
                && !op.starts_with("https://")
                && !Path::new(op).is_file()
            {
                missing_plate_files.push(format!("{} project/slice", plate.label));
            }
        }
        if missing_plate_files.is_empty() {
            push(
                "pass",
                "Prints",
                format!("All {} print plates verified", plates.len()),
                "Every discovered print plate resolves to valid replay/thumbnail files on disk."
                    .to_string(),
                None,
                None,
            );
        } else {
            push(
                "warn",
                "Prints",
                format!("{} missing print plate artifact(s)", missing_plate_files.len()),
                missing_plate_files.into_iter().take(6).collect::<Vec<_>>().join("; "),
                None,
                plates.first().map(|p| p.id.clone()),
            );
        }
    }

    // 6. Guides & Engineering Drawings check
    if !guides.is_empty() {
        let mut broken_pdfs = Vec::new();
        let mut missing_covers = Vec::new();
        for doc in guides {
            let p = Path::new(&doc.absolute_path);
            if !p.is_file() || doc.bytes == 0 {
                broken_pdfs.push(doc.title.clone());
            } else if doc.kind == "guide" {
                match &doc.cover_path {
                    Some(cp) if Path::new(cp).is_file() => {}
                    _ => missing_covers.push(doc.title.clone()),
                }
            }
        }
        if !broken_pdfs.is_empty() {
            push(
                "fail",
                "Docs",
                format!("{} missing or empty PDF document(s)", broken_pdfs.len()),
                broken_pdfs.into_iter().take(5).collect::<Vec<_>>().join("; "),
                None,
                None,
            );
        } else if !missing_covers.is_empty() {
            push(
                "warn",
                "Docs",
                format!("{} guide(s) missing cover PNG", missing_covers.len()),
                missing_covers.into_iter().take(5).collect::<Vec<_>>().join("; "),
                None,
                None,
            );
        } else {
            push(
                "pass",
                "Docs",
                format!("All {} guides & drawings verified", guides.len()),
                "Every PDF document and guide cover image exists on disk.".to_string(),
                None,
                None,
            );
        }
    }

    // 7. BOM vs 3D Scene reconciliation (when default scene is loaded)
    if let Some(scene) = default_scene {
        let mut opts = BTreeMap::new();
        opts.insert("finish".to_string(), finish.to_string());
        let parent = crate::materials::material_for_file(catalog, &scene.model_key)
            .or_else(|| catalog.root_id().and_then(|id| catalog.get(id)));
        let mut matched_solids = 0usize;
        let mut unmatched_names = Vec::new();
        if let Some(p) = parent {
            let bindings = build_model_bindings(catalog, &p.id, &opts);
            for solid in &scene.solids {
                let resolved = solid.material_id.clone().or_else(|| {
                    resolve_body_material(catalog, &p.id, &bindings, &solid.name)
                });
                if resolved.is_some() {
                    matched_solids += 1;
                } else {
                    unmatched_names.push(solid.name.clone());
                }
            }
        }
        if unmatched_names.is_empty() {
            push(
                "pass",
                "3D CAD",
                format!("3D scene reconciled ({} solids)", scene.solids.len()),
                format!(
                    "Every solid in {} maps cleanly to a BOM material.",
                    scene.model_key
                ),
                None,
                Some(scene.model_key.clone()),
            );
        } else {
            let preview: Vec<&str> = unmatched_names.iter().take(5).map(|s| s.as_str()).collect();
            push(
                "warn",
                "3D CAD",
                format!(
                    "{}/{} 3D solids mapped to BOM ({} unbound)",
                    matched_solids,
                    scene.solids.len(),
                    unmatched_names.len()
                ),
                format!("Unbound bodies in {}: {}", scene.model_key, preview.join(", ")),
                None,
                Some(scene.model_key.clone()),
            );
        }
    }

    let passed = checks.iter().filter(|c| c.severity == "pass").count();
    let warnings = checks.iter().filter(|c| c.severity == "warn").count();
    let failures = checks.iter().filter(|c| c.severity == "fail").count();

    ChecksReport {
        passed,
        warnings,
        failures,
        checks,
    }
}
