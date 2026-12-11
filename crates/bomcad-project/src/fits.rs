use crate::materials::MaterialCatalog;
use crate::types::{FitDimensionRow, FitItem};
use bomcad_mesh::types::ComputedFitResult;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy)]
pub struct FitScalars {
    pub slip: f64,
    pub sliding_extra: f64,
    pub supported_surface: f64,
}

impl Default for FitScalars {
    fn default() -> Self {
        Self {
            slip: 0.15,
            sliding_extra: 0.10,
            supported_surface: 0.25,
        }
    }
}

impl FitScalars {
    pub fn recommended(&self, motion: &str, supported: bool) -> f64 {
        let base = if motion == "sliding" {
            self.slip + self.sliding_extra
        } else {
            self.slip
        };
        if supported {
            base + self.supported_surface
        } else {
            base
        }
    }
}

fn read_optional_json(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn round3(v: f64) -> f64 {
    let r = (v * 1000.0).round() / 1000.0;
    if r.abs() < 1e-9 { 0.0 } else { r }
}

fn classify_fit_status(gap_mm: f64, recommended_mm: f64) -> String {
    if gap_mm < -0.005 {
        "interference".to_string()
    } else if gap_mm < recommended_mm * 0.5 {
        "tight".to_string()
    } else if gap_mm > (recommended_mm * 4.0).max(1.5) {
        "loose".to_string()
    } else {
        "pass".to_string()
    }
}

fn mat_name(catalog: &MaterialCatalog, id: &str) -> String {
    catalog
        .get(id)
        .map(|m| m.description.clone())
        .unwrap_or_else(|| id.to_string())
}

fn slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

/// Converts a live `bomcad_mesh::types::ComputedFitResult` into a UI-ready `FitItem`.
pub fn fit_item_from_computed(
    computed: &ComputedFitResult,
    model_key: Option<String>,
    host_material: Option<String>,
    mate_material: Option<String>,
    catalog: &MaterialCatalog,
) -> FitItem {
    let host_mat = host_material.unwrap_or_else(|| computed.solid_a.clone());
    let mate_mat = mate_material.unwrap_or_else(|| computed.solid_b.clone());
    let host_name = mat_name(catalog, &host_mat);
    let mate_name = mat_name(catalog, &mate_mat);
    let id = format!(
        "computed-{}-{}",
        slug(&computed.solid_a),
        slug(&computed.solid_b)
    );
    let mut dimensions = vec![FitDimensionRow {
        label: "Minimum 3D surface clearance".to_string(),
        reference: Some(format!("{} ↔ {}", computed.solid_a, computed.solid_b)),
        nominal_mm: Some(0.0),
        chosen_mm: round3(computed.measured_gap_mm),
        clearance_mm: Some(round3(computed.measured_gap_mm)),
        recommended_mm: Some(round3(computed.recommended_allowance_mm)),
        supported: false,
        faces: 1,
    }];
    if !computed.sample_clearances_mm.is_empty() {
        let avg = computed.sample_clearances_mm.iter().sum::<f64>()
            / (computed.sample_clearances_mm.len() as f64);
        dimensions.push(FitDimensionRow {
            label: "Mean sampled clearance".to_string(),
            reference: Some(format!("{} samples", computed.sample_clearances_mm.len())),
            nominal_mm: None,
            chosen_mm: round3(avg),
            clearance_mm: Some(round3(avg)),
            recommended_mm: Some(round3(computed.recommended_allowance_mm)),
            supported: false,
            faces: 1,
        });
    }
    FitItem {
        id,
        title: format!("{} ↔ {}", host_name, mate_name),
        host_material: host_mat,
        mate_material: mate_mat,
        host_name,
        mate_name,
        motion: computed.motion.clone(),
        recommended_allowance_mm: round3(computed.recommended_allowance_mm),
        measured_gap_mm: Some(round3(computed.measured_gap_mm)),
        status: computed.status.clone(),
        model_key,
        host_solid: Some(computed.solid_a.clone()),
        mate_solid: Some(computed.solid_b.clone()),
        dimensions,
        note: computed.summary.clone(),
        source_kind: "computed".to_string(),
    }
}

/// Loads all recorded clearance fits (`fitted-clearances.json`, WAGO pocket fits, tube seats,
/// collar bores, port plates, organizer bores, magnet pocket, fill tube snap) for a project.
pub fn discover_fits(
    project_root: &Path,
    hardware_dir: &Path,
    ledger_dir: &Path,
    catalog: &MaterialCatalog,
) -> Vec<FitItem> {
    let mut scalars = FitScalars::default();
    if let Some(sc_json) = read_optional_json(
        &project_root.join("tools/hsm/shared-data/catalog/scalars.json"),
    ) && let Some(fits) = sc_json.get("fits")
    {
        if let Some(v) = fits.get("slip").and_then(|x| x.as_f64()) {
            scalars.slip = v;
        }
        if let Some(v) = fits.get("sliding_extra").and_then(|x| x.as_f64()) {
            scalars.sliding_extra = v;
        }
        if let Some(v) = fits.get("supported_surface").and_then(|x| x.as_f64()) {
            scalars.supported_surface = v;
        }
    }

    let measurements = read_optional_json(&ledger_dir.join("fitted-clearances.json"))
        .unwrap_or_else(|| serde_json::json!({}));

    let mut out: Vec<FitItem> = Vec::new();
    let mut seq = 1usize;

    // 1. WAGO pocket fits (HSM-0050, HSM-0052, HSM-0053)
    load_wago_fits(hardware_dir, &measurements, &scalars, catalog, &mut out, &mut seq);

    // 2. Installed section fits (`sections[]` in fitted-clearances.json)
    if let Some(sections) = measurements.get("sections").and_then(|v| v.as_array()) {
        for sec in sections {
            let Some(title) = sec.get("title").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(host_arr) = sec.get("host").and_then(|v| v.as_array()) else {
                continue;
            };
            let Some(mate_arr) = sec.get("mate").and_then(|v| v.as_array()) else {
                continue;
            };
            let Some(host_mat) = host_arr.first().and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(mate_mat) = mate_arr.first().and_then(|v| v.as_str()) else {
                continue;
            };
            if !catalog.contains(host_mat) || !catalog.contains(mate_mat) {
                continue;
            }
            let host_solid = host_arr.get(1).and_then(|v| v.as_str()).map(String::from);
            let mate_solid = mate_arr.get(1).and_then(|v| v.as_str()).map(String::from);
            let axis = sec.get("axis").and_then(|v| v.as_str()).unwrap_or("+Z");
            let motion = sec
                .get("motion")
                .and_then(|v| v.as_str())
                .unwrap_or("static");
            let supported = sec
                .get("supported")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                > 0;
            let assembly = sec
                .get("assembly")
                .and_then(|v| v.as_str())
                .unwrap_or("manifold-layout/enclosure-assembly.step");

            let gap = compute_axis_gap(host_arr.get(3), mate_arr.get(3), axis);
            let rec = scalars.recommended(motion, supported);
            let status = gap
                .map(|g| classify_fit_status(g, rec))
                .unwrap_or_else(|| "pass".to_string());
            let dim_label = sec
                .get("dimension")
                .and_then(|v| v.as_str())
                .unwrap_or("Section gap");
            let note = sec
                .get("note")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            let dims = match gap {
                Some(g) => vec![FitDimensionRow {
                    label: dim_label.to_string(),
                    reference: None,
                    nominal_mm: Some(0.0),
                    chosen_mm: round3(g),
                    clearance_mm: Some(round3(g)),
                    recommended_mm: Some(round3(rec)),
                    supported,
                    faces: 1,
                }],
                None => Vec::new(),
            };

            out.push(FitItem {
                id: format!("fit-{seq:03}-{}", slug(title)),
                title: title.to_string(),
                host_material: host_mat.to_string(),
                mate_material: mate_mat.to_string(),
                host_name: mat_name(catalog, host_mat),
                mate_name: mat_name(catalog, mate_mat),
                motion: motion.to_string(),
                recommended_allowance_mm: round3(rec),
                measured_gap_mm: gap.map(round3),
                status,
                model_key: Some(assembly.to_string()),
                host_solid,
                mate_solid,
                dimensions: dims,
                note,
                source_kind: "clearance".to_string(),
            });
            seq += 1;
        }
    }

    // 3. Curved tube seats (`tube_seats[]`)
    if let Some(seats) = measurements.get("tube_seats").and_then(|v| v.as_array()) {
        let tube_od = read_optional_json(&hardware_dir.join("manifold-layout/reservoir-a-routes.json"))
            .and_then(|j| j.get("tube_od_mm").and_then(|v| v.as_f64()))
            .unwrap_or(6.35);
        for seat in seats {
            let Some(title) = seat.get("title").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(host_arr) = seat.get("host").and_then(|v| v.as_array()) else {
                continue;
            };
            let Some(mate_arr) = seat.get("mate").and_then(|v| v.as_array()) else {
                continue;
            };
            let Some(host_mat) = host_arr.first().and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(mate_mat) = mate_arr.first().and_then(|v| v.as_str()) else {
                continue;
            };
            if !catalog.contains(host_mat) || !catalog.contains(mate_mat) {
                continue;
            }
            let span_mm = seat.get("span_mm").and_then(|v| v.as_f64()).unwrap_or(tube_od);
            let clearance = round3(span_mm - tube_od);
            let rec = scalars.recommended("static", false);
            let status = if clearance < -0.005 {
                "interference".to_string()
            } else {
                "pass".to_string()
            };
            let note = seat
                .get("note")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            out.push(FitItem {
                id: format!("fit-{seq:03}-{}", slug(title)),
                title: title.to_string(),
                host_material: host_mat.to_string(),
                mate_material: mate_mat.to_string(),
                host_name: mat_name(catalog, host_mat),
                mate_name: mat_name(catalog, mate_mat),
                motion: "static".to_string(),
                recommended_allowance_mm: round3(rec),
                measured_gap_mm: Some(clearance),
                status,
                model_key: Some("manifold-layout/enclosure-assembly.step".to_string()),
                host_solid: host_arr.get(1).and_then(|v| v.as_str()).map(String::from),
                mate_solid: mate_arr.get(1).and_then(|v| v.as_str()).map(String::from),
                dimensions: vec![FitDimensionRow {
                    label: "Span between seated jaws".to_string(),
                    reference: Some("Tube OD".to_string()),
                    nominal_mm: Some(tube_od),
                    chosen_mm: span_mm,
                    clearance_mm: Some(clearance),
                    recommended_mm: Some(round3(rec)),
                    supported: false,
                    faces: 2,
                }],
                note,
                source_kind: "clearance".to_string(),
            });
            seq += 1;
        }
    }

    // 4. Collar bores (`collar_bores`)
    if let Some(bores) = measurements.get("collar_bores").and_then(|v| v.as_object()) {
        let defs = [
            ("HSM-0099", "HSM-0575", "Soda identification collar", "quarter"),
            ("HSM-0100", "HSM-0107", "Flavor A identification collar", "small"),
            ("HSM-0101", "HSM-0107", "Flavor B identification collar", "small"),
            ("HSM-0102", "HSM-0108", "Drain identification collar", "small"),
            ("HSM-0272", "HSM-0311", "Tap water identification collar", "quarter"),
            ("HSM-0273", "HSM-0312", "CO2 identification collar", "quarter"),
        ];
        for (host, mate, title, size_key) in defs {
            if !catalog.contains(host) || !catalog.contains(mate) {
                continue;
            }
            let Some(spec) = bores.get(size_key).and_then(|v| v.as_object()) else {
                continue;
            };
            let nominal = spec.get("nominal").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let chosen = spec.get("chosen").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let tol = spec.get("tolerance").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let clearance = round3(chosen - nominal);
            let rec = scalars.recommended("sliding", false);
            out.push(FitItem {
                id: format!("fit-{seq:03}-{}", slug(title)),
                title: title.to_string(),
                host_material: host.to_string(),
                mate_material: mate.to_string(),
                host_name: mat_name(catalog, host),
                mate_name: mat_name(catalog, mate),
                motion: "sliding".to_string(),
                recommended_allowance_mm: round3(rec),
                measured_gap_mm: Some(clearance),
                status: classify_fit_status(clearance, rec),
                model_key: Some("faucet-layout/faucet-assembly.step".to_string()),
                host_solid: None,
                mate_solid: None,
                dimensions: vec![FitDimensionRow {
                    label: "Bore across side walls".to_string(),
                    reference: Some("Tube OD".to_string()),
                    nominal_mm: Some(nominal),
                    chosen_mm: chosen,
                    clearance_mm: Some(clearance),
                    recommended_mm: Some(round3(rec)),
                    supported: false,
                    faces: 2,
                }],
                note: format!(
                    "Allows {tol} mm tube upper diameter tolerance, 0.10 mm crown sag, and 0.10 mm slip."
                ),
                source_kind: "clearance".to_string(),
            });
            seq += 1;
        }
    }

    // 5. Rear identification port plates
    load_port_plates(hardware_dir, &scalars, catalog, &mut out, &mut seq);

    // 6. Umbilical organizer bores
    load_organizer_bores(hardware_dir, &scalars, catalog, &mut out, &mut seq);

    // 7. Magnet pocket (HSM-0033 / HSM-0034)
    load_magnet_pocket(hardware_dir, &scalars, catalog, &mut out, &mut seq);

    // 8. Generic/custom `fits` array in fitted-clearances.json (for standalone & sample projects)
    if let Some(custom_fits) = measurements.get("fits").and_then(|v| v.as_array()) {
        for item in custom_fits {
            if let Ok(fit) = serde_json::from_value::<FitItem>(item.clone()) {
                out.push(fit);
            }
        }
    }

    out
}

fn compute_axis_gap(host_pt: Option<&Value>, mate_pt: Option<&Value>, axis: &str) -> Option<f64> {
    let h = host_pt?.as_array()?;
    let m = mate_pt?.as_array()?;
    if h.len() < 3 || m.len() < 3 {
        return None;
    }
    let bytes = axis.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let sign = if bytes[0] == b'-' { -1.0 } else { 1.0 };
    let idx = match bytes[1] {
        b'X' | b'x' => 0,
        b'Y' | b'y' => 1,
        b'Z' | b'z' => 2,
        _ => return None,
    };
    let hv = h[idx].as_f64()?;
    let mv = m[idx].as_f64()?;
    Some((mv - hv) * sign)
}

fn load_wago_fits(
    hardware_dir: &Path,
    measurements: &Value,
    scalars: &FitScalars,
    catalog: &MaterialCatalog,
    out: &mut Vec<FitItem>,
    seq: &mut usize,
) {
    let Some(env_json) =
        read_optional_json(&hardware_dir.join("reference/wago-221/replica-evidence.json"))
    else {
        return;
    };
    let Some(envelopes) = env_json
        .get("preserved_envelopes")
        .and_then(|v| v.as_object())
    else {
        return;
    };
    let junctions = read_optional_json(&hardware_dir.join("manifold-layout/junctions.json"))
        .and_then(|j| j.get("junctions").and_then(|v| v.as_array()).cloned())
        .unwrap_or_default();

    let mut placements: BTreeMap<String, &Value> = BTreeMap::new();
    for j in &junctions {
        if let Some(name) = j.get("name").and_then(|v| v.as_str()) {
            placements.insert(name.to_string(), j);
        }
    }

    let accepted = measurements
        .get("wago_trials")
        .and_then(|w| w.get("accepted"))
        .and_then(|a| a.as_object());

    let host_files = [
        (
            "HSM-0079",
            "printed-parts/enclosure/enclosure/enclosure-front-top.print-features.json",
            "enclosure-front-top",
            false,
        ),
        (
            "HSM-0081",
            "printed-parts/enclosure/enclosure/enclosure-back-top.print-features.json",
            "enclosure-back-top",
            false,
        ),
        (
            "HSM-0020",
            "printed-parts/cold-core/foam-cap/fore-snap-print-regions.json",
            "cold-core/foam-cap-lid-top",
            true,
        ),
    ];

    for (host_id, file, host_solid, is_lid) in host_files {
        if !catalog.contains(host_id) {
            continue;
        }
        let Some(doc) = read_optional_json(&hardware_dir.join(file)) else {
            continue;
        };
        let region_key = if is_lid {
            "support_free_regions"
        } else {
            "removable_support_stock"
        };
        let Some(regions) = doc.get(region_key).and_then(|v| v.as_array()) else {
            continue;
        };

        let mut grouped: BTreeMap<String, FitItem> = BTreeMap::new();
        for reg in regions {
            if !is_lid && reg.get("shape").and_then(|v| v.as_str()) != Some("pocket_floor_tree") {
                continue;
            }
            let Some(name_full) = reg.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            if is_lid && !name_full.to_ascii_lowercase().starts_with("wago") {
                continue;
            }
            let site_name = name_full.split_whitespace().next().unwrap_or(name_full);
            let junction = placements.get(site_name).copied();
            let sku = if is_lid {
                "413"
            } else {
                match junction.and_then(|j| j.get("size").and_then(|v| v.as_str())) {
                    Some(s) => s,
                    None => continue,
                }
            };
            let mate_id = match sku {
                "413" => "HSM-0050",
                "415" => "HSM-0053",
                "420" => "HSM-0052",
                _ => continue,
            };
            if !catalog.contains(mate_id) {
                continue;
            }
            let Some(bounds) = reg.get("bounds_source_mm").and_then(|v| v.as_array()) else {
                continue;
            };
            if bounds.len() < 6 {
                continue;
            }
            let (Some(x0), Some(x1), Some(y0), Some(y1), Some(z0), Some(z1)) = (
                bounds[0].as_f64(),
                bounds[1].as_f64(),
                bounds[2].as_f64(),
                bounds[3].as_f64(),
                bounds[4].as_f64(),
                bounds[5].as_f64(),
            ) else {
                continue;
            };
            let Some(env) = envelopes.get(sku).and_then(|v| v.as_array()) else {
                continue;
            };
            if env.len() < 3 {
                continue;
            }
            let (Some(width), Some(body_depth), Some(height)) =
                (env[0].as_f64(), env[1].as_f64(), env[2].as_f64())
            else {
                continue;
            };
            let (short, long, depth) = if is_lid {
                let dx = round3(x1 - x0);
                let dy = round3(y1 - y0);
                (dx.min(dy), dx.max(dy), round3(z1 - z0))
            } else {
                (round3(y1 - y0), round3(z1 - z0), round3(x1 - x0))
            };
            let cheek_gap = round3((short - height) / 2.0);
            let roof_gap = round3((long - width) / 2.0);
            let key = format!("{host_id}/{sku}/{short:.3}/{long:.3}/{depth:.3}");
            if grouped.contains_key(&key) {
                continue;
            }

            let rec = scalars.recommended("static", false);
            let rec_roof = scalars.recommended("static", true);
            let mut note = format!("Insertion depth {depth:.2} mm (connector envelope {width:.1}×{body_depth:.1}×{height:.1} mm).");
            if let Some(coupon) = accepted.and_then(|a| a.get(sku))
                && let Some(sliced) = coupon.get("sliced_mm").and_then(|v| v.as_array())
                && sliced.len() == 2
                && let (Some(sx), Some(sy)) = (sliced[0].as_f64(), sliced[1].as_f64())
            {
                note.push_str(&format!(
                    " Accepted coupon sliced opening: {sx:.2} × {sy:.2} mm."
                ));
            }

            let min_gap = cheek_gap.min(roof_gap);
            grouped.insert(
                key,
                FitItem {
                    id: format!("fit-wago-{}-{sku}-{:03}", slug(host_id), *seq),
                    title: format!("WAGO 221-{sku} pocket in {}", mat_name(catalog, host_id)),
                    host_material: host_id.to_string(),
                    mate_material: mate_id.to_string(),
                    host_name: mat_name(catalog, host_id),
                    mate_name: mat_name(catalog, mate_id),
                    motion: "static".to_string(),
                    recommended_allowance_mm: round3(rec),
                    measured_gap_mm: Some(min_gap),
                    status: classify_fit_status(min_gap, rec),
                    model_key: Some("manifold-layout/enclosure-assembly.step".to_string()),
                    host_solid: Some(host_solid.to_string()),
                    mate_solid: Some(site_name.to_string()),
                    dimensions: vec![
                        FitDimensionRow {
                            label: "Between cheeks".to_string(),
                            reference: Some("Base and closed lever".to_string()),
                            nominal_mm: Some(height),
                            chosen_mm: short,
                            clearance_mm: Some(cheek_gap),
                            recommended_mm: Some(round3(rec)),
                            supported: false,
                            faces: 2,
                        },
                        FitDimensionRow {
                            label: "Floor to roof".to_string(),
                            reference: Some("Across housing sides".to_string()),
                            nominal_mm: Some(width),
                            chosen_mm: long,
                            clearance_mm: Some(roof_gap),
                            recommended_mm: Some(round3(rec_roof)),
                            supported: true,
                            faces: 2,
                        },
                    ],
                    note,
                    source_kind: "wago".to_string(),
                },
            );
            *seq += 1;
        }
        out.extend(grouped.into_values());
    }
}

fn load_port_plates(
    hardware_dir: &Path,
    scalars: &FitScalars,
    catalog: &MaterialCatalog,
    out: &mut Vec<FitItem>,
    seq: &mut usize,
) {
    let Some(plate_json) = read_optional_json(
        &hardware_dir.join("printed-parts/enclosure/rear-identification/rear-identification.numbers.json"),
    ) else {
        return;
    };
    let Some(width) = plate_json.get("width").and_then(|v| v.as_f64()) else {
        return;
    };
    let side_clearance = plate_json
        .get("side_clearance")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.25);
    let rail_span = 42.3; // 49.95 - 7.65
    let edge_gap = round3((rail_span - width) / 2.0);
    let rec = scalars.recommended("sliding", false);

    let defs = [
        ("HSM-0062", "Water port plate in rear rails"),
        ("HSM-0063", "Carbonated water port plate in rear rails"),
        ("HSM-0064", "Flavor A port plate in rear rails"),
        ("HSM-0065", "Flavor B port plate in rear rails"),
        ("HSM-0066", "CO2 port plate in rear rails"),
        ("HSM-0067", "Drain port plate in rear rails"),
    ];
    for (host, title) in defs {
        if !catalog.contains(host) || !catalog.contains("HSM-0081") {
            continue;
        }
        out.push(FitItem {
            id: format!("fit-{seq:03}-{}", slug(title)),
            title: title.to_string(),
            host_material: host.to_string(),
            mate_material: "HSM-0081".to_string(),
            host_name: mat_name(catalog, host),
            mate_name: mat_name(catalog, "HSM-0081"),
            motion: "sliding".to_string(),
            recommended_allowance_mm: round3(rec),
            measured_gap_mm: Some(edge_gap),
            status: classify_fit_status(edge_gap, rec),
            model_key: Some("manifold-layout/enclosure-assembly.step".to_string()),
            host_solid: None,
            mate_solid: Some("enclosure-back-top".to_string()),
            dimensions: vec![FitDimensionRow {
                label: "Gap per edge, centered".to_string(),
                reference: Some("Between rails".to_string()),
                nominal_mm: Some(rail_span),
                chosen_mm: width,
                clearance_mm: Some(edge_gap),
                recommended_mm: Some(round3(rec)),
                supported: false,
                faces: 1,
            }],
            note: format!(
                "CO2 trials set the trim at {side_clearance:.2} mm off each edge of the blank."
            ),
            source_kind: "clearance".to_string(),
        });
        *seq += 1;
    }
}

