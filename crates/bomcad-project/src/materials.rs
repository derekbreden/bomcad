use crate::types::{
    AssemblyEntry, ComponentGroupRef, MaterialBomItem, MaterialDocRef, MaterialItem,
    MaterialModelRef, MaterialPlacementRef, MaterialRelationRef, ModelSummary, WhereUsedRef,
};
use anyhow::{Context, Result};
use bomcad_mesh::types::body_name_of;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use walkdir::WalkDir;

pub const DEFAULT_FINISHES: [&str; 2] = ["black", "white"];

/// Optional `bomcad.toml` project manifest for standalone hardware repositories.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct BomcadToml {
    #[serde(default)]
    pub project: BomcadProjectMeta,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct BomcadProjectMeta {
    pub name: Option<String>,
    pub default_model: Option<String>,
    pub sale_price_usd: Option<f64>,
    pub investment_scenario_usd: Option<f64>,
    pub labor_rate_per_hour: Option<f64>,
}

/// Raw `materials.json` material record before UI enrichment.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RawMaterial {
    pub id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, alias = "shortName")]
    pub short_name: Option<String>,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub manufacturer_number: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub models: Vec<MaterialModelRef>,
    #[serde(default)]
    pub documents: Vec<MaterialDocRef>,
    #[serde(default)]
    pub contexts: Vec<MaterialContextRef>,
    #[serde(default)]
    pub bom: Option<RawMaterialBom>,
    #[serde(default)]
    pub relations: Vec<MaterialRelationRef>,
    #[serde(default)]
    pub pcb: Option<String>,
}

fn default_kind() -> String {
    "manufactured".to_string()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MaterialContextRef {
    pub material: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawMaterialBom {
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub items: Vec<MaterialBomItem>,
    #[serde(default)]
    pub imports: Option<serde_json::Value>,
}

/// Parsed & import-expanded material catalog.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct MaterialCatalog {
    #[serde(default)]
    pub schema: u32,
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub cost_root: Option<String>,
    #[serde(default)]
    pub materials: Vec<RawMaterial>,
    #[serde(skip)]
    pub by_id: HashMap<String, usize>,
    #[serde(skip)]
    pub is_generic: bool,
}

impl MaterialCatalog {
    pub fn rebuild_index(&mut self) {
        self.by_id.clear();
        for (i, m) in self.materials.iter().enumerate() {
            self.by_id.insert(m.id.clone(), i);
        }
    }

    pub fn get(&self, id: &str) -> Option<&RawMaterial> {
        self.by_id.get(id).and_then(|&i| self.materials.get(i))
    }

    pub fn contains(&self, id: &str) -> bool {
        self.by_id.contains_key(id)
    }

    pub fn root_id(&self) -> Option<&str> {
        self.cost_root
            .as_deref()
            .or_else(|| self.roots.first().map(|s| s.as_str()))
            .or_else(|| self.materials.first().map(|m| m.id.as_str()))
    }
}

/// Returns the BOM items of `material` active under `options` (e.g. `finish = "black"`).
pub fn bom_items<'a>(
    material: Option<&'a RawMaterial>,
    options: &BTreeMap<String, String>,
) -> Vec<&'a MaterialBomItem> {
    let Some(mat) = material else {
        return Vec::new();
    };
    let Some(bom) = &mat.bom else {
        return Vec::new();
    };
    bom.items
        .iter()
        .filter(|item| match &item.when {
            None => true,
            Some(when) => when
                .iter()
                .all(|(k, v)| options.get(k).map(|ov| ov == v).unwrap_or(true)),
        })
        .collect()
}

/// One row of an exploded multi-level BOM tree.
#[derive(Debug, Clone)]
pub struct ExplodedRow {
    pub material_id: String,
    pub item: MaterialBomItem,
    pub path: Vec<MaterialBomItem>,
    pub depth: usize,
    pub quantity: Option<f64>,
}

/// Recursively explodes `root_id`'s BOM tree, multiplying quantities down every level.
pub fn explode_bom(
    catalog: &MaterialCatalog,
    root_id: &str,
    options: &BTreeMap<String, String>,
) -> Vec<ExplodedRow> {
    let mut rows = Vec::new();
    fn visit(
        catalog: &MaterialCatalog,
        parent: &str,
        path: &[MaterialBomItem],
        quantity: Option<f64>,
        seen: &mut HashSet<String>,
        options: &BTreeMap<String, String>,
        rows: &mut Vec<ExplodedRow>,
    ) {
        if !seen.insert(parent.to_string()) {
            return;
        }
        for item in bom_items(catalog.get(parent), options) {
            if !catalog.contains(&item.material) {
                continue;
            }
            let mut row_path = path.to_vec();
            row_path.push(item.clone());
            let total = match (quantity, item.quantity) {
                (Some(q), Some(iq)) => Some(q * iq),
                _ => None,
            };
            rows.push(ExplodedRow {
                material_id: item.material.clone(),
                item: item.clone(),
                path: row_path.clone(),
                depth: path.len(),
                quantity: total,
            });
            visit(
                catalog,
                &item.material,
                &row_path,
                total,
                seen,
                options,
                rows,
            );
        }
        seen.remove(parent);
    }
    let mut seen = HashSet::new();
    visit(catalog, root_id, &[], Some(1.0), &mut seen, options, &mut rows);
    rows
}

