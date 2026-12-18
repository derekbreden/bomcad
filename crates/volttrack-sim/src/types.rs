use std::collections::BTreeMap;
use std::path::PathBuf;

use bomcad_ecm::{BlastRadiusReport, Eco};
use bomcad_erp_core::{
    CompanyCode, CompanyProfile, Currency, FxRate, FxTable, Money, PartId, PlantId, PlantProfile,
    Unit,
};
use bomcad_eto::{EarnedValueMetrics, EtoProject};
use bomcad_field::{InstalledAsset, SupersessionMap};
use bomcad_finance::ConsolidationReport;
use bomcad_ledger::{InventoryClass, LedgerPolicy, PartValuationConfig, ValuationMethod};
use bomcad_mrp::MrpInput;
use bomcad_ops::{Routing, WorkCenter, WorkOrder};
use bomcad_procure::{PurchaseOrder, Vendor};
use bomcad_sales::{SalesOrder, TransferLane};
use bomcad_sap_bridge::{
    AnomalyCategory, AuditSummary, AvcMigrationReport, CanonicalPart, FederatedEntity,
    FederationAuditReport, FederationStats, IntercompanyOrderLink, PlantMrpProfile,
    RescueTransferPlan, ShadowAnomaly, UnifiedBomEdge, UnifiedEntityGraph,
    UnifiedProductionOrder, UnifiedPurchaseOrder, UnifiedRouting, UnifiedSalesOrder,
    UnifiedStockPosition, VariantDep, VariantTableRow,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Configuration for running the VoltTrack Motion Systems 12-month fiscal-year simulation.
#[derive(Debug, Clone)]
pub struct SimulationConfig {
    /// Target workspace directory to generate (`bomcad.toml`, `parts.json`, `cad/`, `fiscal-year.sqlite`, `compliance/`, `sap/`, `state/`).
    pub out_dir: PathBuf,
    /// Fiscal year to simulate (defaults to `2026`).
    pub fiscal_year: i32,
}

impl SimulationConfig {
    pub fn new(out_dir: impl Into<PathBuf>) -> Self {
        Self {
            out_dir: out_dir.into(),
            fiscal_year: 2026,
        }
    }
}

/// Before/after 3D CAD mesh filenames associated with an Engineering Change Order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoMeshPair {
    pub before_mesh: String,
    pub after_mesh: String,
}

/// Canonical compliance artifact validation record persisted in `state/erp_state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComplianceRecord {
    pub id: String,
    pub jurisdiction: String,
    pub format: String,
    pub filename: String,
    pub invoice_id: String,
    pub company: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fiscal_uuid: Option<String>,
    pub valid: bool,
    pub validator: String,
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub summary: String,
}

/// Top-level fiscal-year summary persisted inside `state/erp_state.json` (SERVER-API-CONTRACT §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiscalYearSummary {
    pub months_closed: usize,
    pub total_events: usize,
    pub consolidation_currency: String,
    pub consolidation_balanced: bool,
    pub intercompany_eliminations_count: usize,
    pub compliance_passed: usize,
    pub compliance_total: usize,
    pub sap_anomalies_detected: usize,
    pub cpq_verified_quotes: usize,
    pub cpq_blocked_clashes: usize,
}

/// Canonical operational snapshot persisted at `<workspace>/state/erp_state.json`
/// matching `docs/architecture/SERVER-API-CONTRACT.md` §3.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErpStateSnapshot {
    pub schema_version: u32,
    pub workspace_name: String,
    pub fiscal_year: i32,
    pub companies: Vec<CompanyProfile>,
    pub plants: Vec<PlantProfile>,
    #[serde(with = "fx_table_serde")]
    pub fx_table: FxTable,
    #[serde(with = "ledger_policy_map_serde")]
    pub valuation_policies: BTreeMap<String, LedgerPolicy>,
    pub work_centers: Vec<WorkCenter>,
    pub routings: Vec<Routing>,
    pub work_orders: Vec<WorkOrder>,
    pub vendors: Vec<Vendor>,
    pub purchase_orders: Vec<PurchaseOrder>,
    pub mrp_input: MrpInput,
    pub eto_projects: Vec<EtoProject>,
    pub sales_orders: Vec<SalesOrder>,
    pub transfer_lanes: Vec<TransferLane>,
    pub ecos: Vec<Eco>,
    pub eco_blast_reports: Vec<BlastRadiusReport>,
    pub eco_meshes: BTreeMap<String, EcoMeshPair>,
    pub field_assets: Vec<InstalledAsset>,
    pub supersessions: SupersessionMap,
    pub spare_prices: BTreeMap<String, Money>,
    #[serde(with = "sap_audit_serde")]
    pub sap_audit: FederationAuditReport,
    pub compliance_records: Vec<ComplianceRecord>,
    pub fiscal_year_summary: FiscalYearSummary,
}

