//! As-Built 3D Field Digital Twin (`InstalledAsset`) frozen on shipment with multi-level
//! component genealogy, 3D solid name mappings, QA/FAT certificates, and 20-year service history.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, CustomerId, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, LotId, PartId, Permission, PlantId, Qty, Revision, Role, SerialNo, WbsId,
};

/// Operational lifecycle state of a shipped [`InstalledAsset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetStatus {
    Shipped,
    Commissioned,
    InService,
    UnderRepair,
    Decommissioned,
}

/// Customer installation site details for a field asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteLocation {
    pub site_name: String,
    pub street: String,
    pub city: String,
    pub state: String,
    pub country_iso2: String,
    pub postal_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinates: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operating_environment: Option<String>,
}

/// QA, Factory Acceptance Test (FAT), ATEX, or calibration certificate frozen onto the asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestCertificate {
    pub cert_id: String,
    pub cert_type: String,
    pub issued_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_date: Option<NaiveDate>,
    pub inspector: String,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default)]
    pub metrics: BTreeMap<String, String>,
}

/// One node in an asset's recursive multi-level As-Built BOM, linking exact 3D solid names
/// (from `<bomcad-viewer>` or Bomcad for Mac) to shipped part revisions, lots, serials, and firmware.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsBuiltComponent {
    /// Hierarchical assembly path (e.g. `"reel_assy/slip_ring_assy/slip_ring_brush_01"`).
    pub node_id: String,
    /// Exact 3D solid name(s) matching `<bomcad-viewer>` / `.mesh` picks (e.g. `"slip_ring_brush_01"`).
    pub solid_names: Vec<String>,
    pub part_id: PartId,
    pub revision: Revision,
    pub description: String,
    pub qty: Qty,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration_cert: Option<String>,
    pub is_wear_part: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_service_hours: Option<u32>,
    /// Original shipped part ID if this slot was later retrofitted in the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub originally_shipped_part_id: Option<PartId>,
    #[serde(default)]
    pub children: Vec<AsBuiltComponent>,
}