/// Computes every ancestor assembly using `id`, with multiplied quantities and paths.
pub fn where_used(
    catalog: &MaterialCatalog,
    id: &str,
    options: &BTreeMap<String, String>,
) -> Vec<WhereUsedRef> {
    let mut parents: HashMap<&str, Vec<(&RawMaterial, &MaterialBomItem)>> = HashMap::new();
    for parent in &catalog.materials {
        for item in bom_items(Some(parent), options) {
            parents
                .entry(item.material.as_str())
                .or_default()
                .push((parent, item));
        }
    }
    let mut result = Vec::new();
    fn climb(
        child: &str,
        path: &[String],
        quantity: Option<f64>,
        seen: &mut HashSet<String>,
        parents: &HashMap<&str, Vec<(&RawMaterial, &MaterialBomItem)>>,
        result: &mut Vec<WhereUsedRef>,
    ) {
        let Some(plist) = parents.get(child) else {
            return;
        };
        for (parent, item) in plist {
            if seen.contains(&parent.id) {
                continue;
            }
            let mut ids = Vec::with_capacity(path.len() + 1);
            ids.push(parent.id.clone());
            ids.extend_from_slice(path);
            let total = match (quantity, item.quantity) {
                (Some(q), Some(iq)) => Some(q * iq),
                _ => None,
            };
            result.push(WhereUsedRef {
                material_id: parent.id.clone(),
                description: parent.description.clone(),
                path: ids.clone(),
                quantity: total,
                unit: item.unit.clone(),
                direct: path.len() == 1,
            });
            seen.insert(parent.id.clone());
            climb(&parent.id, &ids, total, seen, parents, result);
            seen.remove(&parent.id);
        }
    }
    let mut seen = HashSet::new();
    seen.insert(id.to_string());
    climb(id, &[id.to_string()], Some(1.0), &mut seen, &parents, &mut result);
    result
}

/// Total pieces of each material in one unit of `root_id`, optionally applying a variant swap.
pub fn unit_quantities(
    catalog: &MaterialCatalog,
    root_id: &str,
    options: &BTreeMap<String, String>,
    swap: Option<&HashMap<String, String>>,
) -> BTreeMap<String, f64> {
    let mut totals = BTreeMap::new();
    totals.insert(root_id.to_string(), 1.0);
    fn visit(
        catalog: &MaterialCatalog,
        id: &str,
        quantity: f64,
        seen: &mut HashSet<String>,
        options: &BTreeMap<String, String>,
        swap: Option<&HashMap<String, String>>,
        totals: &mut BTreeMap<String, f64>,
    ) {
        if !seen.insert(id.to_string()) {
            return;
        }
        for item in bom_items(catalog.get(id), options) {
            let Some(iq) = item.quantity else {
                continue;
            };
            if !iq.is_finite() {
                continue;
            }
            let child = swap
                .and_then(|s| s.get(&item.material))
                .map(|s| s.as_str())
                .unwrap_or(item.material.as_str());
            let pieces = quantity * iq;
            *totals.entry(child.to_string()).or_insert(0.0) += pieces;
            visit(catalog, child, pieces, seen, options, swap, totals);
        }
        seen.remove(id);
    }
    let mut seen = HashSet::new();
    visit(catalog, root_id, 1.0, &mut seen, options, swap, &mut totals);
    totals
}

#[derive(Debug, Clone)]
pub struct MaterialConfiguration {
    pub options: BTreeMap<String, String>,
    pub swap: Option<HashMap<String, String>>,
    pub quantities: BTreeMap<String, f64>,
}

/// Default build first (`black`), then other finishes (`white`), then variant swaps for any part in base.
pub fn material_configurations(
    catalog: &MaterialCatalog,
    root_id: &str,
) -> Vec<MaterialConfiguration> {
    let mut base_opts = BTreeMap::new();
    base_opts.insert("finish".to_string(), DEFAULT_FINISHES[0].to_string());
    let base_qty = unit_quantities(catalog, root_id, &base_opts, None);

    let mut configs = Vec::new();
    configs.push(MaterialConfiguration {
        options: base_opts.clone(),
        swap: None,
        quantities: base_qty.clone(),
    });

    for &finish in &DEFAULT_FINISHES[1..] {
        let mut opts = BTreeMap::new();
        opts.insert("finish".to_string(), finish.to_string());
        let qty = unit_quantities(catalog, root_id, &opts, None);
        configs.push(MaterialConfiguration {
            options: opts,
            swap: None,
            quantities: qty,
        });
    }

    for mat in &catalog.materials {
        if !base_qty.contains_key(&mat.id) {
            continue;
        }
        for rel in &mat.relations {
            if rel.kind == "variant" && !base_qty.contains_key(&rel.material) {
                let mut swap = HashMap::new();
                swap.insert(mat.id.clone(), rel.material.clone());
                let qty = unit_quantities(catalog, root_id, &base_opts, Some(&swap));
                configs.push(MaterialConfiguration {
                    options: base_opts.clone(),
                    swap: Some(swap),
                    quantities: qty,
                });
            }
        }
    }
    configs
}

