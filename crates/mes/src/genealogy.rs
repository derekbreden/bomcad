//! Shop-floor barcode serial & lot genealogy capture, duplicate-serial double-binding protection,
//! `mes.genealogy_bound` event persistence, and recursive `bomcad_field::AsBuiltComponent` tree export.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    Actor, CompanyCode, ErpError, ErpResult, EventEnvelope, EventStore, LotId, PartId, PlantId,
    Qty, Revision, SerialNo,
};
use bomcad_field::AsBuiltComponent;
use bomcad_ops::{WorkOrder, WorkOrderId};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::execution::require_mes_permission;
use crate::station::StationId;

/// Scanned child component traceability identifier (individual serial, supplier lot, or both).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChildLotOrSerial {
    Serial {
        serial_no: SerialNo,
    },
    Lot {
        lot_id: LotId,
    },
    LotAndSerial {
        lot_id: LotId,
        serial_no: SerialNo,
    },
}

impl ChildLotOrSerial {
    pub fn serial(serial_no: impl Into<SerialNo>) -> Self {
        Self::Serial {
            serial_no: serial_no.into(),
        }
    }

    pub fn lot(lot_id: impl Into<LotId>) -> Self {
        Self::Lot {
            lot_id: lot_id.into(),
        }
    }

    pub fn lot_and_serial(lot_id: impl Into<LotId>, serial_no: impl Into<SerialNo>) -> Self {
        Self::LotAndSerial {
            lot_id: lot_id.into(),
            serial_no: serial_no.into(),
        }
    }

    pub fn serial_no(&self) -> Option<&SerialNo> {
        match self {
            Self::Serial { serial_no } | Self::LotAndSerial { serial_no, .. } => Some(serial_no),
            Self::Lot { .. } => None,
        }
    }

    pub fn lot_id(&self) -> Option<&LotId> {
        match self {
            Self::Lot { lot_id } | Self::LotAndSerial { lot_id, .. } => Some(lot_id),
            Self::Serial { .. } => None,
        }
    }

    pub fn validate(&self) -> ErpResult<()> {
        if let Some(sn) = self.serial_no()
            && sn.as_str().trim().is_empty()
        {
            return Err(ErpError::Validation(
                "child serial_no must not be empty".into(),
            ));
        }
        if let Some(lot) = self.lot_id()
            && lot.as_str().trim().is_empty()
        {
            return Err(ErpError::Validation("child lot_id must not be empty".into()));
        }
        Ok(())
    }
}

/// Optional enriched engineering/service metadata captured alongside a component barcode scan.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentScanMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<Revision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub station_id: Option<StationId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_step_seq: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration_cert: Option<String>,
    #[serde(default)]
    pub is_wear_part: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_service_hours: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_at: Option<DateTime<Utc>>,
}

/// Recorded parent-child component birth-certificate link bound at a shop-floor station.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenealogyLink {
    pub work_order_id: WorkOrderId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub parent_serial: SerialNo,
    pub component_part: PartId,
    pub component_revision: Revision,
    pub component_description: String,
    pub child_lot_or_serial: ChildLotOrSerial,
    pub qty: Qty,
    /// Exact 3D solid name in the assembly `.mesh` matching `<bomcad-viewer>` picks.
    pub solid_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub station_id: Option<StationId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_step_seq: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration_cert: Option<String>,
    #[serde(default)]
    pub is_wear_part: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_service_hours: Option<u32>,
    pub bound_by: String,
    pub bound_at: DateTime<Utc>,
}

/// Existing owner metadata tracked per unique child serial to prevent double-binding across units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SerialBindingOwner {
    pub work_order_id: WorkOrderId,
    pub parent_serial: SerialNo,
    pub component_part: PartId,
    pub solid_name: String,
}

/// Result returned when binding a component barcode scan.
#[derive(Debug, Clone)]
pub struct GenealogyBindOutcome {
    pub link: GenealogyLink,
    pub events: Vec<EventEnvelope>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct GenealogyBoundPayload {
    pub link: GenealogyLink,
}

/// In-memory genealogy projection tracking parent-child birth certificates and enforcing
/// global uniqueness of bound serialized components.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GenealogyRegistry {
    links_by_parent: BTreeMap<SerialNo, Vec<GenealogyLink>>,
    bound_serials: BTreeMap<SerialNo, SerialBindingOwner>,
}

