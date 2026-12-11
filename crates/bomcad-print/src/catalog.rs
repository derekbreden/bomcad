use crate::gcode::{parse_gcode_3mf_file, parse_gcode_file, peek_gcode_3mf_metadata, peek_gcode_header};
use crate::replay::{decode_replay_file, peek_replay_header};
use crate::types::{PlatePartRef, PlateSummary, PrintPlayback, RelatedPrintRef};
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

const ARCHIVE_RELEASE_BASE: &str =
    "https://github.com/derekbreden/homesodamachine/releases/download/print-projects";

const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".cache",
    "dist",
    "build",
    "__pycache__",
    ".venv",
];

#[derive(Debug, Deserialize)]
struct RawPlate {
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    material: String,
    #[serde(default)]
    filament: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    thumbnail: Option<String>,
    #[serde(default)]
    parts: Vec<RawPlatePart>,
    #[serde(default, rename = "relatedPrints")]
    related_prints: Vec<RawRelatedPrint>,
}

#[derive(Debug, Deserialize)]
struct RawPlatePart {
    #[serde(default)]
    label: String,
    #[serde(default)]
    material: String,
    #[serde(default = "default_one")]
    quantity: u32,
}

#[derive(Debug, Deserialize)]
struct RawRelatedPrint {
    #[serde(default)]
    label: String,
    #[serde(default)]
    material: Option<String>,
    #[serde(default)]
    href: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawCatalogEntry {
    #[serde(default)]
    title: String,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    slice: Option<String>,
    #[serde(default = "default_one")]
    plate: u32,
    #[serde(default)]
    recipe_target: Option<String>,
    #[serde(default)]
    project_sha256: Option<String>,
    #[serde(default)]
    archive_sha256: Option<String>,
    #[serde(default)]
    layers: Option<u32>,
    #[serde(default)]
    process: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, Default)]
struct RawPrintArchive {
    #[serde(default)]
    blobs: HashMap<String, RawArchiveBlob>,
    #[serde(default)]
    checkout: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct RawArchiveBlob {
    #[serde(default)]
    archive: String,
    #[serde(default)]
    sha256: String,
}

#[derive(Debug, Deserialize, Default)]
struct RawPiecesFile {
    #[serde(default)]
    pieces: HashMap<String, RawPiece>,
}

#[derive(Debug, Deserialize)]
struct RawPiece {
    #[serde(default)]
    parts: Vec<RawPiecePart>,
}

#[derive(Debug, Deserialize)]
struct RawPiecePart {
    #[serde(default)]
    stl: Option<String>,
}

fn default_one() -> u32 {
    1
}

#[derive(Default)]
struct ArchiveIndex {
    sha256_to_blobs: HashMap<String, Vec<(String, String)>>,
    blob_to_checkouts: HashMap<String, Vec<String>>,
}

impl ArchiveIndex {
    fn load(project_root: &Path) -> Self {
        let path = project_root.join("hardware/print-archive.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        let Ok(raw) = serde_json::from_str::<RawPrintArchive>(&text) else {
            return Self::default();
        };

        let mut sha256_to_blobs: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for (blob_id, info) in raw.blobs {
            if !info.sha256.is_empty() {
                sha256_to_blobs
                    .entry(info.sha256)
                    .or_default()
                    .push((blob_id, info.archive));
            }
        }
        for entries in sha256_to_blobs.values_mut() {
            entries.sort();
        }

        let mut blob_to_checkouts: HashMap<String, Vec<String>> = HashMap::new();
        for (rel_path, blob_id) in raw.checkout {
            blob_to_checkouts.entry(blob_id).or_default().push(rel_path);
        }
        for paths in blob_to_checkouts.values_mut() {
            paths.sort_by(|a, b| {
                let a_cache = a.starts_with(".cache/");
                let b_cache = b.starts_with(".cache/");
                a_cache.cmp(&b_cache).then_with(|| a.cmp(b))
            });
        }

        Self {
            sha256_to_blobs,
            blob_to_checkouts,
        }
    }

    fn find_checkout(&self, project_root: &Path, sha256: &str, prefer_project_3mf: bool) -> Option<PathBuf> {
        let blobs = self.sha256_to_blobs.get(sha256)?;
        let mut candidates: Vec<(bool, bool, PathBuf)> = Vec::new();
        for (blob_id, _) in blobs {
            if let Some(rels) = self.blob_to_checkouts.get(blob_id) {
                for rel in rels {
                    let full = project_root.join(rel);
                    if full.is_file() {
                        let lower = rel.to_ascii_lowercase();
                        let is_cache = lower.starts_with(".cache/");
                        let matches_ext = if prefer_project_3mf {
                            lower.ends_with(".3mf") && !lower.ends_with(".gcode.3mf")
                        } else {
                            lower.ends_with(".gcode.3mf")
                        };
                        candidates.push((!matches_ext, is_cache, full));
                    }
                }
            }
        }
        candidates.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        candidates.into_iter().next().map(|(_, _, p)| p)
    }

