//! Canonical typed HANA sandbox schemas: Coverage Scorecard, 100% Column Lineage,
//! Custom `Z*` Table rows, Sandbox Delta & Source Comparison, and hydrated domain projections.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use bomcad_erp_core::Currency;

use crate::hana::basis::{MarmConversion, ResolvedFxRate, SapMaterialStatusRule, SapOrgTopology};
use crate::hana::source::HanaSourceKind;

// ============================================================================
// Import Options, Report & Dual-Write Counts
// ============================================================================

/// Configuration controlling a single SAP HANA read-only sandbox ingestion run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HanaImportOptions {
    /// Target SAP client (`MANDT` / `RCLNT`, e.g. `"100"`). Rows from other clients are isolated.
    pub mandt: String,
    /// Reference valuation / shelf-life / aging date (e.g. `2026-06-15`).
    pub as_of_date: NaiveDate,
    /// When `true`, deterministically HMAC-masks PII (`BUT0BK.IBAN`, `DFKKBPTAXNUM.TAXNUM`, `ADR6.SMTP_ADDR`, etc.).
    pub mask_pii: bool,
    /// Optional explicit per-sandbox HMAC secret key; falls back to `sandbox_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pii_secret_key: Option<String>,
    /// Logical sandbox identifier (e.g. `"brenner-kessler-bkq"`).
    pub sandbox_id: String,
    /// SAP Exchange Rate Type (`KURST`, defaults to `"M"` standard average rate).
    pub target_kurst: String,
    /// When `true`, commits atomically into `TenantDb` (`MasterStore`, `EventStore`, `HanaSandboxStore`).
    /// When `false`, performs a dry-run analysis and returns the full scorecard & checksums without mutating `TenantDb`.
    pub commit: bool,
}

impl Default for HanaImportOptions {
    fn default() -> Self {
        Self {
            mandt: "100".to_string(),
            as_of_date: NaiveDate::from_ymd_opt(2026, 6, 15).expect("valid default as_of_date"),
            mask_pii: true,
            pii_secret_key: None,
            sandbox_id: "brenner-kessler-bkq".to_string(),
            target_kurst: "M".to_string(),
            commit: true,
        }
    }
}

/// Exact counts of records committed across all 3 persistent `TenantDb` layers during atomic ingestion.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DualWriteCounts {
    pub companies: usize,
    pub plants: usize,
    pub accounts: usize,
    pub business_partners: usize,
    pub customers: usize,
    pub vendors: usize,
    pub items: usize,
    pub boms: usize,
    pub routings: usize,
    pub work_centers: usize,
    pub fixed_assets: usize,
    pub sales_orders: usize,
    pub purchase_orders: usize,
    pub work_orders: usize,
    pub stock_events: usize,
    pub journal_entries_0l: usize,
    pub journal_entries_2l: usize,
    pub lineage_records: usize,
    pub custom_table_rows: usize,
}

/// Complete report returned by [`crate::hana::ingest_hana_sandbox`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HanaImportReport {
    pub run_id: String,
    pub sandbox_id: String,
    pub source_kind: HanaSourceKind,
    pub source_label: String,
    pub mandt: String,
    pub as_of_date: NaiveDate,
    pub pii_masked: bool,
    pub committed: bool,
    pub imported_at: DateTime<Utc>,
    pub scorecard: CoverageScorecard,
    pub dual_write_counts: DualWriteCounts,
    pub checksums: BaselineChecksums,
}