impl AsBuiltComponent {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        node_id: impl Into<String>,
        solid_names: Vec<String>,
        part_id: impl Into<PartId>,
        revision: impl Into<Revision>,
        description: impl Into<String>,
        qty: Qty,
    ) -> Self {
        Self {
            node_id: node_id.into(),
            solid_names,
            part_id: part_id.into(),
            revision: revision.into(),
            description: description.into(),
            qty,
            lot_id: None,
            serial_no: None,
            firmware_version: None,
            calibration_cert: None,
            is_wear_part: false,
            recommended_service_hours: None,
            originally_shipped_part_id: None,
            children: Vec::new(),
        }
    }

    pub fn with_lot_and_serial(mut self, lot_id: Option<LotId>, serial_no: Option<SerialNo>) -> Self {
        self.lot_id = lot_id;
        self.serial_no = serial_no;
        self
    }

    pub fn with_firmware_and_calibration(
        mut self,
        firmware: Option<String>,
        calibration_cert: Option<String>,
    ) -> Self {
        self.firmware_version = firmware;
        self.calibration_cert = calibration_cert;
        self
    }

    pub fn as_wear_part(mut self, interval_hours: Option<u32>) -> Self {
        self.is_wear_part = true;
        self.recommended_service_hours = interval_hours;
        self
    }

    pub fn with_children(mut self, children: Vec<AsBuiltComponent>) -> Self {
        self.children = children;
        self
    }

    pub fn validate(&self) -> ErpResult<()> {
        if self.node_id.trim().is_empty() {
            return Err(ErpError::Validation("as-built component node_id cannot be empty".into()));
        }
        if self.qty.value <= rust_decimal::Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "as-built component '{}' qty must be positive",
                self.node_id
            )));
        }
        for child in &self.children {
            child.validate()?;
        }
        Ok(())
    }

    fn find_matches<'a>(&'a self, needle: &str, out: &mut Vec<&'a AsBuiltComponent>) {
        if self.matches_selector(needle) {
            out.push(self);
        }
        for child in &self.children {
            child.find_matches(needle, out);
        }
    }

    fn matches_selector(&self, needle: &str) -> bool {
        let trimmed = normalize_pick_selector(needle);
        if trimmed.is_empty() {
            return false;
        }
        if self.solid_names.iter().any(|s| s == trimmed || s.eq_ignore_ascii_case(trimmed)) {
            return true;
        }
        if self.node_id == trimmed || self.node_id.eq_ignore_ascii_case(trimmed) {
            return true;
        }
        if let Some(leaf) = self.node_id.rsplit('/').next()
            && (leaf == trimmed || leaf.eq_ignore_ascii_case(trimmed))
        {
            return true;
        }
        if self.part_id.as_str() == trimmed || self.part_id.as_str().eq_ignore_ascii_case(trimmed) {
            return true;
        }
        if let Some(sn) = &self.serial_no
            && (sn.as_str() == trimmed || sn.as_str().eq_ignore_ascii_case(trimmed))
        {
            return true;
        }
        false
    }

    fn find_by_node_id(&self, node_id: &str) -> Option<&AsBuiltComponent> {
        if self.node_id == node_id {
            return Some(self);
        }
        for child in &self.children {
            if let Some(found) = child.find_by_node_id(node_id) {
                return Some(found);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn replace_node_mut(
        &mut self,
        node_id: &str,
        new_part_id: &PartId,
        new_revision: &Revision,
        new_lot: Option<LotId>,
        new_serial: Option<SerialNo>,
        new_firmware: Option<String>,
        new_calibration_cert: Option<String>,
        new_description: Option<String>,
        new_children: Option<Vec<AsBuiltComponent>>,
    ) -> bool {
        if self.node_id == node_id {
            if self.originally_shipped_part_id.is_none() {
                self.originally_shipped_part_id = Some(self.part_id.clone());
            }
            self.part_id = new_part_id.clone();
            self.revision = new_revision.clone();
            self.lot_id = new_lot;
            self.serial_no = new_serial;
            self.firmware_version = new_firmware;
            self.calibration_cert = new_calibration_cert;
            if let Some(desc) = new_description
                && !desc.trim().is_empty()
            {
                self.description = desc;
            }
            match new_children {
                Some(children) => self.children = children,
                None => self.children.clear(),
            }
            return true;
        }
        for child in &mut self.children {
            if child.replace_node_mut(
                node_id,
                new_part_id,
                new_revision,
                new_lot.clone(),
                new_serial.clone(),
                new_firmware.clone(),
                new_calibration_cert.clone(),
                new_description.clone(),
                new_children.clone(),
            ) {
                return true;
            }
        }
        false
    }
}

/// Normalizes `<bomcad-viewer>` / `bomcad-pick` strings such as `"slip_ring_brush_01@face:3"`,
/// `"Drive Motor 01@face:3"`, or `"reel_assy/slip_ring_assy/slip_ring_brush_01@edge:12"` into the
/// solid/path token while preserving internal spaces in solid and node names.
pub fn normalize_pick_selector(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.split('@').next().unwrap_or(trimmed).trim()
}

/// Category of field service event logged over an asset's 20-year lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceAction {
    Inspection,
    SpareQuoteGenerated,
    PartReplaced,
    FirmwareUpdated,
    CalibrationRenewed,
    WarrantyClaim,
}

/// Chronological field service history entry recorded on an [`InstalledAsset`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceRecord {
    pub service_id: String,
    pub service_date: NaiveDate,
    pub technician: String,
    pub action: ServiceAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picked_solid_or_part: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_part_id: Option<PartId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_part_id: Option<PartId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_revision: Option<Revision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_serial_no: Option<SerialNo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration_cert: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_id: Option<String>,
    pub notes: String,
}