/// Per-entity year-end reconciliation summary returned in [`SimulationReport`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityCloseSummary {
    pub company: CompanyCode,
    pub functional_currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub trial_balance_debits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub trial_balance_credits: Decimal,
    pub trial_balance_balanced: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_assets: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_liabilities: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_equity: Decimal,
    pub balance_sheet_balanced: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_income: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub stock_subledger_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub stock_gl_value: Decimal,
    pub stock_reconciled: bool,
    pub cash_flow_reconciles_to_gl: bool,
    pub closed_periods: usize,
}

/// Summary of the field-service 3D solid pick spare-parts resolution test executed during the simulation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldPickSummary {
    pub asset_serial_no: String,
    pub picked_solid: String,
    pub original_part_id: String,
    pub resolved_part_id: String,
    pub supersession_hops: usize,
    pub adapter_kits: Vec<String>,
    pub quote_id: String,
    pub quote_total: Money,
}

/// Complete report returned by [`crate::run_simulation`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimulationReport {
    pub out_dir: PathBuf,
    pub workspace_name: String,
    pub fiscal_year: i32,
    pub summary: FiscalYearSummary,
    pub entity_summaries: Vec<EntityCloseSummary>,
    pub consolidation_report: ConsolidationReport,
    pub mesh_files: Vec<String>,
    pub compliance_records: Vec<ComplianceRecord>,
    pub sap_anomalies_by_category: BTreeMap<AnomalyCategory, usize>,
    pub sap_rescue_plans_count: usize,
    pub eto_evm: EarnedValueMetrics,
    pub field_pick: FieldPickSummary,
    pub overbilled_invoice_blocked: bool,
    pub quality_ncr_id: String,
    pub quality_capa_id: String,
    pub mrp_planned_orders_count: usize,
    #[serde(default)]
    pub pdf_docs: Vec<String>,
    #[serde(default)]
    pub wire_files: Vec<String>,
    #[serde(default)]
    pub wms_bins_count: usize,
    #[serde(default)]
    pub mes_stations_count: usize,
    #[serde(default)]
    pub pm_equipment_count: usize,
    #[serde(default)]
    pub pm_due_orders_count: usize,
}

// ============================================================================
// Lossless JSON Serde Adapters for Upstream Tuple-Keyed BTreeMaps
// ============================================================================
// `bomcad_erp_core::FxTable` and `bomcad_sap_bridge::UnifiedEntityGraph` store
// tuple-keyed `BTreeMap`s which `serde_json` rejects with "key must be a string".
// These adapters preserve 100% of fields losslessly in canonical JSON arrays.

pub mod fx_table_serde {
    use super::*;
    use serde::ser::{
        self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
        SerializeTupleStruct, SerializeTupleVariant,
    };

    #[derive(Debug, Serialize, Deserialize)]
    struct FxTableWire {
        rates: Vec<FxRate>,
    }