/// Matches a CAD solid name against a BOM body binding prefix (stripping trailing `/<digits>`).
pub fn matches_body(name: &str, binding: &str) -> bool {
    let body = body_name_of(name);
    body == binding
        || (body.len() > binding.len()
            && body.starts_with(binding)
            && body.as_bytes()[binding.len()] == b'/')
}

/// Collects all resolved CAD body bindings for a BOM occurrence path, honoring `../` ancestor climbing.
pub fn occurrence_bindings(
    catalog: &MaterialCatalog,
    path: &[MaterialBomItem],
    options: &BTreeMap<String, String>,
) -> HashSet<String> {
    let mut bindings = HashSet::new();
    fn collect(
        catalog: &MaterialCatalog,
        item: &MaterialBomItem,
        frames: &[String],
        seen: &mut HashSet<String>,
        options: &BTreeMap<String, String>,
        bindings: &mut HashSet<String>,
    ) {
        let iter_names = item
            .bodies
            .iter()
            .chain(item.placements.iter().flat_map(|p| p.bodies.iter()));
        for name in iter_names {
            let mut rest = name.as_str();
            let mut up = 0usize;
            while let Some(stripped) = rest.strip_prefix("../") {
                up += 1;
                rest = stripped;
            }
            if up <= frames.len() {
                let prefix: String = frames[..frames.len() - up]
                    .iter()
                    .map(|s| s.as_str())
                    .collect();
                bindings.insert(format!("{prefix}{rest}"));
            }
        }
        if !seen.insert(item.material.clone()) {
            return;
        }
        let mut next_frames = frames.to_vec();
        next_frames.push(item.prefix.clone().unwrap_or_default());
        for child in bom_items(catalog.get(&item.material), options) {
            collect(catalog, child, &next_frames, seen, options, bindings);
        }
        seen.remove(&item.material);
    }

    if let Some((last, init)) = path.split_last() {
        let frames: Vec<String> = init
            .iter()
            .map(|it| it.prefix.clone().unwrap_or_default())
            .collect();
        let mut seen = HashSet::new();
        collect(catalog, last, &frames, &mut seen, options, &mut bindings);
    }
    bindings
}

/// Precomputed binding index for fast 3D solid -> BOM material resolution.
#[derive(Debug, Clone, Default)]
pub struct ModelBindingIndex {
    /// binding string -> (material_id, depth, traversal_order)
    pub hits: HashMap<String, (String, usize, usize)>,
    /// sub-assembly prefix branch -> material_id
    pub branches: HashMap<String, String>,
    pub has_children: bool,
}

pub fn build_model_bindings(
    catalog: &MaterialCatalog,
    root_id: &str,
    options: &BTreeMap<String, String>,
) -> ModelBindingIndex {
    let rows = explode_bom(catalog, root_id, options);
    let mut hits: HashMap<String, (String, usize, usize)> = HashMap::new();
    let mut branches: HashMap<String, String> = HashMap::new();

    for (order, row) in rows.iter().enumerate() {
        for binding in occurrence_bindings(catalog, &row.path, options) {
            let replace = match hits.get(&binding) {
                None => true,
                Some((_, prev_depth, _)) => row.depth > *prev_depth,
            };
            if replace {
                hits.insert(binding, (row.material_id.clone(), row.depth, order));
            }
        }
        if row.item.prefix.is_some() {
            let joined: String = row
                .path
                .iter()
                .map(|it| it.prefix.as_deref().unwrap_or(""))
                .collect();
            let branch = joined.trim_end_matches('/').to_string();
            if !branch.is_empty() {
                branches
                    .entry(branch)
                    .or_insert_with(|| row.material_id.clone());
            }
        }
    }

    ModelBindingIndex {
        hits,
        branches,
        has_children: !rows.is_empty(),
    }
}