/// Frozen As-Built 3D Field Digital Twin for a serialized shipped machine or assembly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledAsset {
    pub asset_id: String,
    pub serial_no: SerialNo,
    pub part_id: PartId,
    pub revision: Revision,
    pub description: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub customer_id: CustomerId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    pub site_location: SiteLocation,
    pub ship_date: NaiveDate,
    pub warranty_end: NaiveDate,
    pub status: AssetStatus,
    /// Immutable Git commit SHA pinning the exact shipped CAD + BOM master.
    pub git_commit: String,
    /// Path to the frozen 3D assembly snapshot (`.mesh` / `.glb` / `.step`).
    pub assembly_3d_path: String,
    pub as_built_bom: Vec<AsBuiltComponent>,
    pub certificates: Vec<TestCertificate>,
    pub service_history: Vec<ServiceRecord>,
}

/// Input parameters for freezing an [`InstalledAsset`] upon customer shipment.
#[derive(Debug, Clone)]
pub struct RegisterAssetInput {
    pub asset_id: String,
    pub serial_no: SerialNo,
    pub part_id: PartId,
    pub revision: Revision,
    pub description: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub customer_id: CustomerId,
    pub sales_order_id: Option<String>,
    pub wbs_id: Option<WbsId>,
    pub site_location: SiteLocation,
    pub ship_date: NaiveDate,
    pub warranty_end: NaiveDate,
    pub git_commit: String,
    pub assembly_3d_path: String,
    pub as_built_bom: Vec<AsBuiltComponent>,
    pub certificates: Vec<TestCertificate>,
}

/// Input parameters for logging a field component retrofit / replacement on an [`InstalledAsset`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartReplacementInput {
    pub service_id: String,
    pub service_date: NaiveDate,
    pub node_id: String,
    pub installed_part_id: PartId,
    pub installed_revision: Revision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_serial_no: Option<SerialNo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration_cert: Option<String>,
    /// Optional updated description for the replaced component / subassembly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_description: Option<String>,
    /// Optional replacement child tree for subassembly swaps so child 3D solid bindings are preserved.
    /// When `None`, stale removed subassembly children are cleared to prevent recall contamination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_children: Option<Vec<AsBuiltComponent>>,
    pub notes: String,
}

impl PartReplacementInput {
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.new_description = Some(description.into());
        self
    }

    pub fn with_children(mut self, children: Vec<AsBuiltComponent>) -> Self {
        self.new_children = Some(children);
        self
    }
}

/// Wire payload for `field.part_replaced` events preserving flat [`ServiceRecord`] compatibility
/// while carrying optional subassembly `new_description` and `new_children` bindings for replay.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PartReplacedEventPayload {
    #[serde(flatten)]
    record: ServiceRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    new_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    new_children: Option<Vec<AsBuiltComponent>>,
}