    fn find_archive_name(&self, sha256: &str) -> Option<&str> {
        self.sha256_to_blobs
            .get(sha256)?
            .iter()
            .find(|(_, archive)| !archive.is_empty())
            .map(|(_, archive)| archive.as_str())
    }
}

#[derive(Default)]
struct ResolvedAssets {
    project_path: Option<String>,
    slice_path: Option<String>,
    stl_paths: Vec<String>,
    archive_download_url: Option<String>,
    open_path: Option<String>,
    open_kind: Option<String>,
}

/// Discover all printable plates in `project_root`.
///
/// Supports both structured `homesodamachine`-style projects (`hardware/printed-parts/plates.json`
/// + `print-playbacks/catalog.json` + `hardware/print-archive.json` + `pieces.json`) and
/// generic hardware project folders containing `*.gcode.3mf`, `*.gcode`, or `*.3mf` files.
pub fn discover_plates(project_root: &Path) -> Vec<PlateSummary> {
    let root = std::fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
    let plates_path = root.join("hardware/printed-parts/plates.json");
    let catalog_path = root.join("print-playbacks/catalog.json");

    if plates_path.is_file() || catalog_path.is_file() {
        discover_structured_plates(&root, &plates_path, &catalog_path)
    } else {
        discover_generic_plates(&root)
    }
}

/// Load a full [`PrintPlayback`] for a plate ID, material ID, or direct file path inside `project_root`.
pub fn load_playback_for_id(
    project_root: &Path,
    plate_or_material_id: &str,
) -> Result<PrintPlayback> {
    let root = std::fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
    let key = plate_or_material_id.trim();
    if key.is_empty() {
        bail!("plate or material id cannot be empty");
    }

    // Direct file path shortcut (supports opening an arbitrary replay or G-code file).
    let direct = Path::new(key);
    let candidate_file = if direct.is_absolute() && direct.is_file() {
        Some(direct.to_path_buf())
    } else {
        let joined = root.join(key);
        joined.is_file().then_some(joined)
    };
    if let Some(file_path) = candidate_file {
        return load_direct_file(&file_path);
    }

    let plates_path = root.join("hardware/printed-parts/plates.json");
    let catalog_path = root.join("print-playbacks/catalog.json");
    if plates_path.is_file() || catalog_path.is_file() {
        return load_structured_playback(&root, &plates_path, &catalog_path, key);
    }

    load_generic_playback(&root, key)
}

/// Parse filament weight in grams from a catalog `process["Material"]` string,
/// e.g. `"Polymaker Fiberon PET-GF15, black (~1,218 g — 3 kg spool)"` -> `Some(1218.0)`.
pub fn parse_filament_grams(text: &str) -> Option<f32> {
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        // Reject numbers glued directly to a preceding letter (e.g. "PET-GF15" or "M5").
        if i > 0 && bytes[i - 1].is_ascii_alphabetic() {
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.' || bytes[i] == b',') {
                i += 1;
            }
            continue;
        }

        let start = i;
        let mut saw_dot = false;
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_digit() {
                i += 1;
            } else if b == b',' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                i += 1;
            } else if b == b'.' && !saw_dot && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                saw_dot = true;
                i += 1;
            } else {
                break;
            }
        }
        let num_str = &text[start..i];

        // Skip optional whitespace between number and unit.
        let mut j = i;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }

        // Match standalone `g` / `g.` / `grams` (NOT `kg`, NOT `gf`, NOT `gyroid`).
        if j < bytes.len() && (bytes[j] == b'g' || bytes[j] == b'G') {
            let after_g = j + 1;
            let rest_lower = text[j..].to_ascii_lowercase();
            let is_gram_unit = if after_g >= bytes.len() || !bytes[after_g].is_ascii_alphabetic() {
                true
            } else {
                rest_lower.starts_with("grams")
                    && !bytes
                        .get(j + 5)
                        .is_some_and(|b| b.is_ascii_alphabetic())
                    || rest_lower.starts_with("gram")
                        && !bytes
                            .get(j + 4)
                            .is_some_and(|b| b.is_ascii_alphabetic())
            };

            if is_gram_unit {
                let clean: String = num_str.chars().filter(|&c| c != ',').collect();
                if let Ok(val) = clean.parse::<f32>()
                    && val.is_finite()
                    && val > 0.0
                {
                    return Some(val);
                }
            }
        }
    }

    None
}

fn load_direct_file(path: &Path) -> Result<PrintPlayback> {
    let lower = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut pb = if lower.ends_with(".json.gz") || lower.ends_with(".json") {
        decode_replay_file(path)?
    } else if lower.ends_with(".gcode.3mf") {
        let mut pb = parse_gcode_3mf_file(path, None)?;
        pb.resolved_slice_path = Some(path.to_string_lossy().into_owned());
        pb
    } else {
        let mut pb = parse_gcode_file(path)?;
        pb.resolved_slice_path = Some(path.to_string_lossy().into_owned());
        pb
    };

    if lower.ends_with(".gcode.3mf")
        && let Some(sib) = sibling_project_3mf(path)
    {
        pb.resolved_project_path = Some(sib.to_string_lossy().into_owned());
    }
    Ok(pb)
}