/// Resolves a CAD body name inside a model belonging to `root_id` to its most-specific BOM material id.
pub fn resolve_body_material(
    catalog: &MaterialCatalog,
    parent_id: &str,
    bindings: &ModelBindingIndex,
    body_name: &str,
) -> Option<String> {
    if body_name.is_empty() {
        return None;
    }
    let mut best: Option<(&str, usize, usize)> = None;
    let mut cur = body_name_of(body_name);
    loop {
        if let Some((mat_id, depth, order)) = bindings.hits.get(cur) {
            let better = match best {
                None => true,
                Some((_, bd, bo)) => *depth > bd || (*depth == bd && *order < bo),
            };
            if better {
                best = Some((mat_id.as_str(), *depth, *order));
            }
        }
        match cur.rfind('/') {
            Some(pos) => cur = &cur[..pos],
            None => break,
        }
    }
    if let Some((mat_id, _, _)) = best {
        return Some(mat_id.to_string());
    }
    if let Some(branch_mat) = bindings.branches.get(body_name) {
        return Some(branch_mat.clone());
    }
    if let Some(parent) = catalog.get(parent_id) {
        for rel in &parent.relations {
            if rel.bodies.iter().any(|b| matches_body(body_name, b))
                && catalog.contains(&rel.material)
            {
                return Some(rel.material.clone());
            }
        }
        if !bindings.has_children {
            return Some(parent.id.clone());
        }
    }
    None
}

pub fn material_for_file<'a>(catalog: &'a MaterialCatalog, file: &str) -> Option<&'a RawMaterial> {
    let clean = strip_step_component(file);
    catalog.materials.iter().find(|m| {
        m.models
            .iter()
            .any(|model| model.file == clean && !model.context)
    })
}

pub fn own_primary_model<'a>(material: &'a RawMaterial) -> Option<&'a MaterialModelRef> {
    material
        .models
        .iter()
        .find(|m| !m.context && is_3d_model_type(m.model_type.as_deref(), &m.file))
}

fn is_3d_model_type(ty: Option<&str>, file: &str) -> bool {
    match ty {
        None | Some("step") | Some("glb") | Some("gltf") | Some("stl") | Some("obj")
        | Some("3mf") | Some("mesh") => {
            let lower = file.to_ascii_lowercase();
            !lower.ends_with(".dxf")
        }
        _ => false,
    }
}

pub fn strip_step_component(file: &str) -> &str {
    file.split_once('#').map(|(f, _)| f).unwrap_or(file)
}

/// Finds the best 3D model key to inspect a material (own model -> context model -> enclosing assembly).
pub fn model_for_material(
    catalog: &MaterialCatalog,
    id: &str,
    derived_contexts: &HashMap<String, String>,
) -> Option<String> {
    fn visit(
        catalog: &MaterialCatalog,
        id: &str,
        derived: &HashMap<String, String>,
        seen: &mut HashSet<String>,
    ) -> Option<String> {
        if !seen.insert(id.to_string()) {
            return None;
        }
        let mat = catalog.get(id)?;
        if let Some(own) = own_primary_model(mat) {
            return Some(own.file.clone());
        }
        if let Some(any_3d) = mat
            .models
            .iter()
            .find(|m| is_3d_model_type(m.model_type.as_deref(), &m.file))
        {
            return Some(any_3d.file.clone());
        }
        for ctx in &mat.contexts {
            if let Some(m) = visit(catalog, &ctx.material, derived, seen) {
                return Some(m);
            }
        }
        derived.get(id).cloned()
    }
    let mut seen = HashSet::new();
    visit(catalog, id, derived_contexts, &mut seen)
}

/// Computes derived enclosing-assembly context models for materials that have drawn body bindings.
pub fn compute_derived_contexts(
    catalog: &MaterialCatalog,
    options: &BTreeMap<String, String>,
) -> HashMap<String, String> {
    let mut root_order: Vec<String> = Vec::new();
    if let Some(cr) = &catalog.cost_root {
        root_order.push(cr.clone());
    }
    for r in &catalog.roots {
        if !root_order.contains(r) {
            root_order.push(r.clone());
        }
    }
    let root_set: HashSet<&str> = root_order.iter().map(|s| s.as_str()).collect();
    let mut assemblies: Vec<(&str, String)> = Vec::new();

    for r in &root_order {
        if let Some(mat) = catalog.get(r)
            && let Some(model) = own_primary_model(mat)
            && mat.bom.as_ref().is_some_and(|b| !b.items.is_empty())
        {
            assemblies.push((mat.id.as_str(), model.file.clone()));
        }
    }
    for mat in &catalog.materials {
        if root_set.contains(mat.id.as_str()) {
            continue;
        }
        if let Some(model) = own_primary_model(mat)
            && mat.bom.as_ref().is_some_and(|b| !b.items.is_empty())
        {
            assemblies.push((mat.id.as_str(), model.file.clone()));
        }
    }

    let mut derived = HashMap::new();
    for (asm_id, model_file) in assemblies {
        for row in explode_bom(catalog, asm_id, options) {
            if derived.contains_key(&row.material_id) {
                continue;
            }
            if !occurrence_bindings(catalog, &row.path, options).is_empty() {
                derived.insert(row.material_id, model_file.clone());
            }
        }
    }
    derived
}

/// Checks whether a candidate path stays safely inside `base_dir` (no `..` escape).
fn safe_join(base_dir: &Path, rel: &str) -> Option<PathBuf> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return None;
    }
    let mut resolved = PathBuf::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(c) => resolved.push(c),
            Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(base_dir.join(resolved))
}