impl InstalledAsset {
    /// Freezes a shipped asset's As-Built 3D digital twin and persists `field.asset_registered`
    /// (with `git_commit` pinned on the [`EventEnvelope`]) to `EventStore`.
    pub fn register(
        input: RegisterAssetInput,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<Self> {
        if !actor
            .roles
            .iter()
            .any(|r| !matches!(r, Role::Agent | Role::Auditor))
        {
            return Err(ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: "write_draft (human approval required to persist field.asset_registered)"
                    .into(),
                company: input.company.to_string(),
            });
        }
        Authorizer::check(
            actor,
            Permission::WriteDraft,
            &input.company,
            Some(&input.plant),
        )?;
        let asset_id = input.asset_id.trim().to_string();
        let serial_no = SerialNo::new(input.serial_no.as_str().trim());
        if asset_id.is_empty() || serial_no.as_str().is_empty() {
            return Err(ErpError::Validation(
                "asset_id and serial_no cannot be empty".into(),
            ));
        }
        if input.git_commit.trim().is_empty() {
            return Err(ErpError::Validation(
                "installed asset must pin an exact git_commit SHA".into(),
            ));
        }
        if input.assembly_3d_path.trim().is_empty() {
            return Err(ErpError::Validation(
                "installed asset must specify assembly_3d_path".into(),
            ));
        }
        if input.warranty_end < input.ship_date {
            return Err(ErpError::Validation(
                "warranty_end cannot precede ship_date".into(),
            ));
        }
        for comp in &input.as_built_bom {
            comp.validate()?;
        }

        let asset = Self {
            asset_id,
            serial_no,
            part_id: input.part_id,
            revision: input.revision,
            description: input.description,
            company: input.company,
            plant: input.plant,
            customer_id: input.customer_id,
            sales_order_id: input.sales_order_id,
            wbs_id: input.wbs_id,
            site_location: input.site_location,
            ship_date: input.ship_date,
            warranty_end: input.warranty_end,
            status: AssetStatus::InService,
            git_commit: input.git_commit,
            assembly_3d_path: input.assembly_3d_path,
            as_built_bom: input.as_built_bom,
            certificates: input.certificates,
            service_history: Vec::new(),
        };

        let env = EventEnvelope::new(
            asset.company.clone(),
            Some(asset.plant.clone()),
            &actor.id,
            writer_id,
            "field",
            asset.serial_no.as_str(),
            "field.asset_registered",
            serde_json::to_value(&asset)?,
        )
        .with_git_commit(asset.git_commit.clone());

        match store.append_expected("field", asset.serial_no.as_str(), 0, &[env]) {
            Ok(_) => Ok(asset),
            Err(ErpError::ConcurrencyConflict { .. }) => Err(ErpError::Validation(format!(
                "installed asset with serial '{}' is already registered",
                asset.serial_no
            ))),
            Err(e) => Err(e),
        }
    }

    pub fn is_under_warranty(&self, as_of: NaiveDate) -> bool {
        as_of >= self.ship_date && as_of <= self.warranty_end
    }

    pub fn age_days(&self, as_of: NaiveDate) -> i64 {
        (as_of - self.ship_date).num_days().max(0)
    }

    /// Recursively searches the multi-level As-Built BOM for a clicked 3D solid name, pick token
    /// (`"solid@face:3"`), node path, part ID, or component serial number.
    pub fn find_components(&self, picked_solid_or_part: &str) -> Vec<&AsBuiltComponent> {
        let mut matches = Vec::new();
        for root in &self.as_built_bom {
            root.find_matches(picked_solid_or_part, &mut matches);
        }
        // If full path didn't match, try matching just the leaf segment after the last '/'.
        if matches.is_empty() {
            let norm = normalize_pick_selector(picked_solid_or_part);
            if let Some(leaf) = norm.rsplit('/').next()
                && leaf != norm
            {
                for root in &self.as_built_bom {
                    root.find_matches(leaf, &mut matches);
                }
            }
        }
        matches
    }

    /// Looks up a component by its exact `node_id` without selector normalization.
    pub fn find_by_node_id(&self, node_id: &str) -> Option<&AsBuiltComponent> {
        self.as_built_bom
            .iter()
            .find_map(|root| root.find_by_node_id(node_id))
    }