fn load_organizer_bores(
    hardware_dir: &Path,
    scalars: &FitScalars,
    catalog: &MaterialCatalog,
    out: &mut Vec<FitItem>,
    seq: &mut usize,
) {
    if !catalog.contains("HSM-0098") {
        return;
    }
    let Some(doc) = read_optional_json(
        &hardware_dir.join("printed-parts/faucet/umbilical-organizer/physical-acceptance.json"),
    ) else {
        return;
    };
    let Some(geom) = doc.get("geometry") else {
        return;
    };
    let bev = geom
        .get("quarter_inch_bore_diameter_mm")
        .and_then(|v| v.as_f64())
        .unwrap_or(6.75);
    let drain = geom
        .get("drain_bore_diameter_mm")
        .and_then(|v| v.as_f64())
        .unwrap_or(4.35);
    let rec = scalars.recommended("sliding", false);

    let defs = [
        ("HSM-0575", "Soda tube bore in organizer", 6.35, bev),
        ("HSM-0108", "Drain tube bore in organizer", 4.0, drain),
        ("HSM-0107", "Flavor tube bores in organizer", 4.0, drain),
    ];
    for (mate, title, nom, chosen) in defs {
        if !catalog.contains(mate) {
            continue;
        }
        let gap = round3(chosen - nom);
        out.push(FitItem {
            id: format!("fit-{seq:03}-{}", slug(title)),
            title: title.to_string(),
            host_material: "HSM-0098".to_string(),
            mate_material: mate.to_string(),
            host_name: mat_name(catalog, "HSM-0098"),
            mate_name: mat_name(catalog, mate),
            motion: "sliding".to_string(),
            recommended_allowance_mm: round3(rec),
            measured_gap_mm: Some(gap),
            status: classify_fit_status(gap, rec),
            model_key: Some("faucet-layout/faucet-assembly.step".to_string()),
            host_solid: Some("umbilical-organizer".to_string()),
            mate_solid: None,
            dimensions: vec![FitDimensionRow {
                label: "Bore diameter".to_string(),
                reference: Some("Tube OD".to_string()),
                nominal_mm: Some(nom),
                chosen_mm: chosen,
                clearance_mm: Some(gap),
                recommended_mm: Some(round3(rec)),
                supported: false,
                faces: 2,
            }],
            note: "Sliding fit selected from physical bore acceptance coupons.".to_string(),
            source_kind: "clearance".to_string(),
        });
        *seq += 1;
    }
}