fn discover_structured_plates(
    root: &Path,
    plates_path: &Path,
    catalog_path: &Path,
) -> Vec<PlateSummary> {
    let catalog = load_catalog_map(catalog_path);
    let archive = ArchiveIndex::load(root);
    let pieces = load_pieces_file(root);
    let printed_index = index_printed_parts_basenames(root);

    let raw_plates: Vec<RawPlate> = std::fs::read_to_string(plates_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    if !raw_plates.is_empty() {
        let mut summaries = Vec::with_capacity(raw_plates.len());
        for plate in raw_plates {
            let entry = lookup_catalog_for_plate(&plate, &catalog);
            let resolved = entry
                .map(|e| resolve_assets(root, e, &archive, &pieces, &printed_index))
                .unwrap_or_default();
            let replay_path = entry.and_then(|e| resolve_replay_path(root, &e.sha256));

            let mut layers = entry.and_then(|e| e.layers).unwrap_or(0);
            let mut estimated_seconds = 0.0f32;
            if let Some(rp) = replay_path.as_ref()
                && let Ok(hdr) = peek_replay_header(rp)
            {
                estimated_seconds = hdr.total_seconds;
                if layers == 0 && hdr.last_layer > 0 {
                    layers = hdr.last_layer;
                }
            }

            let process = entry.map(|e| e.process.clone()).unwrap_or_default();
            let filament_grams = process
                .get("Material")
                .and_then(|m| parse_filament_grams(m));

            let thumbnail_path = resolve_thumbnail(root, &plate.id, plate.thumbnail.as_deref());
            let plate_index = entry.map(|e| e.plate.max(1)).unwrap_or(1);

            let parts = plate
                .parts
                .into_iter()
                .map(|p| PlatePartRef {
                    label: p.label,
                    material: p.material,
                    quantity: p.quantity.max(1),
                })
                .collect();
            let related_prints = plate
                .related_prints
                .into_iter()
                .map(|r| RelatedPrintRef {
                    label: r.label,
                    material: r.material,
                    href: r.href,
                })
                .collect();

            summaries.push(PlateSummary {
                id: plate.id,
                label: plate.label,
                scope: if plate.scope.is_empty() {
                    "machine".to_string()
                } else {
                    plate.scope
                },
                material: plate.material,
                filament: plate.filament,
                detail: plate.detail,
                plate_index,
                layers,
                estimated_seconds,
                filament_grams,
                thumbnail_path: thumbnail_path.map(|p| p.to_string_lossy().into_owned()),
                replay_path: replay_path.map(|p| p.to_string_lossy().into_owned()),
                resolved_open_path: resolved.open_path,
                resolved_open_kind: resolved.open_kind,
                parts,
                related_prints,
                process,
            });
        }
        return summaries;
    }

    // Fallback: `catalog.json` exists without `plates.json`.
    let mut summaries = Vec::with_capacity(catalog.len());
    for (mat_id, entry) in &catalog {
        let resolved = resolve_assets(root, entry, &archive, &pieces, &printed_index);
        let replay_path = resolve_replay_path(root, &entry.sha256);
        let mut layers = entry.layers.unwrap_or(0);
        let mut estimated_seconds = 0.0f32;
        if let Some(rp) = replay_path.as_ref()
            && let Ok(hdr) = peek_replay_header(rp)
        {
            estimated_seconds = hdr.total_seconds;
            if layers == 0 && hdr.last_layer > 0 {
                layers = hdr.last_layer;
            }
        }
        let filament = entry
            .process
            .get("Material")
            .cloned()
            .unwrap_or_default();
        let filament_grams = parse_filament_grams(&filament);

        summaries.push(PlateSummary {
            id: mat_id.clone(),
            label: if entry.title.is_empty() {
                mat_id.clone()
            } else {
                entry.title.clone()
            },
            scope: "catalog".to_string(),
            material: mat_id.clone(),
            filament,
            detail: String::new(),
            plate_index: entry.plate.max(1),
            layers,
            estimated_seconds,
            filament_grams,
            thumbnail_path: None,
            replay_path: replay_path.map(|p| p.to_string_lossy().into_owned()),
            resolved_open_path: resolved.open_path,
            resolved_open_kind: resolved.open_kind,
            parts: vec![PlatePartRef {
                label: entry.title.clone(),
                material: mat_id.clone(),
                quantity: 1,
            }],
            related_prints: Vec::new(),
            process: entry.process.clone(),
        });
    }
    summaries
}

fn load_structured_playback(
    root: &Path,
    plates_path: &Path,
    catalog_path: &Path,
    id_or_material: &str,
) -> Result<PrintPlayback> {
    let catalog = load_catalog_map(catalog_path);
    let archive = ArchiveIndex::load(root);
    let pieces = load_pieces_file(root);
    let printed_index = index_printed_parts_basenames(root);

    let raw_plates: Vec<RawPlate> = std::fs::read_to_string(plates_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let matched_plate = raw_plates
        .iter()
        .find(|p| p.id == id_or_material)
        .or_else(|| {
            raw_plates
                .iter()
                .find(|p| p.id.eq_ignore_ascii_case(id_or_material))
        });

    let matched_catalog: Option<(&str, &RawCatalogEntry)> = if let Some(plate) = matched_plate {
        lookup_catalog_entry_with_key(plate, &catalog)
    } else if let Some((k, v)) = catalog.get_key_value(id_or_material) {
        Some((k.as_str(), v))
    } else {
        catalog
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(id_or_material))
            .map(|(k, v)| (k.as_str(), v))
    };

    let Some((cat_key, entry)) = matched_catalog else {
        bail!("no plate or catalog entry found for `{id_or_material}`");
    };

    let resolved = resolve_assets(root, entry, &archive, &pieces, &printed_index);
    let replay_path = resolve_replay_path(root, &entry.sha256);

    let mut playback = if let Some(rp) = replay_path.as_ref() {
        decode_replay_file(rp)
            .with_context(|| format!("decoding replay for `{id_or_material}` ({})", rp.display()))?
    } else if let Some(slice_str) = resolved.slice_path.as_deref() {
        parse_gcode_3mf_file(Path::new(slice_str), Some(entry.plate.max(1))).with_context(|| {
            format!("parsing slice `{slice_str}` for `{id_or_material}`")
        })?
    } else {
        return Err(anyhow!(
            "neither precomputed replay nor local slice found for `{id_or_material}` (catalog `{cat_key}`)"
        ));
    };

    playback.id = matched_plate
        .map(|p| p.id.clone())
        .unwrap_or_else(|| cat_key.to_string());
    if !entry.title.trim().is_empty() {
        playback.title = entry.title.clone();
    } else if let Some(plate) = matched_plate
        && !plate.label.trim().is_empty()
    {
        playback.title = plate.label.clone();
    }

    for (k, v) in &entry.process {
        playback.process.insert(k.clone(), v.clone());
    }

    if playback.filament_grams.is_none() {
        playback.filament_grams = entry
            .process
            .get("Material")
            .and_then(|m| parse_filament_grams(m));
    }
    if playback.filament_grams.is_none()
        && let Some(slice_str) = resolved.slice_path.as_deref()
        && let Ok(meta) = peek_gcode_3mf_metadata(Path::new(slice_str), Some(entry.plate.max(1)))
    {
        playback.filament_grams = meta.weight_grams;
    }

    playback.resolved_project_path = resolved.project_path;
    playback.resolved_slice_path = resolved.slice_path;
    playback.resolved_stl_paths = resolved.stl_paths;
    playback.archive_download_url = resolved.archive_download_url;

    Ok(playback)
}

fn resolve_assets(
    root: &Path,
    entry: &RawCatalogEntry,
    archive: &ArchiveIndex,
    pieces: &RawPiecesFile,
    printed_index: &HashMap<String, Vec<PathBuf>>,
) -> ResolvedAssets {
    let mut out = ResolvedAssets::default();

    // 1. project_sha256 -> print-archive.json blobs -> existing checkout path on disk.
    if let Some(psha) = entry.project_sha256.as_deref()
        && !psha.is_empty()
        && let Some(path) = archive.find_checkout(root, psha, true)
    {
        out.project_path = Some(path.to_string_lossy().into_owned());
    }

    // 2. Sibling `.3mf` next to `catalog.slice` (or basename search under `hardware/printed-parts/`).
    if out.project_path.is_none()
        && let Some(slice_rel) = entry.slice.as_deref()
        && !slice_rel.is_empty()
    {
        let sibling_rel = slice_rel
            .strip_suffix(".gcode.3mf")
            .map(|stem| format!("{stem}.3mf"));
        if let Some(ref sib) = sibling_rel {
            let direct = root.join(sib);
            if direct.is_file() {
                out.project_path = Some(direct.to_string_lossy().into_owned());
            } else if let Some(fname) = Path::new(sib).file_name().and_then(|s| s.to_str())
                && let Some(found) = pick_best_indexed_path(printed_index, fname)
            {
                out.project_path = Some(found.to_string_lossy().into_owned());
            }
        }
    }

    // 3. `project_root/<catalog.slice>` (or basename search) or `archive_sha256` checkout.
    if let Some(slice_rel) = entry.slice.as_deref()
        && !slice_rel.is_empty()
    {
        let direct = root.join(slice_rel);
        if direct.is_file() {
            out.slice_path = Some(direct.to_string_lossy().into_owned());
        } else if let Some(fname) = Path::new(slice_rel).file_name().and_then(|s| s.to_str())
            && let Some(found) = pick_best_indexed_path(printed_index, fname)
        {
            out.slice_path = Some(found.to_string_lossy().into_owned());
        }
    }
    if out.slice_path.is_none()
        && let Some(asha) = entry.archive_sha256.as_deref()
        && !asha.is_empty()
        && let Some(path) = archive.find_checkout(root, asha, false)
    {
        out.slice_path = Some(path.to_string_lossy().into_owned());
    }

    // 4. `pieces.json[catalog.recipe_target].parts[].stl` on disk.
    if let Some(target) = entry.recipe_target.as_deref()
        && let Some(piece) = pieces.pieces.get(target)
    {
        for part in &piece.parts {
            if let Some(stl_rel) = part.stl.as_deref()
                && !stl_rel.is_empty()
            {
                let full = root.join(stl_rel);
                if full.is_file() {
                    let s = full.to_string_lossy().into_owned();
                    if !out.stl_paths.contains(&s) {
                        out.stl_paths.push(s);
                    }
                }
            }
        }
    }

    // 5. GitHub release archive download URL if blob exists in `print-archive.json`.
    let archive_name = entry
        .project_sha256
        .as_deref()
        .and_then(|sha| archive.find_archive_name(sha))
        .or_else(|| {
            entry
                .archive_sha256
                .as_deref()
                .and_then(|sha| archive.find_archive_name(sha))
        });
    if let Some(arch) = archive_name {
        out.archive_download_url = Some(format!("{ARCHIVE_RELEASE_BASE}/{arch}"));
    }

    // Select winning single open target strictly following the priority ladder.
    if let Some(ref p) = out.project_path {
        out.open_path = Some(p.clone());
        out.open_kind = Some("project_3mf".to_string());
    } else if let Some(ref s) = out.slice_path {
        out.open_path = Some(s.clone());
        out.open_kind = Some("slice_gcode_3mf".to_string());
    } else if let Some(stl) = out.stl_paths.first() {
        out.open_path = Some(stl.clone());
        out.open_kind = Some("stl".to_string());
    } else if let Some(ref url) = out.archive_download_url {
        out.open_path = Some(url.clone());
        out.open_kind = Some("archive".to_string());
    }

    out
}

fn load_catalog_map(catalog_path: &Path) -> BTreeMap<String, RawCatalogEntry> {
    std::fs::read_to_string(catalog_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn load_pieces_file(root: &Path) -> RawPiecesFile {
    let path = root.join("hardware/printed-parts/enclosure/trial-preparation/pieces.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn lookup_catalog_for_plate<'a>(
    plate: &RawPlate,
    catalog: &'a BTreeMap<String, RawCatalogEntry>,
) -> Option<&'a RawCatalogEntry> {
    lookup_catalog_entry_with_key(plate, catalog).map(|(_, v)| v)
}

fn lookup_catalog_entry_with_key<'a>(
    plate: &RawPlate,
    catalog: &'a BTreeMap<String, RawCatalogEntry>,
) -> Option<(&'a str, &'a RawCatalogEntry)> {
    if !plate.material.is_empty()
        && let Some((k, v)) = catalog.get_key_value(&plate.material)
    {
        return Some((k.as_str(), v));
    }
    for part in &plate.parts {
        if !part.material.is_empty()
            && let Some((k, v)) = catalog.get_key_value(&part.material)
        {
            return Some((k.as_str(), v));
        }
    }
    None
}

fn resolve_replay_path(root: &Path, sha256: &str) -> Option<PathBuf> {
    let sha = sha256.trim();
    if sha.is_empty() {
        return None;
    }
    let gz = root.join("print-playbacks").join(format!("{sha}.json.gz"));
    if gz.is_file() {
        return Some(gz);
    }
    let plain = root.join("print-playbacks").join(format!("{sha}.json"));
    plain.is_file().then_some(plain)
}

fn resolve_thumbnail(root: &Path, plate_id: &str, declared: Option<&str>) -> Option<PathBuf> {
    if let Some(raw) = declared
        && !raw.trim().is_empty()
    {
        let rel = raw.trim().trim_start_matches('/');
        let in_public = root.join("web/public").join(rel);
        if in_public.is_file() {
            return Some(in_public);
        }
        let direct = root.join(rel);
        if direct.is_file() {
            return Some(direct);
        }
    }

    for ext in ["webp", "png", "jpg"] {
        let candidate = root
            .join("web/public/parts/plates")
            .join(format!("{plate_id}.{ext}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn index_printed_parts_basenames(root: &Path) -> HashMap<String, Vec<PathBuf>> {
    let mut index: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let dir = root.join("hardware/printed-parts");
    if !dir.is_dir() {
        return index;
    }

    for entry in WalkDir::new(&dir)
        .into_iter()
        .filter_entry(|e| !should_skip_entry(e))
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let Some(fname) = entry.file_name().to_str() else {
            continue;
        };
        let lower = fname.to_ascii_lowercase();
        if lower.ends_with(".3mf") {
            index
                .entry(lower)
                .or_default()
                .push(entry.into_path());
        }
    }

    for paths in index.values_mut() {
        paths.sort_by(|a, b| {
            let a_ready = a.to_string_lossy().contains("/ready/");
            let b_ready = b.to_string_lossy().contains("/ready/");
            b_ready.cmp(&a_ready).then_with(|| a.cmp(b))
        });
    }
    index
}

fn pick_best_indexed_path<'a>(
    index: &'a HashMap<String, Vec<PathBuf>>,
    filename: &str,
) -> Option<&'a PathBuf> {
    index
        .get(&filename.to_ascii_lowercase())
        .and_then(|paths| paths.first())
}

fn should_skip_entry(entry: &walkdir::DirEntry) -> bool {
    if entry.depth() == 0 || !entry.file_type().is_dir() {
        return false;
    }
    let Some(name) = entry.file_name().to_str() else {
        return false;
    };
    SKIP_DIRS.contains(&name)
}

fn sibling_project_3mf(gcode_3mf: &Path) -> Option<PathBuf> {
    let fname = gcode_3mf.file_name()?.to_str()?;
    let lower = fname.to_ascii_lowercase();
    if !lower.ends_with(".gcode.3mf") {
        return None;
    }
    let stem = &fname[..fname.len() - ".gcode.3mf".len()];
    let cand = gcode_3mf.with_file_name(format!("{stem}.3mf"));
    cand.is_file().then_some(cand)
}

#[derive(Debug)]
struct GenericPlateCandidate {
    id: String,
    label: String,
    slice_path: Option<PathBuf>,
    project_path: Option<PathBuf>,
    is_plain_gcode: bool,
}

fn scan_generic_candidates(root: &Path) -> Vec<GenericPlateCandidate> {
    let mut gcode_3mf_files: Vec<PathBuf> = Vec::new();
    let mut plain_gcode_files: Vec<PathBuf> = Vec::new();
    let mut project_3mf_files: Vec<PathBuf> = Vec::new();

    for entry in WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| !should_skip_entry(e))
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let Some(fname) = entry.file_name().to_str() else {
            continue;
        };
        let lower = fname.to_ascii_lowercase();
        if lower.ends_with(".gcode.3mf") {
            gcode_3mf_files.push(entry.into_path());
        } else if lower.ends_with(".gcode") {
            plain_gcode_files.push(entry.into_path());
        } else if lower.ends_with(".3mf") {
            project_3mf_files.push(entry.into_path());
        }
    }

    gcode_3mf_files.sort();
    plain_gcode_files.sort();
    project_3mf_files.sort();

    let project_set: HashSet<PathBuf> = project_3mf_files.iter().cloned().collect();
    let mut consumed_projects: HashSet<PathBuf> = HashSet::new();
    let mut raw_items: Vec<(String, Option<PathBuf>, Option<PathBuf>, bool)> = Vec::new();

    for path in gcode_3mf_files {
        let paired_project = sibling_project_3mf(&path).filter(|p| project_set.contains(p));
        if let Some(ref proj) = paired_project {
            consumed_projects.insert(proj.clone());
        }
        let stem = strip_print_ext(
            path.file_name().and_then(|s| s.to_str()).unwrap_or("plate"),
        )
        .to_string();
        raw_items.push((stem, Some(path), paired_project, false));
    }

    for path in plain_gcode_files {
        let stem = strip_print_ext(
            path.file_name().and_then(|s| s.to_str()).unwrap_or("plate"),
        )
        .to_string();
        raw_items.push((stem, Some(path), None, true));
    }

    for path in project_3mf_files {
        if consumed_projects.contains(&path) {
            continue;
        }
        let stem = strip_print_ext(
            path.file_name().and_then(|s| s.to_str()).unwrap_or("plate"),
        )
        .to_string();
        raw_items.push((stem, None, Some(path), false));
    }

    let mut used_ids: HashSet<String> = HashSet::new();
    let mut candidates = Vec::with_capacity(raw_items.len());
    for (stem, slice_path, project_path, is_plain_gcode) in raw_items {
        let base_slug = slugify(&stem);
        let mut id = base_slug.clone();
        let mut suffix = 2u32;
        while !used_ids.insert(id.clone()) {
            id = format!("{base_slug}-{suffix}");
            suffix += 1;
        }
        candidates.push(GenericPlateCandidate {
            id,
            label: humanize_stem(&stem),
            slice_path,
            project_path,
            is_plain_gcode,
        });
    }
    candidates.sort_by(|a, b| a.id.cmp(&b.id));
    candidates
}