    /// Computes the expected `EventStore` stream version for optimistic concurrency control (`OCC`),
    /// returning `ErpError::ConcurrencyConflict` if the in-memory `service_history` is stale or
    /// diverged from the persisted `(company, plant)` stream.
    pub(crate) fn expected_stream_version(&self, store: &dyn EventStore) -> ErpResult<u64> {
        let agg_id = self.serial_no.as_str().trim();
        let mut events = store.query(&EventFilter {
            aggregate_type: Some("field".to_string()),
            aggregate_id: Some(agg_id.to_string()),
            ..Default::default()
        })?;
        events.sort_by_key(|ev| ev.seq.unwrap_or(u64::MAX));
        let total = events.len() as u64;

        let mut store_ids: Vec<String> = Vec::new();
        for ev in &events {
            if ev.company != self.company || ev.plant.as_ref() != Some(&self.plant) {
                continue;
            }
            let rec_opt = match ev.event_type.as_str() {
                "field.spare_resolved" | "field.service_recorded" => {
                    serde_json::from_value::<ServiceRecord>(ev.payload.clone()).ok()
                }
                "field.part_replaced" => {
                    serde_json::from_value::<PartReplacedEventPayload>(ev.payload.clone())
                        .ok()
                        .map(|p| p.record)
                }
                _ => None,
            };
            if let Some(rec) = rec_opt
                && !store_ids.contains(&rec.service_id)
            {
                store_ids.push(rec.service_id);
            }
        }

        let local_ids: Vec<&str> = self
            .service_history
            .iter()
            .map(|r| r.service_id.as_str())
            .collect();
        let store_id_refs: Vec<&str> = store_ids.iter().map(String::as_str).collect();
        if local_ids != store_id_refs {
            let base = total.saturating_sub(store_ids.len() as u64);
            return Err(ErpError::ConcurrencyConflict {
                aggregate: format!("field:{agg_id}"),
                expected: base + (self.service_history.len() as u64),
                actual: total,
            });
        }
        Ok(total)
    }

