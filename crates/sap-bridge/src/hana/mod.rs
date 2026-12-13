//! SAP HANA SQL full-copy production sandbox ingestion, Basis normalization, deterministic
//! PII masking, lossless `ZZ_*`/`Z*` snapshot store, and Brenner-Kessler (`BKQ`) fixture.

pub mod basis;
pub mod fixture_bkq;
pub mod ingestor;
pub mod pii;
pub mod schema;
pub mod source;
pub mod store;

#[cfg(test)]
mod tests;

pub use basis::{
    MandtFilterOutcome, MarmConversion, ResolvedFxRate, SapAlphaKey, SapCompanyInfo,
    SapMaterialStatusRule, SapOrgTopology, SapPlantInfo, SapStorageLocationInfo, SapUomResolver,
    ScaledAmount, TcurxTable, decode_sap_inverted_gdatu, encode_sap_inverted_gdatu,
    filter_mandt_rows, normalize_price_per_unit, pad_alpha_zeros, parse_sap_decimal,
    parse_sap_opt_date, resolve_tcurr_and_tcurf, row_matches_mandt, strip_alpha_zeros,
};
pub use fixture_bkq::{
    build_bkq_sqlite_source, export_bkq_to_csv_dir, populate_bkq_sqlite, write_bkq_sqlite_fixture,
};
pub use ingestor::ingest_hana_sandbox;
pub use pii::{PiiMasker, find_raw_pii_leaks};
pub use schema::{
    BaselineChecksums, ColumnLineageRecord, CoverageScorecard, CustomTableRowRecord,
    DualWriteCounts, ExtensionSearchHit, HanaAcdocaLineView, HanaAssetAreaValue,
    HanaBasisOrgProjection, HanaBomEdgeView, HanaBusinessPartnerProjection,
    HanaBusinessPartnerView, HanaChangeMasterView, HanaChangeObjectLink, HanaClassificationView,
    HanaDmsDocView, HanaDocFlowEdge, HanaDualBookAssetView, HanaEkbeEvent,
    HanaEngineeringPlmProjection, HanaFinanceProjection, HanaImportOptions, HanaImportReport,
    HanaInspectionLot, HanaInventoryMmbeProjection, HanaMaterialLedgerView,
    HanaMaterialPlantStatusView, HanaMiroInvoiceView, HanaMiroLineView, HanaMrpBomProjection,
    HanaPartnerRole, HanaPlantMaterialMeta, HanaPoLineView, HanaPricingCondition,
    HanaProcureMmProjection, HanaProductionOrderView, HanaPurchaseOrderView, HanaQuotaEntry,
    HanaSalesLineView, HanaSalesOrderView, HanaSalesSdProjection, HanaScheduleLine,
    HanaSourceListEntry, HanaStockBucketRow, HanaSubconReconciliation, HanaWoConfirmation,
    HanaWoReservation, LedgerChecksum, SandboxDelta, SourceCompareReport, SourceParityCheck,
    TableCoverageEntry, TableMappingStatus, TieOutChecks, UnmappedTableNote, domain_keys,
};
#[cfg(feature = "postgres")]
pub use source::PostgresHanaMirrorSource;
pub use source::{
    HanaColumnMeta, HanaCsvExportDirSource, HanaHttpSqlSource, HanaMemorySource, HanaRow,
    HanaSourceKind, HanaSqlSource, SqliteHanaMirrorSource, find_client_column, is_custom_z_column,
    is_custom_z_table, validate_read_only_sql, validate_sql_identifier,
};
pub use store::HanaSandboxStore;