    pub fn serialize<S: Serializer>(fx: &FxTable, serializer: S) -> Result<S::Ok, S::Error> {
        let rates = extract_fx_rates(fx).map_err(ser::Error::custom)?;
        FxTableWire { rates }.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<FxTable, D::Error> {
        let wire = FxTableWire::deserialize(deserializer)?;
        let mut fx = FxTable::new();
        for rate in wire.rates {
            fx.insert(rate).map_err(serde::de::Error::custom)?;
        }
        Ok(fx)
    }

    fn extract_fx_rates(fx: &FxTable) -> Result<Vec<FxRate>, String> {
        let mut out = Vec::new();
        fx.serialize(FxStructExtractor { out: &mut out })?;
        Ok(out)
    }

    #[derive(Debug)]
    struct ExtractErr(String);
    impl std::fmt::Display for ExtractErr {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }
    impl std::error::Error for ExtractErr {}
    impl ser::Error for ExtractErr {
        fn custom<T: std::fmt::Display>(msg: T) -> Self {
            Self(msg.to_string())
        }
    }
    impl From<ExtractErr> for String {
        fn from(e: ExtractErr) -> Self {
            e.0
        }
    }

    struct Discard;
    impl Serializer for Discard {
        type Ok = ();
        type Error = ExtractErr;
        type SerializeSeq = Self;
        type SerializeTuple = Self;
        type SerializeTupleStruct = Self;
        type SerializeTupleVariant = Self;
        type SerializeMap = Self;
        type SerializeStruct = Self;
        type SerializeStructVariant = Self;
        fn serialize_bool(self, _: bool) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_i8(self, _: i8) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_i16(self, _: i16) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_i32(self, _: i32) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_i64(self, _: i64) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_u8(self, _: u8) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_u16(self, _: u16) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_u32(self, _: u32) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_u64(self, _: u64) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_f32(self, _: f32) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_f64(self, _: f64) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_char(self, _: char) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_str(self, _: &str) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_bytes(self, _: &[u8]) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_none(self) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_some<T: ?Sized + Serialize>(self, v: &T) -> Result<(), ExtractErr> { v.serialize(self) }
        fn serialize_unit(self) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_unit_struct(self, _: &'static str) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_unit_variant(self, _: &'static str, _: u32, _: &'static str) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_newtype_struct<T: ?Sized + Serialize>(self, _: &'static str, v: &T) -> Result<(), ExtractErr> { v.serialize(self) }
        fn serialize_newtype_variant<T: ?Sized + Serialize>(self, _: &'static str, _: u32, _: &'static str, v: &T) -> Result<(), ExtractErr> { v.serialize(self) }
        fn serialize_seq(self, _: Option<usize>) -> Result<Self, ExtractErr> { Ok(Self) }
        fn serialize_tuple(self, _: usize) -> Result<Self, ExtractErr> { Ok(Self) }
        fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self, ExtractErr> { Ok(Self) }
        fn serialize_tuple_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self, ExtractErr> { Ok(Self) }
        fn serialize_map(self, _: Option<usize>) -> Result<Self, ExtractErr> { Ok(Self) }
        fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self, ExtractErr> { Ok(Self) }
        fn serialize_struct_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self, ExtractErr> { Ok(Self) }
    }
    impl SerializeSeq for Discard {
        type Ok = (); type Error = ExtractErr;
        fn serialize_element<T: ?Sized + Serialize>(&mut self, _: &T) -> Result<(), ExtractErr> { Ok(()) }
        fn end(self) -> Result<(), ExtractErr> { Ok(()) }
    }
    impl SerializeTuple for Discard {
        type Ok = (); type Error = ExtractErr;
        fn serialize_element<T: ?Sized + Serialize>(&mut self, _: &T) -> Result<(), ExtractErr> { Ok(()) }
        fn end(self) -> Result<(), ExtractErr> { Ok(()) }
    }
    impl SerializeTupleStruct for Discard {
        type Ok = (); type Error = ExtractErr;
        fn serialize_field<T: ?Sized + Serialize>(&mut self, _: &T) -> Result<(), ExtractErr> { Ok(()) }
        fn end(self) -> Result<(), ExtractErr> { Ok(()) }
    }
    impl SerializeTupleVariant for Discard {
        type Ok = (); type Error = ExtractErr;
        fn serialize_field<T: ?Sized + Serialize>(&mut self, _: &T) -> Result<(), ExtractErr> { Ok(()) }
        fn end(self) -> Result<(), ExtractErr> { Ok(()) }
    }
    impl SerializeMap for Discard {
        type Ok = (); type Error = ExtractErr;
        fn serialize_key<T: ?Sized + Serialize>(&mut self, _: &T) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_value<T: ?Sized + Serialize>(&mut self, _: &T) -> Result<(), ExtractErr> { Ok(()) }
        fn end(self) -> Result<(), ExtractErr> { Ok(()) }
    }
    impl SerializeStruct for Discard {
        type Ok = (); type Error = ExtractErr;
        fn serialize_field<T: ?Sized + Serialize>(&mut self, _: &'static str, _: &T) -> Result<(), ExtractErr> { Ok(()) }
        fn end(self) -> Result<(), ExtractErr> { Ok(()) }
    }
    impl SerializeStructVariant for Discard {
        type Ok = (); type Error = ExtractErr;
        fn serialize_field<T: ?Sized + Serialize>(&mut self, _: &'static str, _: &T) -> Result<(), ExtractErr> { Ok(()) }
        fn end(self) -> Result<(), ExtractErr> { Ok(()) }
    }

    struct FxMapExtractor<'a> {
        out: &'a mut Vec<FxRate>,
    }
    impl<'a> SerializeMap for FxMapExtractor<'a> {
        type Ok = ();
        type Error = ExtractErr;
        fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), ExtractErr> {
            key.serialize(Discard)
        }
        fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), ExtractErr> {
            let v = serde_json::to_value(value).map_err(|e| ExtractErr(e.to_string()))?;
            let rate: FxRate = serde_json::from_value(v).map_err(|e| ExtractErr(e.to_string()))?;
            self.out.push(rate);
            Ok(())
        }
        fn end(self) -> Result<(), ExtractErr> {
            Ok(())
        }
    }

