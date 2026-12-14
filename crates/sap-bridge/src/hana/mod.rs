//! SAP HANA SQL full-copy production sandbox ingestion, Basis normalization, deterministic
//! PII masking, fail-closed GDPR HR/Security denylist, lossless `ZZ_*`/`Z*` snapshot store,
//! and reference S/4HANA fixtures (`BKQ` Brenner-Kessler & `NHP` Nordhavn Marine Propulsion).

pub mod basis;
pub mod fixture_bkq;
pub mod fixture_nhp;
pub mod ingestor;
pub mod pii;
pub mod schema;
pub mod service;
pub mod source;
pub mod store;

#[cfg(test)]
mod tests;

pub use basis::{
    MandtFilterOutcome, MarmConversion, ResolvedFxRate, SapAlphaKey, SapAssetAreaMapping,
    SapClientInfo, SapCompanyInfo, SapFyvDefinition, SapFyvPeriodRule, SapLedgerInfo,
    SapMaterialStatusRule, SapOb52PeriodRule, SapOrgTopology, SapPlantInfo, SapSalesOrgInfo,
    SapStorageLocationInfo, SapTaxCodeRule, SapUomResolver, ScaledAmount, TcurxTable,
    decode_sap_inverted_gdatu, encode_sap_inverted_gdatu, filter_mandt_rows,
    is_preferred_sap_language, normalize_price_per_unit, pad_alpha_zeros, parse_sap_decimal,
    parse_sap_opt_date, resolve_tcurr_and_tcurf, row_matches_mandt, strip_alpha_zeros,
};
pub use fixture_bkq::{
    build_bkq_sqlite_source, export_bkq_to_csv_dir, populate_bkq_sqlite, write_bkq_sqlite_fixture,
};
pub use fixture_nhp::{
    build_nhp_schema_prefixed_sqlite_source, build_nhp_sqlite_source,
    export_nhp_native_hana_csv_dir, populate_nhp_sqlite, populate_nhp_sqlite_with_prefix,
    write_nhp_sqlite_fixture,
};
pub use ingestor::{
    deterministic_hana_event_id, ingest_hana_sandbox, ingest_hana_sandbox_with_config,
};
pub use pii::{
    GDPR_DENIED_EXACT_TABLES, PiiMasker, find_raw_pii_leaks, gdpr_denial_reason,
    is_gdpr_denied_table, is_pii_field_name,
};
pub use schema::{
    BaselineChecksums, ColumnLineageRecord, CoverageScorecard, CustomTablePage,
    CustomTableRowRecord, DualWriteCounts, ExcludedTableNote, ExtensionSearchHit,
    HanaAcdocaLineView, HanaAssetAreaValue, HanaBankStatementLineView, HanaBankStatementView,
    HanaBasisOrgProjection, HanaBillingDocView, HanaBillingLineView, HanaBillingMilestoneView,
    HanaBillingPlanView, HanaBomEdgeView, HanaBusinessPartnerProjection, HanaBusinessPartnerView,
    HanaCashFlowView, HanaChangeAuditEntry, HanaChangeAuditProjection, HanaChangeMasterView,
    HanaChangeObjectLink, HanaClassificationView, HanaCostCenterView, HanaCustomerPartnerFuncView,
    HanaCustomerSalesAreaView, HanaDeliveryLineView, HanaDeliveryView, HanaDmsDocView,
    HanaDocFlowEdge, HanaDualBookAssetView, HanaEkbeEvent, HanaEngineeringPlmProjection,
    HanaEquipmentView, HanaFinanceProjection, HanaImportConfig, HanaImportOptions,
    HanaImportReport, HanaInTransitStockView, HanaInspectionLot, HanaInventoryMmbeProjection,
    HanaMaintenanceOrderView, HanaMaterialLedgerView, HanaMaterialPlantStatusView,
    HanaMiroInvoiceView, HanaMiroLineView, HanaMrpBomProjection, HanaOpsWmPmQmProjection,
    HanaPartnerRole, HanaPaymentRunView, HanaPirForecastView, HanaPlannedOrderView,
    HanaPlantMaterialMeta, HanaPoLineView, HanaPoScheduleLine, HanaPricingCondition,
    HanaProcureMmProjection, HanaProductionOrderView, HanaProfitCenterView, HanaPurchaseOrderView,
    HanaPurchaseRequisitionView, HanaPurchasingInfoRecordView, HanaQualityDefectView,
    HanaQualityNotificationView, HanaQuotaEntry, HanaRunMetadata, HanaSalesLineView,
    HanaSalesOrderView, HanaSalesSdProjection, HanaScheduleLine, HanaSourceListEntry,
    HanaStockBucketRow, HanaSubconReconciliation, HanaTreasuryProjection, HanaWbsElementView,
    HanaWmQuantView, HanaWoConfirmation, HanaWoOperationView, HanaWoReservation, LedgerChecksum,
    ResetSnapshotReport, SandboxDelta, SourceCompareReport, SourceParityCheck, TableCoverageEntry,
    TableMappingStatus, TieOutChecks, UnmappedTableNote, domain_keys,
};
#[cfg(feature = "postgres")]
pub use source::PostgresHanaMirrorSource;
pub use source::{
    DEFAULT_HANA_CHUNK_SIZE, HanaColumnMeta, HanaCsvExportDirSource, HanaHttpSqlSource,
    HanaMemorySource, HanaRow, HanaSourceKind, HanaSqlSource, SqliteHanaMirrorSource,
    find_client_column, is_custom_z_column, is_custom_z_table, is_transactional_fy_table,
    normalize_sap_table_name, split_schema_and_table, validate_read_only_sql,
    validate_sql_identifier,
};
pub use store::{DEFAULT_CUSTOM_TABLE_INLINE_CAP, HanaSandboxStore};
