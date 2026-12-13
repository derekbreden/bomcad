//! Data-Driven CPQ Product Families (`DynamicProductFamily` & `DynamicFamilyCatalog`).
//!
//! Allows any company/tenant to define configurable product families purely in JSON or
//! `MasterStore` records — characteristics, allowed domains, declarative constraint rules,
//! parametric Super-BOM & Super-Routing formulas, pricing schedules, and optional declarative
//! 3D parametric geometry + CAD clearance pair checks — running seamlessly alongside the
//! built-in `VT-MCR` (VoltTrack Cable Reel) and `HSM-CFG` (HomeSodaMachine Dispenser) families.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use bomcad_erp_core::{CompanyCode, PlantId, Revision};
use bomcad_ops::{WorkCenter, WorkCenterId};
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::catalog::{soda_dispenser_family, volttrack_family};
use crate::error::{ConfiguratorError, ConfiguratorResult};
use crate::geometry::{
    Axis, ConfiguredQuote, ConfiguredQuoteEngine, FitCheckSpec, ParametricBuild,
    ParametricGeometryBuilder, box_solid, cylinder_solid, finalize_scene, hollow_cylinder_solid,
};
use crate::model::{
    CharacteristicDef, ConstraintRule, ExplodedManufacturing, Predicate, PricingSchedule,
    ProductModel, QuantityExpr, SuperBomItem, SuperRoutingOp, TriBool,
};
use crate::solver::{ConfigurationInput, ConfigurationSolver, SolvedConfiguration};

fn default_true() -> bool {
    true
}

fn default_always() -> Predicate {
    Predicate::Always
}

fn default_segments() -> usize {
    24
}

/// Declarative parametric 3D solid primitive evaluated from solved configuration characteristics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum DynamicSolidPrimitive {
    /// Axis-aligned closed box `[min_x, min_y, min_z]..[max_x, max_y, max_z]` in mm.
    Box {
        min: [QuantityExpr; 3],
        max: [QuantityExpr; 3],
    },
    /// Closed cylinder centered at `center` along `axis`.
    Cylinder {
        center: [QuantityExpr; 3],
        axis: Axis,
        radius: QuantityExpr,
        length: QuantityExpr,
        #[serde(default = "default_segments")]
        segments: usize,
    },
    /// Closed annular tube / hollow cylinder centered at `center` along `axis`.
    HollowCylinder {
        center: [QuantityExpr; 3],
        axis: Axis,
        inner_radius: QuantityExpr,
        outer_radius: QuantityExpr,
        length: QuantityExpr,
        #[serde(default = "default_segments")]
        segments: usize,
    },
}

impl DynamicSolidPrimitive {
    fn collect_characteristics(&self, out: &mut BTreeSet<String>) {
        match self {
            Self::Box { min, max } => {
                for expr in min.iter().chain(max.iter()) {
                    expr.collect_characteristics(out);
                }
            }
            Self::Cylinder {
                center,
                radius,
                length,
                ..
            } => {
                for expr in center {
                    expr.collect_characteristics(out);
                }
                radius.collect_characteristics(out);
                length.collect_characteristics(out);
            }
            Self::HollowCylinder {
                center,
                inner_radius,
                outer_radius,
                length,
                ..
            } => {
                for expr in center {
                    expr.collect_characteristics(out);
                }
                inner_radius.collect_characteristics(out);
                outer_radius.collect_characteristics(out);
                length.collect_characteristics(out);
            }
        }
    }