fn discover_generic_plates(root: &Path) -> Vec<PlateSummary> {
    let candidates = scan_generic_candidates(root);
    let mut out = Vec::with_capacity(candidates.len());

    for cand in candidates {
        let mut layers = 0u32;
        let mut estimated_seconds = 0.0f32;
        let mut filament_grams = None;
        let mut filament = String::new();
        let mut plate_index = 1u32;
        let mut process = BTreeMap::new();
        let mut parts = Vec::new();

        let mut playable_path = cand.slice_path.clone();
        if let Some(ref slice_path) = cand.slice_path {
            if cand.is_plain_gcode {
                if let Ok(hdr) = peek_gcode_header(slice_path) {
                    layers = hdr.layers.unwrap_or(0);
                    estimated_seconds = hdr.estimated_seconds.unwrap_or(0.0);
                    filament_grams = hdr.filament_grams;
                }
            } else if let Ok(meta) = peek_gcode_3mf_metadata(slice_path, None) {
                plate_index = meta.plate_index.max(1);
                layers = meta.layers.unwrap_or(0);
                estimated_seconds = meta.prediction_seconds.unwrap_or(0.0);
                filament_grams = meta.weight_grams;
                if let Some(first_f) = meta.filaments.first() {
                    filament = first_f.filament_type.clone();
                }
                for obj in &meta.objects {
                    parts.push(PlatePartRef {
                        label: obj.clone(),
                        material: String::new(),
                        quantity: 1,
                    });
                }
                process = meta.process;
            }
        } else if let Some(ref proj_path) = cand.project_path
            && let Ok(meta) = peek_gcode_3mf_metadata(proj_path, None)
        {
            plate_index = meta.plate_index.max(1);
            layers = meta.layers.unwrap_or(0);
            estimated_seconds = meta.prediction_seconds.unwrap_or(0.0);
            filament_grams = meta.weight_grams;
            if let Some(first_f) = meta.filaments.first() {
                filament = first_f.filament_type.clone();
            }
            for obj in &meta.objects {
                parts.push(PlatePartRef {
                    label: obj.clone(),
                    material: String::new(),
                    quantity: 1,
                });
            }
            process = meta.process;
            if meta.gcode_entry_name.is_some() {
                playable_path = Some(proj_path.clone());
            }
        }

        if parts.is_empty() {
            parts.push(PlatePartRef {
                label: cand.label.clone(),
                material: String::new(),
                quantity: 1,
            });
        }

        let (resolved_open_path, resolved_open_kind) = if let Some(ref proj) = cand.project_path {
            (
                Some(proj.to_string_lossy().into_owned()),
                Some("project_3mf".to_string()),
            )
        } else if let Some(ref slice) = cand.slice_path {
            (
                Some(slice.to_string_lossy().into_owned()),
                Some("slice_gcode_3mf".to_string()),
            )
        } else {
            (None, None)
        };

        let detail = cand
            .slice_path
            .as_ref()
            .or(cand.project_path.as_ref())
            .and_then(|p| p.strip_prefix(root).ok())
            .map(|rel| rel.to_string_lossy().into_owned())
            .unwrap_or_default();

        out.push(PlateSummary {
            id: cand.id,
            label: cand.label,
            scope: "project".to_string(),
            material: String::new(),
            filament,
            detail,
            plate_index,
            layers,
            estimated_seconds,
            filament_grams,
            thumbnail_path: None,
            replay_path: playable_path.map(|p| p.to_string_lossy().into_owned()),
            resolved_open_path,
            resolved_open_kind,
            parts,
            related_prints: Vec::new(),
            process,
        });
    }
    out
}

