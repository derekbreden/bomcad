//! Canonical typed HANA sandbox schemas: Coverage Scorecard, 100% Column Lineage,
//! Custom `Z*` Table rows, Sandbox Delta & Source Comparison, and hydrated domain projections.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use bomcad_erp_core::Currency;

use crate::hana::basis::{
    MarmConversion, ResolvedFxRate, SapClientInfo, SapFyvDefinition, SapLedgerInfo,
    SapMaterialStatusRule, SapOb52PeriodRule, SapOrgTopology, SapTaxCodeRule,
};
use crate::hana::source::{DEFAULT_HANA_CHUNK_SIZE, HanaSourceKind};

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

fn default_hana_chunk_size() -> usize {
    DEFAULT_HANA_CHUNK_SIZE
}

/// Extended production ingestion configuration wrapping [`HanaImportOptions`] with streaming
/// chunk sizes, fiscal-year cutoffs, table allowlist/denylist, fail-closed GDPR controls, and
/// sanitized source connection metadata for live `compare_vs_source_live`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HanaImportConfig {
    pub options: HanaImportOptions,
    /// Optional SAP HANA schema prefix (e.g. `"SAPHANADB"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Optional fiscal year lower bound (`GJAHR >= fiscal_year_from`) pushed to SQL for high-volume
    /// transactional tables (`ACDOCA`, `BKPF`, `MATDOC`, `EKBE`, `CDHDR`, `CDPOS`, `FEBKO`, `FEBEP`, `REGUH`, `FQM_FLOW`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fiscal_year_from: Option<i32>,
    /// Optional explicit posting date lower bound (`BUDAT >= posting_date_from`) for transactional tables.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posting_date_from: Option<NaiveDate>,
    /// Optional canonical table allowlist (empty = allow all non-denied tables).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub table_allowlist: Vec<String>,
    /// Optional additional table denylist (merged with the fail-closed GDPR HR/Security denylist).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub table_denylist: Vec<String>,
    /// Explicit non-default opt-in to ingest GDPR HR/Payroll/Security tables (`PCL2`, `PA0002`,
    /// `PA0008`, `PA0009`, `PA0105`, `USR02`, `USH02`). Defaults to `false` (fail-closed!).
    #[serde(default)]
    pub allow_gdpr_sensitive_tables: bool,
    /// Streaming batch size for [`crate::hana::HanaSqlSource::query_rows_chunked`] (default 5,000).
    #[serde(default = "default_hana_chunk_size")]
    pub chunk_size: usize,
    /// Optional sanitized source locator (e.g. confined file path or schema label; never raw secrets)
    /// persisted in `hana_sandbox_runs` so `compare_vs_source_live` can re-open read-only sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_locator: Option<String>,
}

impl Default for HanaImportConfig {
    fn default() -> Self {
        Self::from(HanaImportOptions::default())
    }
}

impl From<HanaImportOptions> for HanaImportConfig {
    fn from(options: HanaImportOptions) -> Self {
        Self {
            options,
            schema: None,
            fiscal_year_from: None,
            posting_date_from: None,
            table_allowlist: Vec::new(),
            table_denylist: Vec::new(),
            allow_gdpr_sensitive_tables: false,
            chunk_size: DEFAULT_HANA_CHUNK_SIZE,
            source_locator: None,
        }
    }
}

impl HanaImportConfig {
    pub fn with_schema(mut self, schema: impl Into<String>) -> Self {
        self.schema = Some(schema.into());
        self
    }

    pub fn with_fiscal_year_from(mut self, year: i32) -> Self {
        self.fiscal_year_from = Some(year);
        self
    }

    pub fn with_posting_date_from(mut self, date: NaiveDate) -> Self {
        self.posting_date_from = Some(date);
        self
    }