// ============================================================================
// Coverage Scorecard & Tie-Out Checks
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableMappingStatus {
    MappedFirstClass,
    PreservedCustomZ,
    PreservedRaw,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableCoverageEntry {
    pub sap_table: String,
    pub domain: String,
    pub mapping_status: TableMappingStatus,
    pub rows_source_total: usize,
    pub rows_filtered_other_clients: usize,
    pub rows_imported: usize,
    pub columns_total: usize,
    pub columns_mapped: usize,
    pub columns_extension_zz: usize,
    pub columns_preserved_raw: usize,
    pub target_entities: Vec<String>,
    pub ui_destinations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_need_note: Option<String>,
    pub column_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnmappedTableNote {
    pub sap_table: String,
    pub rows_preserved_raw: usize,
    pub columns_preserved_raw: usize,
    pub is_custom_z: bool,
    pub business_need_note: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TieOutChecks {
    pub acdoca_0l_balanced: bool,
    pub acdoca_2l_balanced: bool,
    pub mbew_mard_tieout: bool,
    pub jpy_tcurx_verified: bool,
    pub mandt_isolated: bool,
    pub excluded_clients: Vec<String>,
    pub decoy_rows_filtered: usize,
    pub notes: Vec<String>,
}

/// Transparent table-by-table and column-by-column import coverage scorecard proving zero silent drops.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoverageScorecard {
    pub tables_discovered: usize,
    pub tables_imported: usize,
    pub tables_mapped_first_class: usize,
    pub tables_custom_z: usize,
    pub tables_preserved_raw: usize,
    pub tables_unmapped: Vec<UnmappedTableNote>,
    pub columns_discovered: usize,
    pub columns_mapped_first_class: usize,
    pub columns_preserved_as_extensions: usize,
    pub columns_silently_dropped: usize,
    pub column_coverage_pct: f64,
    pub mandt: String,
    pub pii_masked: bool,
    pub tie_out_checks: TieOutChecks,
    pub table_entries: Vec<TableCoverageEntry>,
}

// ============================================================================
// Column Lineage, ZZ_* Extension Search & Custom Z* Tables
// ============================================================================

/// Lossless SAP source lineage record attached to any imported entity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnLineageRecord {
    pub entity_kind: String,
    pub entity_id: String,
    pub sap_table: String,
    pub sap_key: String,
    pub mandt: String,
    pub pii_masked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scaling_note: Option<String>,
    pub raw_columns: BTreeMap<String, String>,
    pub zz_extensions: BTreeMap<String, String>,
}

/// One search match across persisted `ZZ_*` append fields or custom `Z*` tables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionSearchHit {
    pub source_kind: String,
    pub sap_table: String,
    pub entity_kind: String,
    pub entity_id: String,
    pub sap_key: String,
    pub matched_field: String,
    pub matched_value: String,
    pub zz_extensions: BTreeMap<String, String>,
    pub row_preview: BTreeMap<String, String>,
}

/// One preserved raw row from a custom `Z*` or non-first-class table in `hana_custom_tables`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomTableRowRecord {
    pub sap_table: String,
    pub row_index: usize,
    pub sap_key: String,
    pub mandt: String,
    pub pii_masked: bool,
    pub columns: BTreeMap<String, String>,
}