/// Reads optional `bomcad.toml` at `project_root`.
pub fn read_bomcad_toml(project_root: &Path) -> BomcadToml {
    let p = project_root.join("bomcad.toml");
    let Ok(text) = fs::read_to_string(p) else {
        return BomcadToml::default();
    };
    toml::from_str(&text).unwrap_or_default()
}

/// Locates `hardware_dir` and `ledger_dir` for a given project root.
pub fn detect_layout(project_root: &Path) -> (PathBuf, PathBuf) {
    let hw = project_root.join("hardware");
    if hw.is_dir() {
        let ledger = hw.join("ledger");
        if ledger.is_dir() {
            return (hw, ledger);
        }
        return (hw.clone(), hw);
    }
    let ledger = project_root.join("ledger");
    if ledger.is_dir() {
        return (project_root.to_path_buf(), ledger);
    }
    (project_root.to_path_buf(), project_root.to_path_buf())
}

const KNOWN_PCB_MATERIALS: [(&str, &str); 3] = [
    ("HSM-0048", "pcb/pcba/pcba.tsx"),
    ("HSM-0588", "pcb/reed-stick/reed-stick.tsx"),
    ("HSM-0589", "pcb/leak-stick/leak-stick.tsx"),
];

/// Loads `materials.json` (with `bom.imports` expansion), or auto-discovers a generic hardware folder.
pub fn load_material_catalog(
    project_root: &Path,
    hardware_dir: &Path,
    ledger_dir: &Path,
) -> Result<(MaterialCatalog, Vec<ModelSummary>)> {
    let candidates = [
        ledger_dir.join("materials.json"),
        hardware_dir.join("materials.json"),
        project_root.join("materials.json"),
    ];

    if let Some(mat_path) = candidates.into_iter().find(|p| p.is_file()) {
        let raw_text = fs::read_to_string(&mat_path)
            .with_context(|| format!("reading {}", mat_path.display()))?;
        let mut catalog: MaterialCatalog = serde_json::from_str(&raw_text)
            .with_context(|| format!("parsing {}", mat_path.display()))?;

        // Attach known PCB workspaces + expand `bom.imports`.
        for mat in &mut catalog.materials {
            if mat.pcb.is_none() {
                for (id, board) in KNOWN_PCB_MATERIALS {
                    if mat.id == id && hardware_dir.join(board).is_file() {
                        mat.pcb = Some(board.to_string());
                    }
                }
            }
            expand_bom_imports(hardware_dir, mat);
        }

        catalog.rebuild_index();
        let models = collect_catalog_models(project_root, hardware_dir, &catalog);
        return Ok((catalog, models));
    }

    // Generic hardware folder auto-discovery (no materials.json)
    let toml_cfg = read_bomcad_toml(project_root);
    let (catalog, models) = discover_generic_folder(project_root, hardware_dir, &toml_cfg);
    Ok((catalog, models))
}

fn expand_bom_imports(hardware_dir: &Path, mat: &mut RawMaterial) {
    let Some(bom) = mat.bom.as_mut() else {
        return;
    };
    let Some(imports) = bom.imports.take() else {
        return;
    };
    let Some(source_rel) = imports.get("source").and_then(|v| v.as_str()) else {
        return;
    };
    let Some(source_path) = safe_join(hardware_dir, source_rel) else {
        return;
    };
    let Ok(source_text) = fs::read_to_string(&source_path) else {
        return;
    };
    let Ok(source_json) = serde_json::from_str::<serde_json::Value>(&source_text) else {
        return;
    };

    for group in ["parts", "hardware"] {
        let Some(src_list) = source_json.get(group).and_then(|v| v.as_array()) else {
            continue;
        };
        let Some(group_map) = imports.get(group).and_then(|v| v.as_object()) else {
            continue;
        };
        for part in src_list {
            let Some(part_name) = part.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(mapping) = group_map.get(part_name).and_then(|v| v.as_object()) else {
                continue;
            };
            let Some(target_mat) = mapping.get("material").and_then(|v| v.as_str()) else {
                continue;
            };
            let qty = part.get("quantity").and_then(|v| v.as_f64());
            let role = part.get("role").and_then(|v| v.as_str()).map(String::from);
            let bodies: Vec<String> = mapping
                .get("bodies")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let placements: Vec<MaterialPlacementRef> = mapping
                .get("placements")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let prefix = mapping
                .get("prefix")
                .and_then(|v| v.as_str())
                .map(String::from);
            let when: Option<BTreeMap<String, String>> = mapping
                .get("when")
                .and_then(|v| serde_json::from_value(v.clone()).ok());

            if let Some(relationship) = mapping.get("relationship").and_then(|v| v.as_str()) {
                mat.relations.push(MaterialRelationRef {
                    material: target_mat.to_string(),
                    kind: relationship.to_string(),
                    bodies,
                    note: role,
                });
            } else {
                bom.items.push(MaterialBomItem {
                    material: target_mat.to_string(),
                    quantity: qty,
                    unit: Some("ea".to_string()),
                    prefix,
                    bodies,
                    placements,
                    when,
                    note: role,
                    source: Some(source_rel.to_string()),
                });
            }
        }
    }
}