    pub fn with_table_allowlist<I, S>(mut self, tables: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.table_allowlist = tables.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_table_denylist<I, S>(mut self, tables: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.table_denylist = tables.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_allow_gdpr_sensitive_tables(mut self, allow: bool) -> Self {
        self.allow_gdpr_sensitive_tables = allow;
        self
    }

    pub fn with_chunk_size(mut self, chunk_size: usize) -> Self {
        self.chunk_size = chunk_size.max(1);
        self
    }

    pub fn with_source_locator(mut self, locator: impl Into<String>) -> Self {
        self.source_locator = Some(locator.into());
        self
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
    ExcludedGdpr,
    ExcludedByPolicy,
}

/// Transparent audit note for a table excluded by fail-closed GDPR denylist or explicit import policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludedTableNote {
    pub sap_table: String,
    pub policy: String,
    pub reason: String,
    pub columns_discovered: usize,
}

/// Paginated slice of rows from a custom `Z*` or raw preserved table (`hana_custom_tables`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomTablePage {
    pub sap_table: String,
    pub total_rows: usize,
    pub limit: usize,
    pub offset: usize,
    pub rows_truncated: bool,
    pub rows: Vec<CustomTableRowRecord>,
}

/// Detailed multi-store rollback summary returned by [`crate::hana::HanaSandboxStore::reset_to_snapshot_detailed`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResetSnapshotReport {
    pub reverted_delta_count: usize,
    pub reverted_event_count: usize,
    pub restored_master_rows: usize,
    pub restored_domain_projections: usize,
}