fn load_generic_playback(root: &Path, plate_id: &str) -> Result<PrintPlayback> {
    let candidates = scan_generic_candidates(root);
    let cand = candidates
        .into_iter()
        .find(|c| c.id == plate_id || c.id.eq_ignore_ascii_case(plate_id))
        .ok_or_else(|| anyhow!("no printable plate `{plate_id}` found in {}", root.display()))?;

    let playable_path = cand
        .slice_path
        .as_ref()
        .or(cand.project_path.as_ref())
        .ok_or_else(|| anyhow!("plate `{plate_id}` has no readable print file"))?;

    let mut playback = parse_gcode_file(playable_path)?;
    playback.id = cand.id;
    playback.title = cand.label;
    playback.resolved_slice_path = cand.slice_path.map(|p| p.to_string_lossy().into_owned());
    playback.resolved_project_path = cand
        .project_path
        .map(|p| p.to_string_lossy().into_owned());
    Ok(playback)
}

fn strip_print_ext(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".gcode.3mf") {
        &name[..name.len() - ".gcode.3mf".len()]
    } else if lower.ends_with(".gcode") {
        &name[..name.len() - ".gcode".len()]
    } else if lower.ends_with(".3mf") {
        &name[..name.len() - ".3mf".len()]
    } else {
        name
    }
}