fn collect_catalog_models(
    project_root: &Path,
    hardware_dir: &Path,
    catalog: &MaterialCatalog,
) -> Vec<ModelSummary> {
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for mat in &catalog.materials {
        for m in &mat.models {
            if !is_3d_model_type(m.model_type.as_deref(), &m.file) {
                continue;
            }
            let key = strip_step_component(&m.file).to_string();
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Some(abs) = resolve_model_disk_path(project_root, hardware_dir, &key) {
                let format = model_format_of(&abs);
                models.push(ModelSummary {
                    key: key.clone(),
                    name: mat.description.clone(),
                    path: abs.to_string_lossy().to_string(),
                    format,
                    material_id: if m.context {
                        None
                    } else {
                        Some(mat.id.clone())
                    },
                });
            }
        }
    }
    models
}

/// Resolves a model key (such as `manifold-layout/enclosure-assembly.step`) to a loadable file on disk,
/// preferring `.step.mesh` companion meshes when present.
pub fn resolve_model_disk_path(
    project_root: &Path,
    hardware_dir: &Path,
    model_key: &str,
) -> Option<PathBuf> {
    let key = strip_step_component(model_key);
    let key_path = Path::new(key);
    if key_path.is_absolute() {
        if key_path.is_file() {
            return Some(key_path.to_path_buf());
        }
        return None;
    }

    let bases = [hardware_dir, project_root];
    let lower = key.to_ascii_lowercase();
    let is_step = lower.ends_with(".step") || lower.ends_with(".stp");

    for base in bases {
        if is_step {
            let mesh_rel = format!("{key}.mesh");
            if let Some(p) = safe_join(base, &mesh_rel)
                && p.is_file()
            {
                return Some(p);
            }
        }
        if let Some(p) = safe_join(base, key)
            && p.is_file()
        {
            return Some(p);
        }
    }
    None
}

pub fn model_format_of(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".step.mesh") || name.ends_with(".stp.mesh") {
        "step.mesh".to_string()
    } else if name.ends_with(".glb") {
        "glb".to_string()
    } else if name.ends_with(".gltf") {
        "gltf".to_string()
    } else if name.ends_with(".stl") {
        "stl".to_string()
    } else if name.ends_with(".obj") {
        "obj".to_string()
    } else if name.ends_with(".3mf") {
        "3mf".to_string()
    } else if name.ends_with(".step") || name.ends_with(".stp") {
        "step".to_string()
    } else {
        "mesh".to_string()
    }
}

fn is_supported_3d_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".step.mesh")
        || lower.ends_with(".stp.mesh")
        || lower.ends_with(".glb")
        || lower.ends_with(".gltf")
        || lower.ends_with(".stl")
        || lower.ends_with(".obj")
        || lower.ends_with(".3mf")
        || lower.ends_with(".step")
        || lower.ends_with(".stp")
}

fn should_skip_dir(entry_name: &str, dir_path: &Path) -> bool {
    if entry_name.starts_with('.')
        || matches!(
            entry_name,
            "node_modules" | "target" | "__pycache__" | "dist" | "build" | ".git"
        )
    {
        return true;
    }
    dir_path.join(".retired").is_file()
}