    fn validate_structure(&self, solid_name: &str) -> ConfiguratorResult<()> {
        match self {
            Self::Box { min, max } => {
                for expr in min.iter().chain(max.iter()) {
                    expr.validate_structure()?;
                }
            }
            Self::Cylinder {
                center,
                radius,
                length,
                segments,
                ..
            } => {
                for expr in center {
                    expr.validate_structure()?;
                }
                radius.validate_structure()?;
                length.validate_structure()?;
                if *segments < 8 {
                    return Err(ConfiguratorError::InvalidModel(format!(
                        "dynamic cylinder solid '{solid_name}' requires segments >= 8, got {segments}"
                    )));
                }
            }
            Self::HollowCylinder {
                center,
                inner_radius,
                outer_radius,
                length,
                segments,
                ..
            } => {
                for expr in center {
                    expr.validate_structure()?;
                }
                inner_radius.validate_structure()?;
                outer_radius.validate_structure()?;
                length.validate_structure()?;
                if *segments < 8 {
                    return Err(ConfiguratorError::InvalidModel(format!(
                        "dynamic hollow_cylinder solid '{solid_name}' requires segments >= 8, got {segments}"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// One declarative 3D solid component belonging to a [`DynamicGeometrySpec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DynamicSolidSpec {
    pub name: String,
    #[serde(default = "default_always")]
    pub selection: Predicate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[f64; 3]>,
    pub primitive: DynamicSolidPrimitive,
}

/// Conditional CAD clearance / interference check paired with a [`DynamicGeometrySpec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DynamicClearanceCheck {
    #[serde(default = "default_always")]
    pub when: Predicate,
    #[serde(flatten)]
    pub spec: FitCheckSpec,
}

/// Optional declarative 3D parametric geometry & CAD fit-check specification for a [`DynamicProductFamily`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DynamicGeometrySpec {
    pub solids: Vec<DynamicSolidSpec>,
    #[serde(default)]
    pub clearance_checks: Vec<DynamicClearanceCheck>,
}

/// Tenant-extensible, JSON / `MasterStore`-serializable configurable product family definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicProductFamily {
    pub company: CompanyCode,
    pub family_code: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub plant: PlantId,
    pub revision: Revision,
    #[serde(default = "default_true")]
    pub active: bool,
    pub characteristics: Vec<CharacteristicDef>,
    #[serde(default)]
    pub rules: Vec<ConstraintRule>,
    #[serde(default)]
    pub super_bom: Vec<SuperBomItem>,
    #[serde(default)]
    pub super_routing: Vec<SuperRoutingOp>,
    #[serde(default)]
    pub work_centers: BTreeMap<WorkCenterId, WorkCenter>,
    pub pricing: PricingSchedule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<DynamicGeometrySpec>,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

impl DynamicProductFamily {
    /// Converts this dynamic family definition into a canonical [`ProductModel`] consumed by
    /// [`ConfigurationSolver`] and [`ConfiguredQuoteEngine`].
    pub fn to_product_model(&self) -> ProductModel {
        ProductModel {
            family_code: self.family_code.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            plant: self.plant.clone(),
            revision: self.revision.clone(),
            characteristics: self.characteristics.clone(),
            rules: self.rules.clone(),
            super_bom: self.super_bom.clone(),
            super_routing: self.super_routing.clone(),
            work_centers: self.work_centers.clone(),
            pricing: self.pricing.clone(),
        }
    }

    /// Wraps an existing [`ProductModel`] into a tenant-scoped [`DynamicProductFamily`].
    pub fn from_product_model(
        company: impl Into<CompanyCode>,
        model: ProductModel,
        geometry: Option<DynamicGeometrySpec>,
    ) -> Self {
        Self {
            company: company.into(),
            family_code: model.family_code,
            name: model.name,
            description: model.description,
            plant: model.plant,
            revision: model.revision,
            active: true,
            characteristics: model.characteristics,
            rules: model.rules,
            super_bom: model.super_bom,
            super_routing: model.super_routing,
            work_centers: model.work_centers,
            pricing: model.pricing,
            geometry,
            metadata: BTreeMap::new(),
        }
    }

    /// Validates both the underlying [`ProductModel`] and any optional [`DynamicGeometrySpec`].
    pub fn validate(&self) -> ConfiguratorResult<()> {
        if self.company.as_str().trim().is_empty() {
            return Err(ConfiguratorError::InvalidModel(
                "DynamicProductFamily.company must not be empty".into(),
            ));
        }
        if self.family_code.trim().is_empty() {
            return Err(ConfiguratorError::InvalidModel(
                "DynamicProductFamily.family_code must not be empty".into(),
            ));
        }
        if self.name.trim().is_empty() {
            return Err(ConfiguratorError::InvalidModel(format!(
                "DynamicProductFamily '{}' name must not be empty",
                self.family_code
            )));
        }

        let model = self.to_product_model();
        model.validate_definition()?;

        if let Some(geom) = &self.geometry {
            if geom.solids.is_empty() {
                return Err(ConfiguratorError::InvalidModel(format!(
                    "DynamicProductFamily '{}' geometry.solids cannot be empty when geometry is present",
                    self.family_code
                )));
            }
            let by_name: BTreeMap<&str, &CharacteristicDef> = self
                .characteristics
                .iter()
                .map(|c| (c.name.as_str(), c))
                .collect();

            let mut solid_names = BTreeSet::new();
            for solid in &geom.solids {
                if solid.name.trim().is_empty() {
                    return Err(ConfiguratorError::InvalidModel(format!(
                        "DynamicProductFamily '{}' has a solid with an empty name",
                        self.family_code
                    )));
                }
                if !solid_names.insert(solid.name.as_str()) {
                    return Err(ConfiguratorError::InvalidModel(format!(
                        "DynamicProductFamily '{}' defines duplicate solid '{}'",
                        self.family_code, solid.name
                    )));
                }
                let mut pred_refs = BTreeSet::new();
                solid.selection.collect_characteristics(&mut pred_refs);
                for referenced in pred_refs {
                    if !by_name.contains_key(referenced.as_str()) {
                        return Err(ConfiguratorError::UnknownCharacteristic(
                            referenced,
                            self.family_code.clone(),
                        ));
                    }
                }
                solid.primitive.validate_structure(&solid.name)?;
                let mut expr_refs = BTreeSet::new();
                solid.primitive.collect_characteristics(&mut expr_refs);
                for referenced in expr_refs {
                    let def = by_name.get(referenced.as_str()).ok_or_else(|| {
                        ConfiguratorError::UnknownCharacteristic(
                            referenced.clone(),
                            self.family_code.clone(),
                        )
                    })?;
                    if def.characteristic.numeric_bounds().is_none() {
                        return Err(ConfiguratorError::InvalidModel(format!(
                            "dynamic solid '{}' in '{}' references non-numeric characteristic '{}'",
                            solid.name, self.family_code, referenced
                        )));
                    }
                }
            }

            let mut check_ids = BTreeSet::new();
            for chk in &geom.clearance_checks {
                if chk.spec.id.trim().is_empty() {
                    return Err(ConfiguratorError::InvalidModel(format!(
                        "DynamicProductFamily '{}' has a clearance check with an empty id",
                        self.family_code
                    )));
                }
                if !check_ids.insert(chk.spec.id.as_str()) {
                    return Err(ConfiguratorError::InvalidModel(format!(
                        "DynamicProductFamily '{}' has duplicate clearance check id '{}'",
                        self.family_code, chk.spec.id
                    )));
                }
                let mut pred_refs = BTreeSet::new();
                chk.when.collect_characteristics(&mut pred_refs);
                for referenced in pred_refs {
                    if !by_name.contains_key(referenced.as_str()) {
                        return Err(ConfiguratorError::UnknownCharacteristic(
                            referenced,
                            self.family_code.clone(),
                        ));
                    }
                }
                if chk.spec.side_a.is_empty() || chk.spec.side_b.is_empty() {
                    return Err(ConfiguratorError::InvalidModel(format!(
                        "clearance check '{}' in '{}' must specify non-empty side_a and side_b",
                        chk.spec.id, self.family_code
                    )));
                }
                for s in chk.spec.side_a.iter().chain(chk.spec.side_b.iter()) {
                    if !solid_names.contains(s.as_str()) {
                        return Err(ConfiguratorError::InvalidModel(format!(
                            "clearance check '{}' in '{}' references unknown solid '{s}'",
                            chk.spec.id, self.family_code
                        )));
                    }
                }
            }
        }

        Ok(())
    }

    /// Parses and validates a [`DynamicProductFamily`] from a JSON string.
    pub fn from_json(json_str: &str) -> ConfiguratorResult<Self> {
        let cleaned = json_str.strip_prefix('\u{feff}').unwrap_or(json_str);
        let family: Self = serde_json::from_str(cleaned).map_err(|e| {
            ConfiguratorError::InvalidModel(format!("invalid DynamicProductFamily JSON: {e}"))
        })?;
        family.validate()?;
        Ok(family)
    }

    /// Parses and validates a [`DynamicProductFamily`] from a `serde_json::Value`
    /// (such as a `MasterStore` JSON payload or REST request body).
    pub fn from_json_value(value: Value) -> ConfiguratorResult<Self> {
        let family: Self = serde_json::from_value(value).map_err(|e| {
            ConfiguratorError::InvalidModel(format!(
                "invalid DynamicProductFamily JSON value: {e}"
            ))
        })?;
        family.validate()?;
        Ok(family)
    }

    /// Serializes this family to pretty JSON.
    pub fn to_json(&self) -> ConfiguratorResult<String> {
        serde_json::to_string_pretty(self).map_err(|e| {
            ConfiguratorError::InvalidModel(format!("failed to serialize DynamicProductFamily: {e}"))
        })
    }

    /// Serializes this family to a `serde_json::Value` suitable for `MasterStore` persistence.
    pub fn to_json_value(&self) -> ConfiguratorResult<Value> {
        serde_json::to_value(self).map_err(|e| {
            ConfiguratorError::InvalidModel(format!(
                "failed to convert DynamicProductFamily to JSON value: {e}"
            ))
        })
    }

    /// Loads and validates a [`DynamicProductFamily`] from a JSON file on disk.
    pub fn load_from_file(path: &Path) -> ConfiguratorResult<Self> {
        let raw = std::fs::read_to_string(path).map_err(|e| {
            ConfiguratorError::InvalidModel(format!(
                "failed to read DynamicProductFamily file '{}': {e}",
                path.display()
            ))
        })?;
        Self::from_json(&raw)
    }

    /// Validates and writes this [`DynamicProductFamily`] to a JSON file on disk.
    pub fn save_to_file(&self, path: &Path) -> ConfiguratorResult<()> {
        self.validate()?;
        let raw = self.to_json()?;
        std::fs::write(path, raw).map_err(|e| {
            ConfiguratorError::InvalidModel(format!(
                "failed to write DynamicProductFamily file '{}': {e}",
                path.display()
            ))
        })
    }

    /// Returns a live [`ParametricGeometryBuilder`] when this family defines 3D parametric geometry.
    pub fn geometry_builder(&self) -> Option<DynamicGeometryBuilder> {
        self.geometry.clone().map(|spec| DynamicGeometryBuilder {
            family_code: self.family_code.clone(),
            spec,
        })
    }

    /// Solves constraints and explodes Super-BOM, Super-Routing, pricing, and lead time
    /// without requiring 3D geometry.
    pub fn solve_and_explode(
        &self,
        input: &ConfigurationInput,
    ) -> ConfiguratorResult<(SolvedConfiguration, ExplodedManufacturing)> {
        let model = self.to_product_model();
        let solved = ConfigurationSolver::solve_and_validate(&model, input)?;
        let manufacturing = ConfigurationSolver::explode(&model, &solved)?;
        Ok((solved, manufacturing))
    }

    /// Solves constraints, explodes manufacturing & pricing, builds live 3D geometry, and proves
    /// every configured CAD clearance pair check via real `bomcad-fit`.
    pub fn configure_and_verify(
        &self,
        engine: &ConfiguredQuoteEngine,
        input: &ConfigurationInput,
    ) -> ConfiguratorResult<ConfiguredQuote> {
        let builder = self.geometry_builder().ok_or_else(|| {
            ConfiguratorError::GeometryError(format!(
                "DynamicProductFamily '{}' does not define parametric 3D geometry; call solve_and_explode instead",
                self.family_code
            ))
        })?;
        let model = self.to_product_model();
        engine.configure_and_verify(&model, &builder, input)
    }
}

/// Live [`ParametricGeometryBuilder`] driven entirely by a declarative [`DynamicGeometrySpec`].
#[derive(Debug, Clone)]
pub struct DynamicGeometryBuilder {
    pub family_code: String,
    pub spec: DynamicGeometrySpec,
}

impl DynamicGeometryBuilder {
    fn eval_f64(expr: &QuantityExpr, config: &SolvedConfiguration, label: &str) -> ConfiguratorResult<f64> {
        let dec = expr.evaluate(&config.values)?;
        dec.to_f64().ok_or_else(|| {
            ConfiguratorError::GeometryError(format!(
                "dynamic geometry expression '{label}' value {dec} cannot be represented as f64"
            ))
        })
    }

    fn eval_vec3(
        exprs: &[QuantityExpr; 3],
        config: &SolvedConfiguration,
        label: &str,
    ) -> ConfiguratorResult<[f64; 3]> {
        Ok([
            Self::eval_f64(&exprs[0], config, &format!("{label}[0]"))?,
            Self::eval_f64(&exprs[1], config, &format!("{label}[1]"))?,
            Self::eval_f64(&exprs[2], config, &format!("{label}[2]"))?,
        ])
    }
}

impl ParametricGeometryBuilder for DynamicGeometryBuilder {
    fn build_geometry(&self, config: &SolvedConfiguration) -> ConfiguratorResult<ParametricBuild> {
        let mut solids = Vec::new();
        let mut active_solid_names = BTreeSet::new();

        for spec in &self.spec.solids {
            if spec.selection.eval_partial(&config.values) != TriBool::True {
                continue;
            }
            let solid = match &spec.primitive {
                DynamicSolidPrimitive::Box { min, max } => {
                    let lo = Self::eval_vec3(min, config, &format!("{}.min", spec.name))?;
                    let hi = Self::eval_vec3(max, config, &format!("{}.max", spec.name))?;
                    box_solid(&spec.name, lo, hi, spec.color)?
                }
                DynamicSolidPrimitive::Cylinder {
                    center,
                    axis,
                    radius,
                    length,
                    segments,
                } => {
                    let c = Self::eval_vec3(center, config, &format!("{}.center", spec.name))?;
                    let r = Self::eval_f64(radius, config, &format!("{}.radius", spec.name))?;
                    let l = Self::eval_f64(length, config, &format!("{}.length", spec.name))?;
                    cylinder_solid(&spec.name, c, *axis, r, l, *segments, spec.color)?
                }
                DynamicSolidPrimitive::HollowCylinder {
                    center,
                    axis,
                    inner_radius,
                    outer_radius,
                    length,
                    segments,
                } => {
                    let c = Self::eval_vec3(center, config, &format!("{}.center", spec.name))?;
                    let ri = Self::eval_f64(
                        inner_radius,
                        config,
                        &format!("{}.inner_radius", spec.name),
                    )?;
                    let ro = Self::eval_f64(
                        outer_radius,
                        config,
                        &format!("{}.outer_radius", spec.name),
                    )?;
                    let l = Self::eval_f64(length, config, &format!("{}.length", spec.name))?;
                    hollow_cylinder_solid(&spec.name, c, *axis, ri, ro, l, *segments, spec.color)?
                }
            };
            active_solid_names.insert(solid.name.clone());
            solids.push(solid);
        }

        let mut fit_checks = Vec::new();
        for chk in &self.spec.clearance_checks {
            if chk.when.eval_partial(&config.values) != TriBool::True {
                continue;
            }
            let all_present = chk
                .spec
                .side_a
                .iter()
                .chain(chk.spec.side_b.iter())
                .all(|s| active_solid_names.contains(s));
            if all_present {
                fit_checks.push(chk.spec.clone());
            }
        }

        let scene = finalize_scene(
            solids,
            json!({
                "family_code": self.family_code,
                "source": "dynamic_product_family",
                "configuration": config.values,
            }),
        )?;

        Ok(ParametricBuild { scene, fit_checks })
    }
}

/// Summary descriptor returned by [`DynamicFamilyCatalog::list_families`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilySummary {
    pub family_code: String,
    pub name: String,
    pub company: Option<CompanyCode>,
    pub plant: PlantId,
    pub is_builtin: bool,
    pub active: bool,
    pub has_3d_geometry: bool,
    pub characteristic_count: usize,
    pub rule_count: usize,
}

struct RegisteredFamily {
    company: Option<CompanyCode>,
    is_builtin: bool,
    active: bool,
    model: ProductModel,
    geometry_builder: Option<Arc<dyn ParametricGeometryBuilder>>,
}

/// Unified CPQ registry combining built-in families (`VT-MCR`, `HSM-CFG`) with tenant-loaded
/// JSON / `MasterStore` [`DynamicProductFamily`] definitions.
pub struct DynamicFamilyCatalog {
    families: BTreeMap<String, RegisteredFamily>,
}

impl Default for DynamicFamilyCatalog {
    fn default() -> Self {
        Self::with_builtins()
    }
}

impl DynamicFamilyCatalog {
    /// Creates an empty catalog with no pre-registered families.
    pub fn empty() -> Self {
        Self {
            families: BTreeMap::new(),
        }
    }

    /// Creates a catalog pre-loaded with the built-in `VT-MCR` and `HSM-CFG` product families.
    pub fn with_builtins() -> Self {
        let mut catalog = Self::empty();
        let (vt_model, vt_builder) = volttrack_family();
        catalog.families.insert(
            vt_model.family_code.clone(),
            RegisteredFamily {
                company: None,
                is_builtin: true,
                active: true,
                model: vt_model,
                geometry_builder: Some(Arc::new(vt_builder)),
            },
        );
        let (hsm_model, hsm_builder) = soda_dispenser_family();
        catalog.families.insert(
            hsm_model.family_code.clone(),
            RegisteredFamily {
                company: None,
                is_builtin: true,
                active: true,
                model: hsm_model,
                geometry_builder: Some(Arc::new(hsm_builder)),
            },
        );
        catalog
    }

    /// Validates and registers (or updates) a tenant-defined [`DynamicProductFamily`].
    pub fn register_dynamic(&mut self, family: DynamicProductFamily) -> ConfiguratorResult<()> {
        family.validate()?;
        let code = family.family_code.clone();
        let builder: Option<Arc<dyn ParametricGeometryBuilder>> = family
            .geometry_builder()
            .map(|b| Arc::new(b) as Arc<dyn ParametricGeometryBuilder>);
        let model = family.to_product_model();
        self.families.insert(
            code,
            RegisteredFamily {
                company: Some(family.company),
                is_builtin: false,
                active: family.active,
                model,
                geometry_builder: builder,
            },
        );
        Ok(())
    }

    /// Parses, validates, and registers a [`DynamicProductFamily`] from raw JSON text,
    /// returning its registered `family_code`.
    pub fn register_from_json(&mut self, json_str: &str) -> ConfiguratorResult<String> {
        let family = DynamicProductFamily::from_json(json_str)?;
        let code = family.family_code.clone();
        self.register_dynamic(family)?;
        Ok(code)
    }

    /// Batch-hydrates tenant [`DynamicProductFamily`] records from raw JSON values
    /// (e.g. loaded from `MasterStore` or a tenant JSON directory).
    pub fn load_from_json_payloads(&mut self, payloads: &[Value]) -> ConfiguratorResult<Vec<String>> {
        let mut loaded = Vec::with_capacity(payloads.len());
        for val in payloads {
            let family = DynamicProductFamily::from_json_value(val.clone())?;
            let code = family.family_code.clone();
            self.register_dynamic(family)?;
            loaded.push(code);
        }
        Ok(loaded)
    }

    /// Returns the [`ProductModel`] for `family_code` (built-in or tenant-defined).
    pub fn get_model(&self, family_code: &str) -> Option<&ProductModel> {
        self.families.get(family_code).map(|f| &f.model)
    }

    /// Lists all registered product families sorted deterministically by `family_code`.
    pub fn list_families(&self) -> Vec<FamilySummary> {
        self.families
            .values()
            .map(|f| FamilySummary {
                family_code: f.model.family_code.clone(),
                name: f.model.name.clone(),
                company: f.company.clone(),
                plant: f.model.plant.clone(),
                is_builtin: f.is_builtin,
                active: f.active,
                has_3d_geometry: f.geometry_builder.is_some(),
                characteristic_count: f.model.characteristics.len(),
                rule_count: f.model.rules.len(),
            })
            .collect()
    }

    /// Solves constraints and explodes Super-BOM, Super-Routing, and pricing for `family_code`.
    pub fn solve_and_explode(
        &self,
        family_code: &str,
        input: &ConfigurationInput,
    ) -> ConfiguratorResult<(SolvedConfiguration, ExplodedManufacturing)> {
        let entry = self.families.get(family_code).ok_or_else(|| {
            ConfiguratorError::InvalidModel(format!("unknown product family '{family_code}'"))
        })?;
        if !entry.active {
            return Err(ConfiguratorError::InvalidModel(format!(
                "product family '{family_code}' is inactive"
            )));
        }
        let solved = ConfigurationSolver::solve_and_validate(&entry.model, input)?;
        let manufacturing = ConfigurationSolver::explode(&entry.model, &solved)?;
        Ok((solved, manufacturing))
    }

    /// End-to-end 3D geometry-coupled CPQ verification for any registered family (built-in or dynamic).
    pub fn configure_and_verify(
        &self,
        engine: &ConfiguredQuoteEngine,
        family_code: &str,
        input: &ConfigurationInput,
    ) -> ConfiguratorResult<ConfiguredQuote> {
        let entry = self.families.get(family_code).ok_or_else(|| {
            ConfiguratorError::InvalidModel(format!("unknown product family '{family_code}'"))
        })?;
        if !entry.active {
            return Err(ConfiguratorError::InvalidModel(format!(
                "product family '{family_code}' is inactive"
            )));
        }
        let builder = entry.geometry_builder.as_deref().ok_or_else(|| {
            ConfiguratorError::GeometryError(format!(
                "product family '{family_code}' does not define 3D geometry; call solve_and_explode instead"
            ))
        })?;
        engine.configure_and_verify(&entry.model, builder, input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::QuoteStatus;
    use crate::model::{Characteristic, ComparisonOp, NumericExpr, PricingRule};
    use bomcad_erp_core::{BusinessCalendar, Currency, Money, PartId, Unit};
    use bomcad_ops::WorkCenterKind;
    use rust_decimal::Decimal;

    fn dec(n: i64) -> Decimal {
        Decimal::from(n)
    }

    fn usd(n: i64) -> Money {
        Money::new(dec(n), Currency::USD)
    }

    fn hydraulic_manifold_family() -> DynamicProductFamily {
        let plant = PlantId::new("US-01");
        let cal = BusinessCalendar::standard_mon_fri("US-01-STD");
        let mut work_centers = BTreeMap::new();
        let cnc = WorkCenter::new(
            "WC-HAAS-01",
            plant.clone(),
            "Haas VF-4SS 5-Axis CNC",
            WorkCenterKind::Cnc,
            480,
            dec(95),
            dec(115),
            cal,
        );
        work_centers.insert(cnc.id.clone(), cnc);

        let characteristics = vec![
            CharacteristicDef::required(
                "stations",
                "Valve Stations",
                Characteristic::IntRange {
                    min: 2,
                    max: 8,
                    step: 1,
                },
            ),
            CharacteristicDef::required(
                "block_length_mm",
                "Manifold Block Length",
                Characteristic::IntRange {
                    min: 100,
                    max: 400,
                    step: 50,
                },
            )
            .with_unit("mm"),
            CharacteristicDef::required(
                "alloy",
                "Bar Stock Alloy",
                Characteristic::Enum(vec!["6061-T6".into(), "7075-T6".into(), "316L".into()]),
            )
            .with_default("6061-T6"),
            CharacteristicDef::required(
                "mounting_ear_offset_mm",
                "Mounting Ear Offset X",
                Characteristic::IntRange {
                    min: 50,
                    max: 450,
                    step: 10,
                },
            )
            .with_unit("mm"),
        ];

        let rules = vec![ConstraintRule::NumericComparison {
            id: "R-MAN-01".into(),
            when: Predicate::cmp("stations", ComparisonOp::Gte, NumericExpr::constant(6)),
            characteristic: "block_length_mm".into(),
            op: ComparisonOp::Gte,
            threshold: NumericExpr::constant(250),
            explanation: "6+ valve stations require at least a 250 mm manifold block".into(),
        }];

        let super_bom = vec![
            SuperBomItem {
                item_no: 10,
                part_id: PartId::new("BAR-6061-MANIFOLD"),
                description: "6061-T6 Manifold Billet".into(),
                category: "RawMaterial".into(),
                unit: Unit::Ea,
                selection: Predicate::eq("alloy", "6061-T6"),
                quantity: QuantityExpr::linear(dec(0), Decimal::new(1, 2), "block_length_mm"),
                unit_cost: usd(22),
                lead_time_days: 3,
                solid_name: Some("manifold_block".into()),
            },
            SuperBomItem {
                item_no: 11,
                part_id: PartId::new("BAR-316L-MANIFOLD"),
                description: "316L Stainless Manifold Billet".into(),
                category: "RawMaterial".into(),
                unit: Unit::Ea,
                selection: Predicate::eq("alloy", "316L"),
                quantity: QuantityExpr::linear(dec(0), Decimal::new(1, 2), "block_length_mm"),
                unit_cost: usd(68),
                lead_time_days: 7,
                solid_name: Some("manifold_block".into()),
            },
            SuperBomItem {
                item_no: 20,
                part_id: PartId::new("CART-VALVE-STD"),
                description: "SAE-8 Cartridge Valve Kit".into(),
                category: "Hydraulics".into(),
                unit: Unit::Ea,
                selection: Predicate::Always,
                quantity: QuantityExpr::linear(dec(0), dec(1), "stations"),
                unit_cost: usd(45),
                lead_time_days: 4,
                solid_name: None,
            },
        ];

        let super_routing = vec![SuperRoutingOp {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-HAAS-01"),
            description: "5-Axis CNC Porting & Cavity Milling".into(),
            selection: Predicate::Always,
            setup_minutes: QuantityExpr::fixed(60),
            run_minutes: QuantityExpr::linear(dec(15), dec(8), "stations"),
            queue_minutes: dec(10),
            linked_plate_or_guide: None,
        }];

        let pricing = PricingSchedule {
            currency: Currency::USD,
            base_price: dec(350),
            rules: vec![
                PricingRule::FormulaSurcharge {
                    id: "P-STATIONS".into(),
                    description: "Per-station machining & cartridge adder".into(),
                    condition: Predicate::Always,
                    expr: QuantityExpr::linear(dec(0), dec(95), "stations"),
                },
                PricingRule::OptionAdder {
                    id: "P-316L".into(),
                    description: "316L Stainless alloy surcharge".into(),
                    condition: Predicate::eq("alloy", "316L"),
                    amount: dec(280),
                },
            ],
        };

        let geometry = DynamicGeometrySpec {
            solids: vec![
                DynamicSolidSpec {
                    name: "manifold_block".into(),
                    selection: Predicate::Always,
                    color: Some([0.75, 0.78, 0.82]),
                    primitive: DynamicSolidPrimitive::Box {
                        min: [
                            QuantityExpr::fixed(0),
                            QuantityExpr::fixed(0),
                            QuantityExpr::fixed(0),
                        ],
                        max: [
                            QuantityExpr::linear(dec(0), dec(1), "block_length_mm"),
                            QuantityExpr::fixed(80),
                            QuantityExpr::fixed(80),
                        ],
                    },
                },
                DynamicSolidSpec {
                    name: "mounting_bracket".into(),
                    selection: Predicate::Always,
                    color: Some([0.22, 0.45, 0.72]),
                    primitive: DynamicSolidPrimitive::Box {
                        min: [
                            QuantityExpr::linear(dec(0), dec(1), "mounting_ear_offset_mm"),
                            QuantityExpr::fixed(10),
                            QuantityExpr::fixed(10),
                        ],
                        max: [
                            QuantityExpr::linear(dec(30), dec(1), "mounting_ear_offset_mm"),
                            QuantityExpr::fixed(70),
                            QuantityExpr::fixed(70),
                        ],
                    },
                },
            ],
            clearance_checks: vec![DynamicClearanceCheck {
                when: Predicate::Always,
                spec: FitCheckSpec::pair(
                    "FIT-MAN-BRKT",
                    "Manifold Block to Mounting Bracket Clearance",
                    "manifold_block",
                    "mounting_bracket",
                    5.0,
                    None,
                    None,
                )
                .with_recommendation("Increase mounting_ear_offset_mm beyond block_length_mm + 5mm"),
            }],
        };

        DynamicProductFamily {
            company: CompanyCode::new("OWEN01"),
            family_code: "MANIFOLD-HYD".into(),
            name: "Custom Hydraulic Manifold Family".into(),
            description: "Data-driven tenant CPQ family loaded from JSON / MasterStore".into(),
            plant,
            revision: Revision::new("A"),
            active: true,
            characteristics,
            rules,
            super_bom,
            super_routing,
            work_centers,
            pricing,
            geometry: Some(geometry),
            metadata: BTreeMap::from([("owner".into(), "owen".into())]),
        }
    }

    #[test]
    fn json_roundtrip_and_catalog_integration_with_builtins_and_real_3d_fit() {
        let family = hydraulic_manifold_family();
        let json_str = family.to_json().expect("serialize");

        let mut catalog = DynamicFamilyCatalog::with_builtins();
        let code = catalog.register_from_json(&json_str).expect("register json");
        assert_eq!(code, "MANIFOLD-HYD");

        // Built-ins VT-MCR and HSM-CFG coexist alongside tenant dynamic family
        let summaries = catalog.list_families();
        let codes: Vec<&str> = summaries.iter().map(|s| s.family_code.as_str()).collect();
        assert!(codes.contains(&"VT-MCR"));
        assert!(codes.contains(&"HSM-CFG"));
        assert!(codes.contains(&"MANIFOLD-HYD"));

        let engine = ConfiguredQuoteEngine::new();

        // 1. Constraint rule rejects 6 stations on a 150 mm block
        let bad_rules_input = ConfigurationInput::new()
            .with("stations", 6)
            .with("block_length_mm", 150)
            .with("alloy", "6061-T6")
            .with("mounting_ear_offset_mm", 200);
        assert!(
            catalog
                .configure_and_verify(&engine, "MANIFOLD-HYD", &bad_rules_input)
                .is_err()
        );

        // 2. Valid configuration with >= 5 mm clearance passes real bomcad-fit!
        let valid_input = ConfigurationInput::new()
            .with("stations", 6)
            .with("block_length_mm", 250)
            .with("alloy", "316L")
            .with("mounting_ear_offset_mm", 270);
        let verified_quote = catalog
            .configure_and_verify(&engine, "MANIFOLD-HYD", &valid_input)
            .expect("verified quote");
        assert_eq!(verified_quote.status, QuoteStatus::Verified);
        assert!(verified_quote.violations.is_empty());
        // Base 350 + 6*95 (570) + 316L (280) = 1200
        assert_eq!(verified_quote.manufacturing.pricing.list_price.amount, dec(1200));
        assert_eq!(verified_quote.manufacturing.bom.lines.len(), 2);

        // 3. Colliding mounting_ear_offset_mm (200 inside 250 mm block) is blocked by real 3D fit!
        let colliding_input = ConfigurationInput::new()
            .with("stations", 6)
            .with("block_length_mm", 250)
            .with("alloy", "6061-T6")
            .with("mounting_ear_offset_mm", 200);
        let blocked_quote = catalog
            .configure_and_verify(&engine, "MANIFOLD-HYD", &colliding_input)
            .expect("blocked quote");
        assert_eq!(blocked_quote.status, QuoteStatus::BlockedByGeometry);
        assert!(!blocked_quote.violations.is_empty());
    }

    #[test]
    fn commercial_only_dynamic_family_loads_from_master_store_value_and_validates() {
        let mut family = hydraulic_manifold_family();
        family.family_code = "MANIFOLD-COMMERCIAL".into();
        family.geometry = None;
        for item in &mut family.super_bom {
            item.solid_name = None;
        }
        let val = family.to_json_value().expect("to value");

        let mut catalog = DynamicFamilyCatalog::with_builtins();
        let loaded = catalog
            .load_from_json_payloads(&[val])
            .expect("load from payload");
        assert_eq!(loaded, vec!["MANIFOLD-COMMERCIAL".to_string()]);

        let input = ConfigurationInput::new()
            .with("stations", 4)
            .with("block_length_mm", 200)
            .with("alloy", "6061-T6")
            .with("mounting_ear_offset_mm", 220);
        let (solved, mfg) = catalog
            .solve_and_explode("MANIFOLD-COMMERCIAL", &input)
            .expect("solve and explode");
        assert_eq!(solved.family_code, "MANIFOLD-COMMERCIAL");
        // Base 350 + 4*95 = 730
        assert_eq!(mfg.pricing.list_price.amount, dec(730));
    }
}