/// Run report plus internal baseline-reset and source-reopen metadata persisted in `hana_sandbox_runs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HanaRunMetadata {
    pub report: HanaImportReport,
    pub baseline_max_seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_locator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_schema: Option<String>,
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
    #[serde(default)]
    pub tables_excluded_gdpr: Vec<ExcludedTableNote>,
    #[serde(default)]
    pub tables_excluded_policy: Vec<ExcludedTableNote>,
    pub columns_discovered: usize,
    pub columns_mapped_first_class: usize,
    pub columns_preserved_as_extensions: usize,
    pub columns_silently_dropped: usize,
    pub column_coverage_pct: f64,
    #[serde(default)]
    pub first_class_column_coverage_pct: f64,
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
    pub const TREASURY_FI: &str = "treasury_fi";
    pub const CHANGE_AUDIT: &str = "change_audit";
    pub const OPS_WM_PM_QM: &str = "ops_wm_pm_qm";

    pub const ALL: [&str; 11] = [
        BASIS_ORG,
        BUSINESS_PARTNERS,
        SALES_SD,
        INVENTORY_MMBE,
        MRP_BOM,
        PROCURE_MM,
        FINANCE_FI,
        ENGINEERING_PLM,
        TREASURY_FI,
        CHANGE_AUDIT,
        OPS_WM_PM_QM,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaCostCenterView {
    pub kokrs: String,
    pub kostl: String,
    pub bukrs: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prctr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub khinr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaProfitCenterView {
    pub kokrs: String,
    pub prctr: String,
    pub segment: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaWbsElementView {
    #[serde(default)]
    pub pspnr: String,
    pub posid: String,
    pub description: String,
    pub pbukr: String,
    pub prctr: String,
    #[serde(default)]
    pub level: u8,
}

fn default_currency_usd() -> Currency {
    Currency::USD
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HanaBasisOrgProjection {
    pub mandt: String,
    pub as_of_date: NaiveDate,
    pub topology: SapOrgTopology,
    pub tcurx: BTreeMap<String, u8>,
    pub fx_rates: Vec<ResolvedFxRate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_info: Option<SapClientInfo>,
    #[serde(default)]
    pub ledgers: Vec<SapLedgerInfo>,
    #[serde(default = "default_currency_usd")]
    pub group_currency: Currency,
    #[serde(default)]
    pub cost_centers: Vec<HanaCostCenterView>,
    #[serde(default)]
    pub profit_centers: Vec<HanaProfitCenterView>,
    #[serde(default)]
    pub wbs_elements: Vec<HanaWbsElementView>,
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
    #[serde(default, with = "rust_decimal::serde::str")]
    pub invoiced_qty: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_plan_fplnr: Option<String>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaDeliveryLineView {
    pub posnr: String,
    pub matnr: String,
    pub werks: String,
    pub lgort: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charg: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub uom: String,
    pub ref_sales_order: String,
    pub ref_sales_item: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaDeliveryView {
    pub vbeln: String,
    pub lfart: String,
    pub vstel: String,
    pub ship_to_kunnr: String,
    pub wbstk: String,
    pub pgi_posted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_gi_date: Option<NaiveDate>,
    pub lines: Vec<HanaDeliveryLineView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaBillingLineView {
    pub posnr: String,
    pub matnr: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub billed_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_value: Decimal,
    pub ref_delivery: String,
    pub ref_sales_order: String,
    pub ref_sales_item: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaBillingDocView {
    pub vbeln: String,
    pub fkart: String,
    pub vkorg: String,
    pub company_code: String,
    pub payer_kunrg: String,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_date: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_value: Decimal,
    pub is_cancelled: bool,
    pub lines: Vec<HanaBillingLineView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaBillingMilestoneView {
    pub fpltr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_date: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub percentage: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_block_faksp: Option<String>,
    pub billing_status_fksaf: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaBillingPlanView {
    pub fplnr: String,
    pub fplart: String,
    pub vbeln: String,
    pub posnr: String,
    pub milestones: Vec<HanaBillingMilestoneView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaCustomerPartnerFuncView {
    pub parvw: String,
    pub partner_kunn2: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaCustomerSalesAreaView {
    pub kunnr: String,
    pub vkorg: String,
    pub vtweg: String,
    pub spart: String,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incoterms: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_terms: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_group: Option<String>,
    #[serde(default)]
    pub delivery_priority: String,
    #[serde(default)]
    pub partner_functions: Vec<HanaCustomerPartnerFuncView>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanaSalesSdProjection {
    pub orders: Vec<HanaSalesOrderView>,
    #[serde(default)]
    pub deliveries: Vec<HanaDeliveryView>,
    #[serde(default)]
    pub billing_docs: Vec<HanaBillingDocView>,
    #[serde(default)]
    pub billing_plans: Vec<HanaBillingPlanView>,
    #[serde(default)]
    pub customer_sales_areas: Vec<HanaCustomerSalesAreaView>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ebeln: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aufnr: Option<String>,
    #[serde(default)]
    pub jest_statuses: Vec<String>,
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
    #[serde(default, with = "rust_decimal::serde::str")]
    pub standard_unit_cost: Decimal,
    #[serde(default = "default_currency_usd")]
    pub valuation_currency: Currency,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub trame_in_transit: Decimal,
    #[serde(default)]
    pub disls: String,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub bstmi: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub bstma: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub bstrf: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub minbe_reorder_point: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub mabst_max_stock: Decimal,
    #[serde(default)]
    pub dzeit_inhouse_days: u32,
    #[serde(default)]
    pub webaz_gr_days: u32,
    #[serde(default)]
    pub deleted_lvorm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaPurchaseRequisitionView {
    pub banfn: String,
    pub bnfpo: String,
    pub matnr: String,
    pub werks: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ordered_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_qty: Decimal,
    pub uom: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_date: Option<NaiveDate>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted_po: Option<String>,
    pub is_closed_or_deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaPlannedOrderView {
    pub plnum: String,
    pub matnr: String,
    pub werks: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub uom: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_date: Option<NaiveDate>,
    pub order_type_paart: String,
    pub is_firmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_order_item: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaPirForecastView {
    pub bdzei: String,
    pub matnr: String,
    pub werks: String,
    pub version: String,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_date: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub planned_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub withdrawn_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_qty: Decimal,
    pub uom: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaPurchasingInfoRecordView {
    pub infnr: String,
    pub matnr: String,
    pub vendor_id: String,
    pub ekorg: String,
    pub werks: String,
    pub esokz: String,
    pub is_subcontract: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_price_normalized: Decimal,
    pub currency: Currency,
    pub planned_delivery_days_aplfz: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub min_order_qty_minbm: Decimal,
    pub uom: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaInTransitStockView {
    pub company_code: String,
    pub plant: String,
    pub sloc: String,
    pub matnr: String,
    pub source_field: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub uom: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanaMrpBomProjection {
    pub bom_edges: Vec<HanaBomEdgeView>,
    pub quota_arrangements: Vec<HanaQuotaEntry>,
    pub source_lists: Vec<HanaSourceListEntry>,
    pub plant_materials: Vec<HanaPlantMaterialMeta>,
    pub marm_conversions: Vec<MarmConversion>,
    #[serde(default)]
    pub purchase_requisitions: Vec<HanaPurchaseRequisitionView>,
    #[serde(default)]
    pub planned_orders: Vec<HanaPlannedOrderView>,
    #[serde(default)]
    pub pir_forecasts: Vec<HanaPirForecastView>,
    #[serde(default)]
    pub purchasing_info_records: Vec<HanaPurchasingInfoRecordView>,
    #[serde(default)]
    pub in_transit_stock: Vec<HanaInTransitStockView>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_currency: Option<Currency>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub local_amount_scaled: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaPoScheduleLine {
    pub etenr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_date: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub scheduled_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub received_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_qty: Decimal,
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
    #[serde(default)]
    pub schedule_lines: Vec<HanaPoScheduleLine>,
    #[serde(default)]
    pub elikz_delivery_completed: bool,
    #[serde(default)]
    pub erekz_final_invoice: bool,
    #[serde(default)]
    pub loekz_deleted: bool,
    #[serde(default)]
    pub knttp: String,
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
    #[serde(default)]
    pub bsart: String,
    #[serde(default)]
    pub is_sto: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earliest_delivery_date: Option<NaiveDate>,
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
    #[serde(default)]
    pub poper: u8,
    #[serde(default)]
    pub bstat: String,
    #[serde(default)]
    pub is_carryforward: bool,
    #[serde(default)]
    pub koart: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mwskz: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xblnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversal_doc: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gjahr: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub afasl: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub useful_life_years: Option<u32>,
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
    #[serde(default)]
    pub is_retired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deactivation_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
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
    #[serde(default)]
    pub curtp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HanaFinanceProjection {
    pub acdoca_lines: Vec<HanaAcdocaLineView>,
    pub miro_invoices: Vec<HanaMiroInvoiceView>,
    pub fixed_assets: Vec<HanaDualBookAssetView>,
    pub material_ledger: Vec<HanaMaterialLedgerView>,
    #[serde(default)]
    pub recon_accounts_ar: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub recon_accounts_ap: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub bkpf_headers_count: usize,
    #[serde(default = "default_currency_usd")]
    pub group_currency: Currency,
}

impl Default for HanaFinanceProjection {
    fn default() -> Self {
        Self {
            acdoca_lines: Vec::new(),
            miro_invoices: Vec::new(),
            fixed_assets: Vec::new(),
            material_ledger: Vec::new(),
            recon_accounts_ar: BTreeMap::new(),
            recon_accounts_ap: BTreeMap::new(),
            bkpf_headers_count: 0,
            group_currency: Currency::USD,
        }
    }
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
pub struct HanaWoOperationView {
    pub vornr: String,
    pub work_center: String,
    pub description: String,
    #[serde(default)]
    pub control_key_steus: String,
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
    #[serde(default)]
    pub operations: Vec<HanaWoOperationView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_order_item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub delivered_qty_wemng: Decimal,
    #[serde(default)]
    pub status_codes: Vec<String>,
    #[serde(default)]
    pub is_closed_or_deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aennr: Option<String>,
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
    #[serde(default)]
    pub doktl: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaClassificationView {
    pub object_key: String,
    pub class_type: String,
    pub class_name: String,
    pub attributes: BTreeMap<String, String>,
    #[serde(default)]
    pub allowed_values: BTreeMap<String, Vec<String>>,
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

// ---- Treasury / Banking / Payment Runs / Liquidity / VAT / OB52 / FYV ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaBankStatementLineView {
    pub esnum: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posting_date: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency: Currency,
    pub direction: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterparty_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterparty_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fi_doc_belnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remittance_note: Option<String>,
    pub pii_masked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaBankStatementView {
    pub kukey: String,
    pub bukrs: String,
    pub house_bank_hbkid: String,
    pub account_id_hktid: String,
    pub statement_no_aznum: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement_date: Option<NaiveDate>,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub closing_balance: Decimal,
    pub lines: Vec<HanaBankStatementLineView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaPaymentRunView {
    pub laufd: String,
    pub laufi: String,
    pub bukrs: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_lifnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_kunnr: Option<String>,
    pub payee_name: String,
    pub payment_method: String,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_doc_vblnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iban_masked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_account_masked: Option<String>,
    pub pii_masked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaCashFlowView {
    pub flow_id: String,
    pub bukrs: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction_date: Option<NaiveDate>,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub planning_level: String,
    pub certainty_level: String,
    pub flow_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_account: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanaTreasuryProjection {
    pub bank_statements: Vec<HanaBankStatementView>,
    pub payment_runs: Vec<HanaPaymentRunView>,
    pub cash_flows: Vec<HanaCashFlowView>,
    pub vat_codes: Vec<SapTaxCodeRule>,
    pub ob52_periods: Vec<SapOb52PeriodRule>,
    pub fyv_rules: Vec<SapFyvDefinition>,
}

// ---- Change Document Audit (CDHDR / CDPOS with PII masking) ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaChangeAuditEntry {
    pub changenr: String,
    pub objectclas: String,
    pub objectid: String,
    pub tabname: String,
    pub fname: String,
    pub value_old: String,
    pub value_new: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udate: Option<NaiveDate>,
    #[serde(default)]
    pub utime: String,
    pub username: String,
    #[serde(default)]
    pub tcode: String,
    #[serde(default)]
    pub chngind: String,
    pub pii_masked: bool,
    pub is_sensitive_bank_change: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanaChangeAuditProjection {
    pub changes: Vec<HanaChangeAuditEntry>,
}

// ---- Shop-Floor WM (LQUA), PM (EQUI / IFLOT / AFIH) & QM (QMEL / QMFE) ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaWmQuantView {
    pub lgnum: String,
    pub lgtyp: String,
    pub lgpla: String,
    pub werks: String,
    pub lgort: String,
    pub matnr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charg: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub available_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub pick_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub putaway_qty: Decimal,
    pub stock_category_bestq: String,
    pub is_quarantine_or_blocked: bool,
    pub uom: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaEquipmentView {
    pub equnr: String,
    pub name: String,
    pub werks: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub functional_location_tplnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub functional_location_desc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_center: Option<String>,
    pub equipment_category: String,
    pub status_codes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaMaintenanceOrderView {
    pub aufnr: String,
    pub company_code: String,
    pub werks: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub functional_location_tplnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_center: Option<String>,
    pub short_text: String,
    pub order_type: String,
    pub priority: String,
    pub is_breakdown: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_date: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub estimated_downtime_hours: Decimal,
    pub status_codes: Vec<String>,
    pub is_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaQualityDefectView {
    pub fenum: String,
    pub defect_group: String,
    pub defect_code: String,
    pub description: String,
    pub defect_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaQualityNotificationView {
    pub qmnum: String,
    pub qmart: String,
    pub werks: String,
    pub matnr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_kunnr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_lifnr: Option<String>,
    pub short_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_eco_aennr: Option<String>,
    pub status_codes: Vec<String>,
    pub defects: Vec<HanaQualityDefectView>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanaOpsWmPmQmProjection {
    pub wm_quants: Vec<HanaWmQuantView>,
    pub equipment: Vec<HanaEquipmentView>,
    pub maintenance_orders: Vec<HanaMaintenanceOrderView>,
    pub quality_notifications: Vec<HanaQualityNotificationView>,
}