fn humanize_stem(stem: &str) -> String {
    stem.replace(['_', '-'], " ")
        .split_whitespace()
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Auto-discovers 3D CAD/mesh files in any generic hardware folder without `materials.json`.
fn discover_generic_folder(
    project_root: &Path,
    hardware_dir: &Path,
    toml_cfg: &BomcadToml,
) -> (MaterialCatalog, Vec<ModelSummary>) {
    let project_name = toml_cfg
        .project
        .name
        .clone()
        .or_else(|| {
            project_root
                .file_name()
                .and_then(|s| s.to_str())
                .map(humanize_stem)
        })
        .unwrap_or_else(|| "Hardware Project".to_string());

    let mut discovered: Vec<(String, PathBuf, String)> = Vec::new();
    let mut seen_logical: HashSet<String> = HashSet::new();

    let walker = WalkDir::new(hardware_dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            if e.file_type().is_dir() {
                let name = e.file_name().to_str().unwrap_or("");
                return !should_skip_dir(name, e.path());
            }
            true
        });

    let mut raw_files: Vec<PathBuf> = Vec::new();
    for entry in walker.flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_str().unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if is_supported_3d_file(name) {
            raw_files.push(entry.into_path());
        }
    }
    // Sort so `.step.mesh` is visited before `.step` (and deterministic order overall).
    raw_files.sort();

    for abs in raw_files {
        let Ok(rel) = abs.strip_prefix(hardware_dir) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let lower = rel_str.to_ascii_lowercase();
        // Skip bambu sliced `.gcode.3mf` from 3D models (handled by bomcad-print).
        if lower.ends_with(".gcode.3mf") {
            continue;
        }
        let logical = if let Some(s) = rel_str.strip_suffix(".mesh") {
            s.to_string()
        } else {
            rel_str.clone()
        };
        if !seen_logical.insert(logical.clone()) {
            continue;
        }
        let fmt = model_format_of(&abs);
        discovered.push((logical, abs, fmt));
    }

    let mut catalog = MaterialCatalog {
        schema: 1,
        roots: vec!["PRT-0001".to_string()],
        cost_root: Some("PRT-0001".to_string()),
        materials: Vec::new(),
        by_id: HashMap::new(),
        is_generic: true,
    };

    let mut models = Vec::new();
    let mut root_children = Vec::new();

    // Choose default/primary assembly model if specified or largest/first assembly-like file.
    let default_model_key = toml_cfg
        .project
        .default_model
        .clone()
        .filter(|k| discovered.iter().any(|(l, _, _)| l == k))
        .or_else(|| {
            discovered
                .iter()
                .find(|(l, _, _)| {
                    let low = l.to_ascii_lowercase();
                    low.contains("assembly") || low.contains("full") || low.contains("main")
                })
                .map(|(l, _, _)| l.clone())
        })
        .or_else(|| discovered.first().map(|(l, _, _)| l.clone()));

    let mut root_models = Vec::new();
    if let Some(ref def_key) = default_model_key {
        root_models.push(MaterialModelRef {
            file: def_key.clone(),
            model_type: None,
            context: false,
            component_groups: Vec::<ComponentGroupRef>::new(),
        });
    }

    let mut next_num = 2u32;
    for (logical, abs, fmt) in &discovered {
        let stem = Path::new(logical)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(logical);
        let label = humanize_stem(stem);

        if default_model_key.as_deref() == Some(logical.as_str()) {
            models.push(ModelSummary {
                key: logical.clone(),
                name: project_name.clone(),
                path: abs.to_string_lossy().to_string(),
                format: fmt.clone(),
                material_id: Some("PRT-0001".to_string()),
            });
            continue;
        }

        let id = format!("PRT-{next_num:04}");
        next_num += 1;
        root_children.push(MaterialBomItem {
            material: id.clone(),
            quantity: Some(1.0),
            unit: Some("ea".to_string()),
            prefix: None,
            bodies: Vec::new(),
            placements: Vec::new(),
            when: None,
            note: None,
            source: Some("auto-discovered".to_string()),
        });
        catalog.materials.push(RawMaterial {
            id: id.clone(),
            description: label.clone(),
            short_name: Some(label.clone()),
            kind: "manufactured".to_string(),
            manufacturer_number: None,
            aliases: vec![logical.clone()],
            models: vec![MaterialModelRef {
                file: logical.clone(),
                model_type: None,
                context: false,
                component_groups: Vec::new(),
            }],
            documents: Vec::new(),
            contexts: Vec::new(),
            bom: None,
            relations: Vec::new(),
            pcb: None,
        });
        models.push(ModelSummary {
            key: logical.clone(),
            name: label,
            path: abs.to_string_lossy().to_string(),
            format: fmt.clone(),
            material_id: Some(id),
        });
    }

    // Insert root assembly at index 0.
    catalog.materials.insert(
        0,
        RawMaterial {
            id: "PRT-0001".to_string(),
            description: project_name,
            short_name: None,
            kind: "assembly".to_string(),
            manufacturer_number: None,
            aliases: Vec::new(),
            models: root_models,
            documents: Vec::new(),
            contexts: Vec::new(),
            bom: Some(RawMaterialBom {
                scope: Some("Auto-discovered hardware assembly".to_string()),
                source: None,
                items: root_children,
                imports: None,
            }),
            relations: Vec::new(),
            pcb: None,
        },
    );

    catalog.rebuild_index();
    (catalog, models)
}

/// Locates an existing thumbnail image on disk for a material ID.
pub fn find_material_thumbnail(
    project_root: &Path,
    hardware_dir: &Path,
    material_id: &str,
) -> Option<String> {
    let candidates = [
        project_root
            .join("web/public/parts-thumbnails")
            .join(format!("{material_id}.webp")),
        project_root
            .join("web/public/parts-thumbnails")
            .join(format!("{material_id}.png")),
        project_root
            .join("thumbnails")
            .join(format!("{material_id}.png")),
        project_root
            .join("thumbnails")
            .join(format!("{material_id}.webp")),
        hardware_dir
            .join("thumbnails")
            .join(format!("{material_id}.png")),
    ];
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().to_string())
}