fn load_magnet_pocket(
    hardware_dir: &Path,
    scalars: &FitScalars,
    catalog: &MaterialCatalog,
    out: &mut Vec<FitItem>,
    seq: &mut usize,
) {
    if !catalog.contains("HSM-0033") || !catalog.contains("HSM-0034") {
        return;
    }
    let Some(doc) = read_optional_json(
        &hardware_dir.join("printed-parts/cold-core/magnetic-float/all-aero/design.json"),
    ) else {
        return;
    };
    let Some(d) = doc.get("dimensions_mm") else {
        return;
    };
    let Some(mag) = doc.get("magnet") else {
        return;
    };
    let (Some(od), Some(id_m), Some(thick), Some(p_od), Some(p_id), Some(p_seat), Some(p_roof)) = (
        mag.get("od_mm").and_then(|v| v.as_f64()),
        mag.get("id_mm").and_then(|v| v.as_f64()),
        mag.get("thickness_mm").and_then(|v| v.as_f64()),
        d.get("pocket_od").and_then(|v| v.as_f64()),
        d.get("pocket_id").and_then(|v| v.as_f64()),
        d.get("magnet_seat").and_then(|v| v.as_f64()),
        d.get("pocket_roof").and_then(|v| v.as_f64()),
    ) else {
        return;
    };
    let outer_gap = round3(p_od - od);
    let boss_gap = round3(id_m - p_id);
    let roof_gap = round3(p_roof - (p_seat + thick));
    let rec = scalars.recommended("static", false);
    let min_gap = outer_gap.min(boss_gap).min(roof_gap);

    out.push(FitItem {
        id: format!("fit-{seq:03}-float-magnet-pocket"),
        title: "Float magnet pocket".to_string(),
        host_material: "HSM-0033".to_string(),
        mate_material: "HSM-0034".to_string(),
        host_name: mat_name(catalog, "HSM-0033"),
        mate_name: mat_name(catalog, "HSM-0034"),
        motion: "static".to_string(),
        recommended_allowance_mm: round3(rec),
        measured_gap_mm: Some(min_gap),
        status: classify_fit_status(min_gap, rec),
        model_key: Some(
            "printed-parts/cold-core/magnetic-float/all-aero/assembly.step".to_string(),
        ),
        host_solid: Some("float-aero".to_string()),
        mate_solid: Some("RC62".to_string()),
        dimensions: vec![
            FitDimensionRow {
                label: "Pocket diameter".to_string(),
                reference: Some("Magnet OD".to_string()),
                nominal_mm: Some(od),
                chosen_mm: p_od,
                clearance_mm: Some(outer_gap),
                recommended_mm: Some(round3(rec)),
                supported: false,
                faces: 2,
            },
            FitDimensionRow {
                label: "Center boss diameter".to_string(),
                reference: Some("Magnet ID".to_string()),
                nominal_mm: Some(id_m),
                chosen_mm: p_id,
                clearance_mm: Some(boss_gap),
                recommended_mm: Some(round3(rec)),
                supported: false,
                faces: 2,
            },
            FitDimensionRow {
                label: "Gap above seated magnet".to_string(),
                reference: Some("Magnet top".to_string()),
                nominal_mm: Some(thick),
                chosen_mm: roof_gap,
                clearance_mm: Some(roof_gap),
                recommended_mm: Some(round3(scalars.recommended("static", true))),
                supported: true,
                faces: 1,
            },
        ],
        note: "RC62 magnet seated during print pause; current ASA Aero pocket adds 0.20 mm roof clearance.".to_string(),
        source_kind: "clearance".to_string(),
    });
    *seq += 1;
}