    struct FxFieldExtractor<'a> {
        out: &'a mut Vec<FxRate>,
    }
    impl<'a> Serializer for FxFieldExtractor<'a> {
        type Ok = ();
        type Error = ExtractErr;
        type SerializeSeq = Discard;
        type SerializeTuple = Discard;
        type SerializeTupleStruct = Discard;
        type SerializeTupleVariant = Discard;
        type SerializeMap = FxMapExtractor<'a>;
        type SerializeStruct = Discard;
        type SerializeStructVariant = Discard;
        fn serialize_bool(self, _: bool) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_i8(self, _: i8) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_i16(self, _: i16) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_i32(self, _: i32) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_i64(self, _: i64) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_u8(self, _: u8) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_u16(self, _: u16) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_u32(self, _: u32) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_u64(self, _: u64) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_f32(self, _: f32) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_f64(self, _: f64) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_char(self, _: char) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_str(self, _: &str) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_bytes(self, _: &[u8]) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_none(self) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_some<T: ?Sized + Serialize>(self, v: &T) -> Result<(), ExtractErr> { v.serialize(self) }
        fn serialize_unit(self) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_unit_struct(self, _: &'static str) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_unit_variant(self, _: &'static str, _: u32, _: &'static str) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_newtype_struct<T: ?Sized + Serialize>(self, _: &'static str, v: &T) -> Result<(), ExtractErr> { v.serialize(self) }
        fn serialize_newtype_variant<T: ?Sized + Serialize>(self, _: &'static str, _: u32, _: &'static str, v: &T) -> Result<(), ExtractErr> { v.serialize(self) }
        fn serialize_seq(self, _: Option<usize>) -> Result<Discard, ExtractErr> { Ok(Discard) }
        fn serialize_tuple(self, _: usize) -> Result<Discard, ExtractErr> { Ok(Discard) }
        fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Discard, ExtractErr> { Ok(Discard) }
        fn serialize_tuple_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Discard, ExtractErr> { Ok(Discard) }
        fn serialize_map(self, _: Option<usize>) -> Result<FxMapExtractor<'a>, ExtractErr> {
            Ok(FxMapExtractor { out: self.out })
        }
        fn serialize_struct(self, _: &'static str, _: usize) -> Result<Discard, ExtractErr> { Ok(Discard) }
        fn serialize_struct_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Discard, ExtractErr> { Ok(Discard) }
    }

    struct FxStructExtractor<'a> {
        out: &'a mut Vec<FxRate>,
    }
    impl<'a> SerializeStruct for FxStructExtractor<'a> {
        type Ok = ();
        type Error = ExtractErr;
        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            value: &T,
        ) -> Result<(), ExtractErr> {
            if key == "rates" {
                value.serialize(FxFieldExtractor { out: self.out })
            } else {
                value.serialize(Discard)
            }
        }
        fn end(self) -> Result<(), ExtractErr> {
            Ok(())
        }
    }
    impl<'a> Serializer for FxStructExtractor<'a> {
        type Ok = ();
        type Error = ExtractErr;
        type SerializeSeq = Discard;
        type SerializeTuple = Discard;
        type SerializeTupleStruct = Discard;
        type SerializeTupleVariant = Discard;
        type SerializeMap = Discard;
        type SerializeStruct = FxStructExtractor<'a>;
        type SerializeStructVariant = Discard;
        fn serialize_bool(self, _: bool) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_i8(self, _: i8) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_i16(self, _: i16) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_i32(self, _: i32) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_i64(self, _: i64) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_u8(self, _: u8) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_u16(self, _: u16) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_u32(self, _: u32) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_u64(self, _: u64) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_f32(self, _: f32) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_f64(self, _: f64) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_char(self, _: char) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_str(self, _: &str) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_bytes(self, _: &[u8]) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_none(self) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_some<T: ?Sized + Serialize>(self, v: &T) -> Result<(), ExtractErr> { v.serialize(self) }
        fn serialize_unit(self) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_unit_struct(self, _: &'static str) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_unit_variant(self, _: &'static str, _: u32, _: &'static str) -> Result<(), ExtractErr> { Ok(()) }
        fn serialize_newtype_struct<T: ?Sized + Serialize>(self, _: &'static str, v: &T) -> Result<(), ExtractErr> { v.serialize(self) }
        fn serialize_newtype_variant<T: ?Sized + Serialize>(self, _: &'static str, _: u32, _: &'static str, v: &T) -> Result<(), ExtractErr> { v.serialize(self) }
        fn serialize_seq(self, _: Option<usize>) -> Result<Discard, ExtractErr> { Ok(Discard) }
        fn serialize_tuple(self, _: usize) -> Result<Discard, ExtractErr> { Ok(Discard) }
        fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Discard, ExtractErr> { Ok(Discard) }
        fn serialize_tuple_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Discard, ExtractErr> { Ok(Discard) }
        fn serialize_map(self, _: Option<usize>) -> Result<Discard, ExtractErr> { Ok(Discard) }
        fn serialize_struct(self, _: &'static str, _: usize) -> Result<FxStructExtractor<'a>, ExtractErr> {
            Ok(self)
        }
        fn serialize_struct_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Discard, ExtractErr> { Ok(Discard) }
    }
}

pub mod ledger_policy_map_serde {
    use super::*;

    #[derive(Debug, Serialize, Deserialize)]
    struct LedgerPolicyWire {
        default_currency: Currency,
        default_base_unit: Unit,
        default_valuation: ValuationMethod,
        default_inventory_class: InventoryClass,
        writer_id: String,
        parts: BTreeMap<PartId, PartValuationConfig>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        company_parts: BTreeMap<CompanyCode, BTreeMap<PartId, PartValuationConfig>>,
        company_currencies: BTreeMap<CompanyCode, Currency>,
        #[serde(with = "fx_table_serde")]
        fx_table: FxTable,
    }

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<String, LedgerPolicy>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let wire: BTreeMap<String, LedgerPolicyWire> = map
            .iter()
            .map(|(k, p)| {
                let mut company_parts: BTreeMap<CompanyCode, BTreeMap<PartId, PartValuationConfig>> =
                    BTreeMap::new();
                for ((co, pid), cfg) in &p.company_parts {
                    company_parts
                        .entry(co.clone())
                        .or_default()
                        .insert(pid.clone(), cfg.clone());
                }
                (
                    k.clone(),
                    LedgerPolicyWire {
                        default_currency: p.default_currency,
                        default_base_unit: p.default_base_unit,
                        default_valuation: p.default_valuation,
                        default_inventory_class: p.default_inventory_class,
                        writer_id: p.writer_id.clone(),
                        parts: p.parts.clone(),
                        company_parts,
                        company_currencies: p.company_currencies.clone(),
                        fx_table: p.fx_table.clone(),
                    },
                )
            })
            .collect();
        wire.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<String, LedgerPolicy>, D::Error> {
        let wire = BTreeMap::<String, LedgerPolicyWire>::deserialize(deserializer)?;
        Ok(wire
            .into_iter()
            .map(|(k, w)| {
                let mut company_parts = BTreeMap::new();
                for (co, by_part) in w.company_parts {
                    for (pid, cfg) in by_part {
                        company_parts.insert((co.clone(), pid), cfg);
                    }
                }
                (
                    k,
                    LedgerPolicy {
                        default_currency: w.default_currency,
                        default_base_unit: w.default_base_unit,
                        default_valuation: w.default_valuation,
                        default_inventory_class: w.default_inventory_class,
                        writer_id: w.writer_id,
                        parts: w.parts,
                        company_parts,
                        company_currencies: w.company_currencies,
                        fx_table: w.fx_table,
                    },
                )
            })
            .collect())
    }
}

pub mod sap_audit_serde {
    use super::*;

    #[derive(Debug, Serialize, Deserialize)]
    struct SkuCrosswalkEntry {
        company: CompanyCode,
        local_sku: String,
        part_id: PartId,
    }

    #[derive(Debug, Serialize, Deserialize)]
    struct UnifiedBomGroup {
        company: CompanyCode,
        plant: PlantId,
        parent_part_id: PartId,
        edges: Vec<UnifiedBomEdge>,
    }

    #[derive(Debug, Serialize, Deserialize)]
    struct UnifiedEntityGraphWire {
        snapshot_id: String,
        as_of_date: NaiveDate,
        entities: BTreeMap<CompanyCode, FederatedEntity>,
        parts: BTreeMap<PartId, CanonicalPart>,
        sku_crosswalk: Vec<SkuCrosswalkEntry>,
        plant_mrp: Vec<PlantMrpProfile>,
        boms: Vec<UnifiedBomGroup>,
        routings: BTreeMap<String, UnifiedRouting>,
        stock_balances: Vec<UnifiedStockPosition>,
        purchase_orders: Vec<UnifiedPurchaseOrder>,
        sales_orders: Vec<UnifiedSalesOrder>,
        production_orders: Vec<UnifiedProductionOrder>,
        intercompany_links: Vec<IntercompanyOrderLink>,
        variant_tables: Vec<VariantTableRow>,
        variant_deps: Vec<VariantDep>,
        avc_migration: AvcMigrationReport,
        federation_stats: FederationStats,
    }

    #[derive(Debug, Serialize, Deserialize)]
    struct FederationAuditWire {
        graph: UnifiedEntityGraphWire,
        anomalies: Vec<ShadowAnomaly>,
        rescue_plans: Vec<RescueTransferPlan>,
        summary: AuditSummary,
    }

    pub fn serialize<S: Serializer>(
        report: &FederationAuditReport,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let g = &report.graph;
        let wire = FederationAuditWire {
            graph: UnifiedEntityGraphWire {
                snapshot_id: g.snapshot_id.clone(),
                as_of_date: g.as_of_date,
                entities: g.entities.clone(),
                parts: g.parts.clone(),
                sku_crosswalk: g
                    .sku_crosswalk
                    .iter()
                    .map(|((co, sku), part)| SkuCrosswalkEntry {
                        company: co.clone(),
                        local_sku: sku.clone(),
                        part_id: part.clone(),
                    })
                    .collect(),
                plant_mrp: g.plant_mrp.clone(),
                boms: g
                    .boms
                    .iter()
                    .map(|((co, pl, part), edges)| UnifiedBomGroup {
                        company: co.clone(),
                        plant: pl.clone(),
                        parent_part_id: part.clone(),
                        edges: edges.clone(),
                    })
                    .collect(),
                routings: g.routings.clone(),
                stock_balances: g.stock_balances.clone(),
                purchase_orders: g.purchase_orders.clone(),
                sales_orders: g.sales_orders.clone(),
                production_orders: g.production_orders.clone(),
                intercompany_links: g.intercompany_links.clone(),
                variant_tables: g.variant_tables.clone(),
                variant_deps: g.variant_deps.clone(),
                avc_migration: g.avc_migration.clone(),
                federation_stats: g.federation_stats.clone(),
            },
            anomalies: report.anomalies.clone(),
            rescue_plans: report.rescue_plans.clone(),
            summary: report.summary.clone(),
        };
        wire.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<FederationAuditReport, D::Error> {
        let wire = FederationAuditWire::deserialize(deserializer)?;
        let g = wire.graph;
        Ok(FederationAuditReport {
            graph: UnifiedEntityGraph {
                snapshot_id: g.snapshot_id,
                as_of_date: g.as_of_date,
                entities: g.entities,
                parts: g.parts,
                sku_crosswalk: g
                    .sku_crosswalk
                    .into_iter()
                    .map(|e| ((e.company, e.local_sku), e.part_id))
                    .collect(),
                plant_mrp: g.plant_mrp,
                boms: g
                    .boms
                    .into_iter()
                    .map(|b| ((b.company, b.plant, b.parent_part_id), b.edges))
                    .collect(),
                routings: g.routings,
                stock_balances: g.stock_balances,
                purchase_orders: g.purchase_orders,
                sales_orders: g.sales_orders,
                production_orders: g.production_orders,
                intercompany_links: g.intercompany_links,
                variant_tables: g.variant_tables,
                variant_deps: g.variant_deps,
                avc_migration: g.avc_migration,
                federation_stats: g.federation_stats,
            },
            anomalies: wire.anomalies,
            rescue_plans: wire.rescue_plans,
            summary: wire.summary,
        })
    }
}