/// Classifies a material into its UI acquisition group.
pub fn classify_acquisition_group(
    mat: &RawMaterial,
    provider: Option<&str>,
    has_print: bool,
) -> String {
    if mat.kind == "assembly" {
        return "assembly".to_string();
    }
    if mat.kind == "tooling" || mat.kind == "equipment" {
        return "tooling".to_string();
    }
    if has_print
        || mat
            .models
            .iter()
            .any(|m| m.file.contains("printed-parts/") && !m.context)
    {
        return "print_plate".to_string();
    }
    if provider.is_some()
        || mat
            .models
            .iter()
            .any(|m| m.file.contains("cut-parts/") && !m.context)
    {
        return "made_to_order".to_string();
    }
    if mat.kind == "purchased" {
        return "off_the_shelf".to_string();
    }
    if mat.kind == "manufactured" {
        return "made_to_order".to_string();
    }
    "other".to_string()
}

/// Builds the top-level assemblies list for `PartsResponse`.
pub fn build_assemblies_list(
    catalog: &MaterialCatalog,
    project_root: &Path,
    hardware_dir: &Path,
) -> Vec<AssemblyEntry> {
    // Recognize homesodamachine's published assembly hierarchy when present.
    if catalog.contains("HSM-0001") && catalog.contains("HSM-0002") {
        let mut entries = Vec::new();
        let cold_core = material_for_file(catalog, "cold-core-layout/cold-core-assembly.step");
        let core_children = if let Some(cc) = cold_core {
            vec![AssemblyEntry {
                id: "cold-core-assembly".to_string(),
                label: cc.description.clone(),
                model_key: "cold-core-layout/cold-core-assembly.step".to_string(),
                material_id: Some(cc.id.clone()),
                note: "Carbonator, evaporator coil, flavor reservoirs, and internal cold-core stack."
                    .to_string(),
                thumbnail_path: find_material_thumbnail(project_root, hardware_dir, &cc.id),
                children: Vec::new(),
            }]
        } else {
            Vec::new()
        };
        entries.push(AssemblyEntry {
            id: "enclosure-assembly".to_string(),
            label: "Soda machine".to_string(),
            model_key: "manifold-layout/enclosure-assembly.step".to_string(),
            material_id: Some("HSM-0001".to_string()),
            note: "Complete appliance enclosure, compressor bay, cold core, and flavor manifold."
                .to_string(),
            thumbnail_path: find_material_thumbnail(project_root, hardware_dir, "HSM-0001"),
            children: core_children,
        });
        entries.push(AssemblyEntry {
            id: "faucet-assembly".to_string(),
            label: "Faucet and umbilical".to_string(),
            model_key: "faucet-layout/faucet-assembly.step".to_string(),
            material_id: Some("HSM-0002".to_string()),
            note: "Counter-mounted dispensing faucet, display tip, and umbilical bundle.".to_string(),
            thumbnail_path: find_material_thumbnail(project_root, hardware_dir, "HSM-0002"),
            children: Vec::new(),
        });
        return entries;
    }

    // Generic / Sample assemblies: every assembly-kind material with its own 3D model.
    let mut entries = Vec::new();
    for mat in &catalog.materials {
        if mat.kind != "assembly" {
            continue;
        }
        if let Some(model) = own_primary_model(mat) {
            entries.push(AssemblyEntry {
                id: mat.id.to_ascii_lowercase(),
                label: mat.description.clone(),
                model_key: model.file.clone(),
                material_id: Some(mat.id.clone()),
                note: mat
                    .bom
                    .as_ref()
                    .and_then(|b| b.scope.clone())
                    .unwrap_or_default(),
                thumbnail_path: find_material_thumbnail(project_root, hardware_dir, &mat.id),
                children: Vec::new(),
            });
        }
    }
    entries
}

/// Helper to build a baseline `MaterialItem` before cost/stock/fit/print enrichment.
pub fn base_material_item(
    catalog: &MaterialCatalog,
    mat: &RawMaterial,
    derived_contexts: &HashMap<String, String>,
    options: &BTreeMap<String, String>,
    project_root: &Path,
    hardware_dir: &Path,
) -> MaterialItem {
    let primary_model_key = model_for_material(catalog, &mat.id, derived_contexts);
    let has_drawing = mat.documents.iter().any(|d| {
        d.kind.as_deref() == Some("engineering-drawing")
            || d.path.to_ascii_lowercase().ends_with("-drawing.pdf")
    });
    MaterialItem {
        id: mat.id.clone(),
        description: mat.description.clone(),
        short_name: mat.short_name.clone(),
        kind: mat.kind.clone(),
        manufacturer_number: mat.manufacturer_number.clone(),
        aliases: mat.aliases.clone(),
        acquisition_group: classify_acquisition_group(mat, None, false),
        provider: None,
        models: mat.models.clone(),
        documents: mat.documents.clone(),
        bom_items: mat.bom.as_ref().map(|b| b.items.clone()).unwrap_or_default(),
        relations: mat.relations.clone(),
        where_used: where_used(catalog, &mat.id, options),
        cost: None,
        stock: None,
        thumbnail_path: find_material_thumbnail(project_root, hardware_dir, &mat.id),
        has_print: false,
        has_fit: false,
        has_drawing,
        primary_model_key,
        pcb: mat.pcb.clone(),
    }
}