impl GenealogyRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.links_by_parent.clear();
        self.bound_serials.clear();
    }

    pub fn links_for_parent(&self, parent_serial: &SerialNo) -> &[GenealogyLink] {
        self.links_by_parent
            .get(parent_serial)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn links_for_work_order(&self, wo_id: &WorkOrderId) -> Vec<&GenealogyLink> {
        self.links_by_parent
            .values()
            .flatten()
            .filter(|l| &l.work_order_id == wo_id)
            .collect()
    }

    pub fn owner_of_serial(&self, child_serial: &SerialNo) -> Option<&SerialBindingOwner> {
        self.bound_serials.get(child_serial)
    }

    pub fn is_serial_bound(&self, child_serial: &SerialNo) -> bool {
        self.bound_serials.contains_key(child_serial)
    }

    /// Validates a component barcode scan against `order`'s BOM and global serial uniqueness,
    /// records the link, and persists `mes.genealogy_bound` to `store` using optimistic concurrency.
    #[allow(clippy::too_many_arguments)]
    pub fn bind_component_scan(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        order: &WorkOrder,
        parent_serial: &SerialNo,
        component_part: &PartId,
        child_lot_or_serial: ChildLotOrSerial,
        qty: Qty,
        solid_name: impl Into<String>,
        meta: ComponentScanMetadata,
        writer_id: &str,
        occurred_at: Option<DateTime<Utc>>,
    ) -> ErpResult<GenealogyBindOutcome> {
        self.bind_component_scan_with_expected(
            store,
            actor,
            order,
            parent_serial,
            component_part,
            child_lot_or_serial,
            qty,
            solid_name,
            meta,
            writer_id,
            occurred_at,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bind_component_scan_with_expected(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        order: &WorkOrder,
        parent_serial: &SerialNo,
        component_part: &PartId,
        child_lot_or_serial: ChildLotOrSerial,
        qty: Qty,
        solid_name: impl Into<String>,
        meta: ComponentScanMetadata,
        writer_id: &str,
        occurred_at: Option<DateTime<Utc>>,
        expected_plant_stream: Option<(&str, u64)>,
    ) -> ErpResult<GenealogyBindOutcome> {
        require_mes_permission(actor, &order.company, &order.plant)?;

        if parent_serial.as_str().trim().is_empty() {
            return Err(ErpError::Validation("parent_serial must not be empty".into()));
        }
        let solid_name = solid_name.into();
        if solid_name.trim().is_empty() {
            return Err(ErpError::Validation("solid_name must not be empty".into()));
        }
        if qty.value <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "genealogy bound qty must be positive".into(),
            ));
        }
        child_lot_or_serial.validate()?;

        // 1. Verify the scanned component belongs to this work order's BOM reservations
        //    and that its unit of measure is compatible with the reservation.
        let reservation = order
            .reservations
            .iter()
            .find(|r| &r.part_id == component_part)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "component '{}' does not belong to work order '{}' BOM",
                    component_part, order.id
                ))
            })?;
        let _converted = qty.convert_to(reservation.required_qty.unit)?;

        // 2. Prevent self-binding and duplicate serial double-binding across any parent unit.
        if let Some(child_sn) = child_lot_or_serial.serial_no() {
            if child_sn == parent_serial {
                return Err(ErpError::Validation(format!(
                    "cannot bind serial '{}' as a child of itself",
                    child_sn
                )));
            }
            if let Some(existing) = self.bound_serials.get(child_sn) {
                return Err(ErpError::Validation(format!(
                    "duplicate serial '{}': already bound to parent '{}' on work order '{}' (part '{}', solid '{}')",
                    child_sn,
                    existing.parent_serial,
                    existing.work_order_id,
                    existing.component_part,
                    existing.solid_name
                )));
            }
        }

        let bound_at = meta.bound_at.unwrap_or_else(Utc::now);
        let link = GenealogyLink {
            work_order_id: order.id.clone(),
            company: order.company.clone(),
            plant: order.plant.clone(),
            parent_serial: parent_serial.clone(),
            component_part: component_part.clone(),
            component_revision: meta.revision.unwrap_or_else(|| Revision::new("A")),
            component_description: meta
                .description
                .unwrap_or_else(|| format!("Component {}", component_part)),
            child_lot_or_serial,
            qty,
            solid_name,
            station_id: meta.station_id,
            routing_step_seq: meta.routing_step_seq,
            firmware_version: meta.firmware_version,
            calibration_cert: meta.calibration_cert,
            is_wear_part: meta.is_wear_part,
            recommended_service_hours: meta.recommended_service_hours,
            bound_by: actor.id.clone(),
            bound_at,
        };

        let (stream_id, expected_ver) = match expected_plant_stream {
            Some((ps, ver)) => (ps.to_string(), Some(ver)),
            None => match link.child_lot_or_serial.serial_no() {
                Some(child_sn) => (format!("serial:{child_sn}"), Some(0u64)),
                None => (order.id.as_str().to_string(), None),
            },
        };
        let mut ev = EventEnvelope::new(
            order.company.clone(),
            Some(order.plant.clone()),
            actor.id.clone(),
            writer_id,
            "mes",
            &stream_id,
            "mes.genealogy_bound",
            serde_json::to_value(GenealogyBoundPayload { link: link.clone() })?,
        );
        if let Some(sha) = &order.git_commit {
            ev = ev.with_git_commit(sha.clone());
        }
        if let Some(ts) = occurred_at {
            ev = ev.with_occurred_at(ts);
        }
        let appended = match expected_ver {
            Some(ver) => store.append_expected("mes", &stream_id, ver, &[ev])?,
            None => store.append(&[ev])?,
        };
        self.apply_replayed_link(link.clone());

        Ok(GenealogyBindOutcome {
            link,
            events: appended,
        })
    }

    pub(crate) fn apply_replayed_link(&mut self, link: GenealogyLink) {
        if let Some(child_sn) = link.child_lot_or_serial.serial_no() {
            if self.bound_serials.contains_key(child_sn) {
                return;
            }
            self.bound_serials.insert(
                child_sn.clone(),
                SerialBindingOwner {
                    work_order_id: link.work_order_id.clone(),
                    parent_serial: link.parent_serial.clone(),
                    component_part: link.component_part.clone(),
                    solid_name: link.solid_name.clone(),
                },
            );
        }
        self.links_by_parent
            .entry(link.parent_serial.clone())
            .or_default()
            .push(link);
    }

    /// Recursively constructs a frozen, validated [`bomcad_field::AsBuiltComponent`] tree
    /// for `parent_serial`, automatically expanding nested serialized sub-assemblies and
    /// preserving exact 3D `solid_names` for Field Digital Twin handoff.
    #[allow(clippy::too_many_arguments)]
    pub fn build_as_built_tree(
        &self,
        root_node_id: impl Into<String>,
        root_solid_names: Vec<String>,
        parent_part_id: PartId,
        parent_revision: Revision,
        parent_description: impl Into<String>,
        parent_serial: &SerialNo,
        parent_lot_id: Option<LotId>,
    ) -> ErpResult<AsBuiltComponent> {
        let root_node_id = root_node_id.into();
        let mut visited = BTreeSet::new();
        visited.insert(parent_serial.clone());

        let children = self.build_children_recursive(&root_node_id, parent_serial, &mut visited);

        let root = AsBuiltComponent::new(
            root_node_id,
            root_solid_names,
            parent_part_id,
            parent_revision,
            parent_description,
            Qty::each(1),
        )
        .with_lot_and_serial(parent_lot_id, Some(parent_serial.clone()))
        .with_children(children);

        root.validate()?;
        Ok(root)
    }

    fn build_children_recursive(
        &self,
        parent_path: &str,
        parent_serial: &SerialNo,
        visited: &mut BTreeSet<SerialNo>,
    ) -> Vec<AsBuiltComponent> {
        let Some(links) = self.links_by_parent.get(parent_serial) else {
            return Vec::new();
        };

        let mut out = Vec::with_capacity(links.len());
        let mut seen_paths: BTreeMap<String, usize> = BTreeMap::new();

        for link in links {
            let base_path = format!("{parent_path}/{}", link.solid_name);
            let count = seen_paths.entry(base_path.clone()).or_insert(0);
            *count += 1;
            let node_id = if *count == 1 {
                base_path
            } else {
                format!("{parent_path}/{}#{}", link.solid_name, *count)
            };

            let nested_children = match link.child_lot_or_serial.serial_no() {
                Some(child_sn) if visited.insert(child_sn.clone()) => {
                    let kids = self.build_children_recursive(&node_id, child_sn, visited);
                    visited.remove(child_sn);
                    kids
                }
                _ => Vec::new(),
            };

            let mut comp = AsBuiltComponent::new(
                node_id,
                vec![link.solid_name.clone()],
                link.component_part.clone(),
                link.component_revision.clone(),
                link.component_description.clone(),
                link.qty,
            )
            .with_lot_and_serial(
                link.child_lot_or_serial.lot_id().cloned(),
                link.child_lot_or_serial.serial_no().cloned(),
            )
            .with_firmware_and_calibration(
                link.firmware_version.clone(),
                link.calibration_cert.clone(),
            )
            .with_children(nested_children);

            if link.is_wear_part {
                comp = comp.as_wear_part(link.recommended_service_hours);
            }
            out.push(comp);
        }

        out
    }
}