fn slugify(stem: &str) -> String {
    let mut out = String::with_capacity(stem.len());
    let mut prev_dash = false;
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "plate".to_string()
    } else {
        out
    }
}

fn humanize_stem(stem: &str) -> String {
    stem.replace(['_', '-'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_filament_grams_without_confusing_spool_kg_or_grade_numbers() {
        assert_eq!(
            parse_filament_grams("Polymaker Fiberon PET-GF15, black (~1,218 g — 3 kg spool)"),
            Some(1218.0)
        );
        assert_eq!(
            parse_filament_grams("Polymaker Fiberon PET-GF15, black (~775 g including Coupon 8 brim)"),
            Some(775.0)
        );
        assert_eq!(parse_filament_grams("~989 g"), Some(989.0));
        assert_eq!(parse_filament_grams("TPU 90A (~11.8 g)"), Some(11.8));
        assert_eq!(parse_filament_grams("Polymaker Fiberon PET-GF15, black"), None);
        assert_eq!(parse_filament_grams("15% gyroid · 3 kg spool"), None);
    }

    #[test]
    fn resolves_generic_project_folder_with_sibling_3mf_pairing() {
        let dir = std::env::temp_dir().join(format!(
            "bomcad_print_generic_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("parts")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();

        std::fs::write(
            dir.join("parts/bracket.gcode"),
            "; total estimated time: 1h 5m\n; total layer number: 12\n; total filament weight [g] : 24.5\nG90\nM83\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; FEATURE: Outer wall\nG0 X100 Y100 Z0.2 F6000\nG1 X130 Y100 E1.2 F2400\n",
        )
        .unwrap();
        // Should be ignored inside `.git`
        std::fs::write(dir.join(".git/ignored.gcode"), "G1 X10 Y10 E1.0\n").unwrap();

        let plates = discover_plates(&dir);
        assert_eq!(plates.len(), 1);
        assert_eq!(plates[0].id, "bracket");
        assert_eq!(plates[0].layers, 12);
        assert!((plates[0].estimated_seconds - 3900.0).abs() < 1e-2);
        assert_eq!(plates[0].filament_grams, Some(24.5));

        let pb = load_playback_for_id(&dir, "bracket").unwrap();
        assert_eq!(pb.roads.len(), 1);
        assert!((pb.total_seconds - 3900.0).abs() < 1e-2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_structured_project_priority_ladder_ignoring_stale_download() {
        let dir = std::env::temp_dir().join(format!(
            "bomcad_print_structured_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("hardware/printed-parts/enclosure/trial-preparation"))
            .unwrap();
        std::fs::create_dir_all(dir.join("hardware/printed-parts/ready")).unwrap();
        std::fs::create_dir_all(dir.join("print-playbacks")).unwrap();
        std::fs::create_dir_all(dir.join("web/public/parts/plates")).unwrap();

        // Create real targets on disk for priorities 1, 2, 3, 4 (and none for 5 -> archive URL)
        std::fs::write(dir.join("hardware/printed-parts/p1-project.3mf"), b"PK").unwrap();
        std::fs::write(dir.join("hardware/printed-parts/ready/p2-sib.3mf"), b"PK").unwrap();
        std::fs::write(dir.join("hardware/printed-parts/p3-slice.gcode.3mf"), b"PK").unwrap();
        std::fs::write(dir.join("hardware/printed-parts/p4-part.stl"), b"solid").unwrap();
        std::fs::write(dir.join("web/public/parts/plates/plate-1.webp"), b"RIFF").unwrap();

        std::fs::write(
            dir.join("hardware/printed-parts/plates.json"),
            r#"[
              {"id":"plate-1","label":"P1","material":"M-1","filament":"PET-GF","thumbnail":"/parts/plates/plate-1.webp","download":"/stale/wrong.3mf"},
              {"id":"plate-2","label":"P2","material":"M-2","filament":"PET-GF","download":"/stale/wrong.3mf"},
              {"id":"plate-3","label":"P3","material":"M-3","filament":"PET-GF","download":"/stale/wrong.3mf"},
              {"id":"plate-4","label":"P4","material":"M-4","filament":"PET-GF","download":"/stale/wrong.3mf"},
              {"id":"plate-5","label":"P5","material":"M-5","filament":"PET-GF","download":"/stale/wrong.3mf"}
            ]"#,
        )
        .unwrap();

        std::fs::write(
            dir.join("print-playbacks/catalog.json"),
            r#"{
              "M-1":{"title":"P1","sha256":"","project_sha256":"sha-p1","layers":100,"process":{"Material":"PET-GF15 (~989 g)"}},
              "M-2":{"title":"P2","sha256":"","slice":"hardware/printed-parts/missing/p2-sib.gcode.3mf","layers":50},
              "M-3":{"title":"P3","sha256":"","slice":"hardware/printed-parts/p3-slice.gcode.3mf","layers":40},
              "M-4":{"title":"P4","sha256":"","recipe_target":"target-4","layers":30},
              "M-5":{"title":"P5","sha256":"","project_sha256":"sha-p5-only","layers":20}
            }"#,
        )
        .unwrap();

        std::fs::write(
            dir.join("hardware/print-archive.json"),
            r#"{
              "blobs":{
                "blob1":{"archive":"p1.zip","sha256":"sha-p1"},
                "blob5":{"archive":"p5-release.zip","sha256":"sha-p5-only"}
              },
              "checkout":{
                "hardware/printed-parts/p1-project.3mf":"blob1"
              }
            }"#,
        )
        .unwrap();

        std::fs::write(
            dir.join("hardware/printed-parts/enclosure/trial-preparation/pieces.json"),
            r#"{"pieces":{"target-4":{"parts":[{"stl":"hardware/printed-parts/p4-part.stl"}]}}}"#,
        )
        .unwrap();

        let plates = discover_plates(&dir);
        assert_eq!(plates.len(), 5);

        assert_eq!(plates[0].resolved_open_kind.as_deref(), Some("project_3mf"));
        assert!(plates[0].resolved_open_path.as_deref().unwrap().ends_with("p1-project.3mf"));
        assert_eq!(plates[0].filament_grams, Some(989.0));
        assert!(plates[0].thumbnail_path.as_deref().unwrap().ends_with("plate-1.webp"));

        assert_eq!(plates[1].resolved_open_kind.as_deref(), Some("project_3mf"));
        assert!(plates[1].resolved_open_path.as_deref().unwrap().ends_with("p2-sib.3mf"));

        assert_eq!(plates[2].resolved_open_kind.as_deref(), Some("slice_gcode_3mf"));
        assert!(plates[2].resolved_open_path.as_deref().unwrap().ends_with("p3-slice.gcode.3mf"));

        assert_eq!(plates[3].resolved_open_kind.as_deref(), Some("stl"));
        assert!(plates[3].resolved_open_path.as_deref().unwrap().ends_with("p4-part.stl"));

        assert_eq!(plates[4].resolved_open_kind.as_deref(), Some("archive"));
        assert_eq!(
            plates[4].resolved_open_path.as_deref(),
            Some("https://github.com/derekbreden/homesodamachine/releases/download/print-projects/p5-release.zip")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