    /// Records a field service replacement, updating the live As-Built BOM slot while preserving
    /// `originally_shipped_part_id` and persisting `field.part_replaced` to `EventStore` under
    /// optimistic concurrency control (`append_expected`).
    pub fn record_part_replacement(
        &mut self,
        input: PartReplacementInput,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        if !actor
            .roles
            .iter()
            .any(|r| !matches!(r, Role::Agent | Role::Auditor))
        {
            return Err(ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: "write_draft (human approval required to persist field.part_replaced)"
                    .into(),
                company: self.company.to_string(),
            });
        }
        Authorizer::check(
            actor,
            Permission::WriteDraft,
            &self.company,
            Some(&self.plant),
        )?;
        if input.service_id.trim().is_empty() {
            return Err(ErpError::Validation(
                "part replacement service_id cannot be empty".into(),
            ));
        }
        if self
            .service_history
            .iter()
            .any(|r| r.service_id == input.service_id)
        {
            return Err(ErpError::Validation(format!(
                "service_id '{}' already exists on asset '{}'",
                input.service_id, self.serial_no
            )));
        }
        if let Some(children) = &input.new_children {
            for child in children {
                child.validate()?;
            }
        }
        let old_part_id = self
            .find_by_node_id(&input.node_id)
            .map(|c| c.part_id.clone())
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "as-built BOM node '{}' not found on asset '{}'",
                    input.node_id, self.serial_no
                ))
            })?;

        let expected_version = self.expected_stream_version(store)?;

        let rec = ServiceRecord {
            service_id: input.service_id,
            service_date: input.service_date,
            technician: actor.id.clone(),
            action: ServiceAction::PartReplaced,
            picked_solid_or_part: Some(input.node_id.clone()),
            node_id: Some(input.node_id.clone()),
            old_part_id: Some(old_part_id),
            new_part_id: Some(input.installed_part_id.clone()),
            new_revision: Some(input.installed_revision.clone()),
            installed_lot_id: input.installed_lot_id.clone(),
            installed_serial_no: input.installed_serial_no.clone(),
            firmware_version: input.firmware_version.clone(),
            calibration_cert: input.calibration_cert.clone(),
            quote_id: None,
            notes: input.notes,
        };

        let payload = PartReplacedEventPayload {
            record: rec.clone(),
            new_description: input.new_description.clone(),
            new_children: input.new_children.clone(),
        };

        let agg_id = self.serial_no.as_str().trim().to_string();
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "field",
            &agg_id,
            "field.part_replaced",
            serde_json::to_value(&payload)?,
        )
        .with_git_commit(self.git_commit.clone());

        let appended = store.append_expected("field", &agg_id, expected_version, &[env])?;
        let ev = appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("field.part_replaced not appended".into()))?;

        for root in &mut self.as_built_bom {
            if root.replace_node_mut(
                &input.node_id,
                &input.installed_part_id,
                &input.installed_revision,
                input.installed_lot_id.clone(),
                input.installed_serial_no.clone(),
                input.firmware_version.clone(),
                input.calibration_cert.clone(),
                input.new_description.clone(),
                input.new_children.clone(),
            ) {
                break;
            }
        }
        self.service_history.push(rec);
        Ok(ev)
    }

    fn replay_stream(store: &dyn EventStore, serial_no: &SerialNo) -> ErpResult<Option<Self>> {
        let mut events = store.query(&EventFilter {
            aggregate_type: Some("field".to_string()),
            aggregate_id: Some(serial_no.as_str().trim().to_string()),
            ..Default::default()
        })?;
        events.sort_by_key(|ev| ev.seq.unwrap_or(u64::MAX));
        let mut asset_opt: Option<Self> = None;
        for ev in events {
            match ev.event_type.as_str() {
                "field.asset_registered" => {
                    if asset_opt.is_none()
                        && let Ok(reg) = serde_json::from_value::<Self>(ev.payload)
                        && ev.company == reg.company
                        && ev.plant.as_ref() == Some(&reg.plant)
                    {
                        asset_opt = Some(reg);
                    }
                }
                "field.spare_resolved" | "field.service_recorded" => {
                    if let Some(asset) = asset_opt.as_mut()
                        && ev.company == asset.company
                        && ev.plant.as_ref() == Some(&asset.plant)
                        && let Ok(rec) = serde_json::from_value::<ServiceRecord>(ev.payload)
                        && !asset
                            .service_history
                            .iter()
                            .any(|existing| existing.service_id == rec.service_id)
                    {
                        asset.service_history.push(rec);
                    }
                }
                "field.part_replaced" => {
                    if let Some(asset) = asset_opt.as_mut()
                        && ev.company == asset.company
                        && ev.plant.as_ref() == Some(&asset.plant)
                        && let Ok(payload) =
                            serde_json::from_value::<PartReplacedEventPayload>(ev.payload)
                        && !asset
                            .service_history
                            .iter()
                            .any(|existing| existing.service_id == payload.record.service_id)
                    {
                        let rec = payload.record;
                        if let (Some(node_id), Some(new_part), Some(new_rev)) =
                            (&rec.node_id, &rec.new_part_id, &rec.new_revision)
                        {
                            for root in &mut asset.as_built_bom {
                                if root.replace_node_mut(
                                    node_id,
                                    new_part,
                                    new_rev,
                                    rec.installed_lot_id.clone(),
                                    rec.installed_serial_no.clone(),
                                    rec.firmware_version.clone(),
                                    rec.calibration_cert.clone(),
                                    payload.new_description.clone(),
                                    payload.new_children.clone(),
                                ) {
                                    break;
                                }
                            }
                        }
                        asset.service_history.push(rec);
                    }
                }
                _ => {}
            }
        }
        Ok(asset_opt)
    }

    /// Reconstructs an [`InstalledAsset`] and its complete service history deterministically
    /// from `field.*` events in `EventStore`.
    pub fn replay_from_store(store: &dyn EventStore, serial_no: &SerialNo) -> ErpResult<Self> {
        Self::replay_stream(store, serial_no)?.ok_or_else(|| {
            ErpError::NotFound(format!(
                "installed asset with serial '{}' not found in event store",
                serial_no
            ))
        })
    }

    /// Reconstructs an [`InstalledAsset`] strictly scoped to `company`, returning `Ok(None)` if
    /// the serial number is not registered or belongs to a different company.
    pub fn replay_from_store_for_company(
        store: &dyn EventStore,
        company: &CompanyCode,
        serial_no: &SerialNo,
    ) -> ErpResult<Option<Self>> {
        Ok(Self::replay_stream(store, serial_no)?.filter(|asset| asset.company == *company))
    }
}