// ============================================================================
// Baseline Checksums, Sandbox Deltas & Compare vs. Source
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerChecksum {
    pub ledger: String,
    pub company: String,
    pub currency: String,
    pub doc_count: usize,
    pub line_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub delta: Decimal,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineChecksums {
    pub acdoca_by_ledger_company: BTreeMap<String, LedgerChecksum>,
    pub stock_qty_by_company_bucket: BTreeMap<String, String>,
    pub po_net_total_by_currency: BTreeMap<String, String>,
    pub so_net_total_by_currency: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jpy_po_sample_total: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jpy_ap_invoice_total: Option<String>,
    pub manifest_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SandboxDelta {
    pub delta_id: String,
    pub run_id: String,
    pub entity_kind: String,
    pub entity_id: String,
    pub action: String,
    pub summary: String,
    pub before_json: Value,
    pub after_json: Value,
    pub actor_id: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceParityCheck {
    pub metric: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    pub source_value: String,
    pub sandbox_value: String,
    pub variance: String,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceCompareReport {
    pub run_id: String,
    pub sandbox_id: String,
    pub source_label: String,
    pub mandt: String,
    pub ingestion_variance_zero: bool,
    pub parity_checks: Vec<SourceParityCheck>,
    pub local_delta_count: usize,
    pub local_deltas: Vec<SandboxDelta>,
}

// ============================================================================
// Hydrated SAP Domain Projections (SD, MM/Inventory, MRP, Procure, FI/CO/AA/ML, PLM)
// ============================================================================

/// Domain projection keys persisted in `hana_domain_projections`.
pub mod domain_keys {
    pub const BASIS_ORG: &str = "basis_org";
    pub const BUSINESS_PARTNERS: &str = "business_partners";
    pub const SALES_SD: &str = "sales_sd";
    pub const INVENTORY_MMBE: &str = "inventory_mmbe";
    pub const MRP_BOM: &str = "mrp_bom";
    pub const PROCURE_MM: &str = "procure_mm";
    pub const FINANCE_FI: &str = "finance_fi";
    pub const ENGINEERING_PLM: &str = "engineering_plm";

    pub const ALL: [&str; 8] = [
        BASIS_ORG,
        BUSINESS_PARTNERS,
        SALES_SD,
        INVENTORY_MMBE,
        MRP_BOM,
        PROCURE_MM,
        FINANCE_FI,
        ENGINEERING_PLM,
    ];
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HanaBasisOrgProjection {
    pub mandt: String,
    pub as_of_date: NaiveDate,
    pub topology: SapOrgTopology,
    pub tcurx: BTreeMap<String, u8>,
    pub fx_rates: Vec<ResolvedFxRate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaBusinessPartnerView {
    pub bp_id: String,
    pub raw_partner: String,
    pub name: String,
    pub roles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_kunnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_lifnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_iso2: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iban: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_num: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub pii_masked: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanaBusinessPartnerProjection {
    pub partners: Vec<HanaBusinessPartnerView>,
}

// ---- SD ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaPartnerRole {
    pub parvw: String,
    pub role_label: String,
    pub partner_id: String,
    pub name: String,
    pub city: String,
    pub country_iso2: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaPricingCondition {
    pub stunr: String,
    pub kschl: String,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency_or_unit: String,
    pub is_statistical: bool,
    pub is_inactive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaScheduleLine {
    pub etenr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_date: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub ordered_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub confirmed_qty: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaDocFlowEdge {
    pub preceding_doc: String,
    pub preceding_type: String,
    pub preceding_label: String,
    pub subsequent_doc: String,
    pub subsequent_type: String,
    pub subsequent_label: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub value: Decimal,
    pub currency: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaSalesLineView {
    pub posnr: String,
    pub matnr: String,
    pub description: String,
    pub werks: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub ordered_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub shipped_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_qty: Decimal,
    pub uom: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_value: Decimal,
    pub pstyv: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abgru: Option<String>,
    pub is_rejected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_block_lifsk: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cuobj: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zz_tag_no: Option<String>,
    pub schedule_lines: Vec<HanaScheduleLine>,
    pub pricing_conditions: Vec<HanaPricingCondition>,
    #[serde(with = "rust_decimal::serde::str")]
    pub pricing_net_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub vprs_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub contribution_margin_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub contribution_margin_pct: Decimal,
    pub variant_characteristics: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaSalesOrderView {
    pub vbeln: String,
    pub auart: String,
    pub is_return: bool,
    pub is_credit_memo: bool,
    pub is_contract: bool,
    pub vkorg: String,
    pub company_code: String,
    pub sold_to_kunnr: String,
    pub sold_to_name: String,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_delivery_date: Option<NaiveDate>,
    pub knumv: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_doc_vgbel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_po: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incoterms: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_terms: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zz_end_use_project: Option<String>,
    pub credit_status_cmgst: String,
    pub credit_blocked: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub credit_limit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub credit_exposure: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub credit_over_limit: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_block_lifsk: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_block_faksk: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub active_backlog_total: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub disputed_amount: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub restocking_deduction: Option<Decimal>,
    pub partners: Vec<HanaPartnerRole>,
    pub lines: Vec<HanaSalesLineView>,
    pub document_flow: Vec<HanaDocFlowEdge>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanaSalesSdProjection {
    pub orders: Vec<HanaSalesOrderView>,
}

// ---- Inventory / MMBE 5-Way Special Stock & QM ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaStockBucketRow {
    pub company_code: String,
    pub plant: String,
    pub sloc: String,
    pub matnr: String,
    pub bucket_kind: String,
    pub special_stock_ind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_or_order_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vfdat: Option<NaiveDate>,
    pub expired: bool,
    pub nettable_for_mrp: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub uom: String,
    pub gl_account: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_value: Decimal,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qals_lot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zz_heat_lot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zz_mill_cert_url: Option<String>,
    pub sap_table: String,
    pub sap_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaInspectionLot {
    pub prueflos: String,
    pub werks: String,
    pub matnr: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub lot_qty: Decimal,
    pub uom: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_decision: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanaInventoryMmbeProjection {
    pub as_of_date: Option<NaiveDate>,
    pub stock_rows: Vec<HanaStockBucketRow>,
    pub inspection_lots: Vec<HanaInspectionLot>,
}

// ---- MRP / BOM / Quota / Source List ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaBomEdgeView {
    pub stlnr: String,
    pub parent_matnr: String,
    pub child_matnr: String,
    pub werks: String,
    pub posnr: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_per: Decimal,
    pub uom: String,
    pub is_phantom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_item_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_strategy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_priority: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub usage_prob_pct: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eco_number: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaQuotaEntry {
    pub qunum: String,
    pub qupos: String,
    pub matnr: String,
    pub werks: String,
    pub vendor_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quota_pct: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaSourceListEntry {
    pub matnr: String,
    pub werks: String,
    pub vendor_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
    pub is_fixed: bool,
    pub is_blocked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaPlantMaterialMeta {
    pub matnr: String,
    pub werks: String,
    pub company_code: String,
    pub dismm: String,
    pub plifz: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub eisbe: Decimal,
    pub beskz: String,
    pub sobsl: String,
    pub is_phantom: bool,
    pub mstae: String,
    pub mmsta: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmstd: Option<NaiveDate>,
    pub revlv: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zz_critical_spare: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanaMrpBomProjection {
    pub bom_edges: Vec<HanaBomEdgeView>,
    pub quota_arrangements: Vec<HanaQuotaEntry>,
    pub source_lists: Vec<HanaSourceListEntry>,
    pub plant_materials: Vec<HanaPlantMaterialMeta>,
    pub marm_conversions: Vec<MarmConversion>,
}

impl HanaMrpBomProjection {
    /// Converts date-effective HANA BOM edges active on `as_of` into canonical
    /// [`bomcad_mrp::PlantBomEdge`]s (preserving `ALPGR` metadata separately on [`Self::bom_edges`]).
    pub fn active_plant_bom_edges(&self, as_of: NaiveDate) -> Vec<bomcad_mrp::PlantBomEdge> {
        self.bom_edges
            .iter()
            .filter(|e| {
                e.valid_from.is_none_or(|from| as_of >= from)
                    && e.valid_to.is_none_or(|to| as_of <= to)
            })
            .map(|e| {
                bomcad_mrp::PlantBomEdge::new(
                    e.werks.as_str(),
                    e.parent_matnr.as_str(),
                    e.child_matnr.as_str(),
                    e.qty_per,
                )
            })
            .collect()
    }
}

// ---- Procurement / EKBE / Subcontract ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaEkbeEvent {
    pub vgabe: String,
    pub bwart: String,
    pub belnr: String,
    pub shkzg: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount_scaled: Decimal,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posting_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaPoLineView {
    pub ebelp: String,
    pub matnr: String,
    pub werks: String,
    pub pstyp: String,
    pub is_subcontract: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub ordered_qty: Decimal,
    pub uom: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub peinh: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub netpr_scaled: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price_normalized: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub line_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub received_qty_net: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_gr_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gr_ir_imbalance_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gr_ir_imbalance_value: Decimal,
    pub ekbe_history: Vec<HanaEkbeEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaPurchaseOrderView {
    pub ebeln: String,
    pub company_code: String,
    pub vendor_id: String,
    pub vendor_name: String,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_date: Option<NaiveDate>,
    pub vendor_eord_blocked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scaling_note: Option<String>,
    pub lines: Vec<HanaPoLineView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaSubconReconciliation {
    pub po_number: String,
    pub company_code: String,
    pub plant: String,
    pub vendor_id: String,
    pub finished_matnr: String,
    pub component_matnr: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub issued_541_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub consumed_543_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub finished_101_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_variance_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_po_mslb_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_vendor_mslb_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gl_1315_delta: Decimal,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanaProcureMmProjection {
    pub purchase_orders: Vec<HanaPurchaseOrderView>,
    pub subcontract_reconciliations: Vec<HanaSubconReconciliation>,
}

// ---- Finance / CO / AA / ML ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaAcdocaLineView {
    pub rldnr: String,
    pub rbukrs: String,
    pub gjahr: i32,
    pub belnr: String,
    pub docln: String,
    pub racct_raw: String,
    pub racct: String,
    pub budat: NaiveDate,
    pub blart: String,
    pub ktosl: String,
    pub rwcur: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub wsl: Decimal,
    pub rhcur: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub hsl: Decimal,
    pub rkcur: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub ksl: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rassc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rcntr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prctr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ps_posid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub augbl: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub augdt: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebzg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ebeln: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ebelp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kunnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zz_product_line: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scaling_note: Option<String>,
    pub sgtxt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaMiroLineView {
    pub buzei: String,
    pub ebeln: String,
    pub ebelp: String,
    pub matnr: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub po_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gr_qty: Decimal,
    pub spgrp_price_block: bool,
    pub spgrm_qty_block: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub price_variance_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub price_variance_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_variance: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaMiroInvoiceView {
    pub belnr: String,
    pub gjahr: i32,
    pub bukrs: String,
    pub lifnr: String,
    pub vendor_name: String,
    pub currency: Currency,
    pub rbstat: String,
    pub zlspr: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posting_date: Option<NaiveDate>,
    pub lines: Vec<HanaMiroLineView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaAssetAreaValue {
    pub afabe: String,
    pub ledger: String,
    pub method_label: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub acquisition_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub accum_depreciation: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_book_value: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaDualBookAssetView {
    pub bukrs: String,
    pub anln1: String,
    pub anln2: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap_date: Option<NaiveDate>,
    pub asset_class: String,
    pub currency: Currency,
    pub areas: Vec<HanaAssetAreaValue>,
    #[serde(with = "rust_decimal::serde::str")]
    pub book_tax_basis_delta: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaMaterialLedgerView {
    pub kalnr: String,
    pub matnr: String,
    pub bwkey: String,
    pub year: i32,
    pub period: u8,
    pub currency: Currency,
    pub vprsv: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub standard_price_stprs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_pup_pvprs: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub price_diff_prd: Decimal,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanaFinanceProjection {
    pub acdoca_lines: Vec<HanaAcdocaLineView>,
    pub miro_invoices: Vec<HanaMiroInvoiceView>,
    pub fixed_assets: Vec<HanaDualBookAssetView>,
    pub material_ledger: Vec<HanaMaterialLedgerView>,
}

// ---- Engineering PLM / ECM / DMS / Classification ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaChangeObjectLink {
    pub object_type: String,
    pub object_key: String,
    pub from_rev: String,
    pub to_rev: String,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaChangeMasterView {
    pub aennr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datuv: Option<NaiveDate>,
    pub aenst: String,
    pub released: bool,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub added_mm3: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub removed_mm3: Decimal,
    pub objects: Vec<HanaChangeObjectLink>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaWoReservation {
    pub matnr: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub required_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub withdrawn_qty: Decimal,
    pub uom: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaWoConfirmation {
    pub vornr: String,
    pub work_center: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub confirmed_yield_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub confirmed_scrap_qty: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaProductionOrderView {
    pub aufnr: String,
    pub company_code: String,
    pub werks: String,
    pub matnr: String,
    pub revlv: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub uom: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_date: Option<NaiveDate>,
    pub confirmations: Vec<HanaWoConfirmation>,
    pub reservations: Vec<HanaWoReservation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaDmsDocView {
    pub dokar: String,
    pub doknr: String,
    pub dokvr: String,
    pub dokst: String,
    pub is_released: bool,
    pub description: String,
    pub linked_object_type: String,
    pub linked_object_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaClassificationView {
    pub object_key: String,
    pub class_type: String,
    pub class_name: String,
    pub attributes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaMaterialPlantStatusView {
    pub matnr: String,
    pub mstae: String,
    pub werks: String,
    pub mmsta: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmstd: Option<NaiveDate>,
    pub revlv: String,
    pub status_description: String,
    pub blocks_procurement: bool,
    pub blocks_production: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanaEngineeringPlmProjection {
    pub change_masters: Vec<HanaChangeMasterView>,
    pub production_orders: Vec<HanaProductionOrderView>,
    pub dms_documents: Vec<HanaDmsDocView>,
    pub classifications: Vec<HanaClassificationView>,
    pub plant_status_rules: Vec<SapMaterialStatusRule>,
    pub material_plant_statuses: Vec<HanaMaterialPlantStatusView>,
}
