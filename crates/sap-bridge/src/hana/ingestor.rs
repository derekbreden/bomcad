//! Atomic SAP HANA production-copy sandbox ingestor (`ingest_hana_sandbox` &
//! `ingest_hana_sandbox_with_config`).
//!
//! Production capabilities:
//! - SQL-level `WHERE MANDT/RCLNT = ?` pushdown + `GROUP BY` excluded-client stats (zero excluded
//!   rows materialized in RAM) + 5,000-row streaming chunks + optional `fiscal_year_from` cutoffs
//! - Schema-qualified `SAPHANADB.*` table normalization across SQLite, Postgres, HTTP SQL, and CSV
//! - Fail-closed GDPR HR/Payroll/Security table denylist (`PCL2`, `PA0002`, `PA0008`, `PA0009`,
//!   `PA0105`, `USR02`, `USH02`, etc.) + expanded deterministic HMAC PII masking (incl. `TIBAN`,
//!   `REGUH`, `FEBEP`/`FEBRE`, `BUT000`, `KOINH`, `ADR*`, and value-aware `CDPOS`)
//! - Deterministic SHA-256 content-addressed `EventId`s eliminating re-sync balance doubling
//! - Single-TX atomic commit across `MasterStore` + `EventStore` (`TenantDb::append_events_in_tx`)
//!   + `HanaSandboxStore` + `hana_baseline_master_snapshot`
//! - Zero phantom tables: actively parses all 14 previously-phantom tables (`T000`, `FINSC_LEDGER`,
//!   `EINA`, `EINE`, `EKET`, `VBRK`, `VBRP`, `AFPO`, `AFVC`, `BKPF`, `CSKS`, `CEPC`, `PRPS`, `CAWN`)
//!   plus 30+ real S/4HANA tables (`TVKO`, `T009`/`T009B`, `T001B`, `T007A`, `KNB1`, `LFB1`,
//!   `FEBKO`/`FEBEP`/`FEBRE`, `REGUH`, `FQM_FLOW`, `CDHDR`/`CDPOS`, `BUT020`, `ADRC`, `TIBAN`,
//!   `KNVV`, `KNVP`, `FPLA`/`FPLT`, `EBAN`, `PLAF`, `PBIM`/`PBED`, `JEST`, `LQUA`, `EQUI`, `IFLOT`,
//!   `AFIH`, `QMEL`, `QMFE`, `STAS`, `PLAS`, `CRTX`, `ANLB`, `ANLZ`, `T093`, `T141T`, `UKM_ITEM`)
//!   with dual `S4_STD` + `BKQ_LEGACY` fallbacks keeping Gate 6 (`BKQ`) 100% green.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use chrono::{Datelike, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use rusqlite::Connection;
use serde_json::json;
use sha2::{Digest, Sha256};

use bomcad_ecm::DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3;
use bomcad_erp_core::{
    AccountCode, AccountType, CompanyCode, CostCenter, Currency, CustomerId, DimensionTags,
    EventEnvelope, EventId, JournalEntry, JournalLine, LotId, PartId, PlantId, Qty, Revision,
    StorageLocation, VendorId, WbsId, accounts,
};
use bomcad_ledger::{
    InventoryClass, LayerDelta, MovementType, StockBucket, StockEventPayload, StockKey,
    ValuationMethod,
};
use bomcad_master::{
    BomLineRecord, BomRecord, BusinessProfile, CompanyRecord, CustomerRecord, DepreciationMethod,
    FixedAssetRecord, FixedAssetStatus, ItemKind, ItemRecord, LivestockClass, MasterEntity,
    MasterStore, MrpType, PlantMrpSettings, PlantRecord, PoLineRecord, PostalAddress,
    PurchaseOrderRecord, PurchaseOrderStatus, RoutingOpRecord, RoutingRecord,
    SalesOrderLineRecord, SalesOrderRecord, SalesOrderStatus as MasterSalesOrderStatus,
    SpecialProcurement, UomConversion, UpsertAccountInput, VendorRecord, WorkCenterRecord,
    WorkOrderRecord, WorkOrderStatus,
};
use bomcad_ops::WorkOrderId;
use bomcad_platform_db::TenantDb;
use bomcad_sales::{SalesOrder, SalesOrderLine, SalesOrderStatus as CanonicalSalesOrderStatus};

use crate::error::SapBridgeResult;
use crate::hana::basis::{
    SapOrgTopology, SapUomResolver, TcurxTable, is_preferred_sap_language,
    normalize_price_per_unit, parse_sap_decimal, parse_sap_opt_date, resolve_tcurr_and_tcurf,
    strip_alpha_zeros,
};
use crate::hana::pii::{
    PiiMasker, gdpr_denial_reason, is_gdpr_denied_table, is_pii_field_name,
};
use crate::hana::schema::{
    BaselineChecksums, ColumnLineageRecord, CoverageScorecard, CustomTableRowRecord,
    DualWriteCounts, ExcludedTableNote, HanaAcdocaLineView, HanaAssetAreaValue,
    HanaBankStatementLineView, HanaBankStatementView, HanaBasisOrgProjection, HanaBillingDocView,
    HanaBillingLineView, HanaBillingMilestoneView, HanaBillingPlanView, HanaBomEdgeView,
    HanaBusinessPartnerProjection, HanaBusinessPartnerView, HanaCashFlowView,
    HanaChangeAuditEntry, HanaChangeAuditProjection, HanaChangeMasterView, HanaChangeObjectLink,
    HanaClassificationView, HanaCostCenterView, HanaCustomerPartnerFuncView,
    HanaCustomerSalesAreaView, HanaDeliveryLineView, HanaDeliveryView, HanaDmsDocView,
    HanaDocFlowEdge, HanaDualBookAssetView, HanaEkbeEvent, HanaEngineeringPlmProjection,
    HanaEquipmentView, HanaFinanceProjection, HanaImportConfig, HanaImportOptions,
    HanaImportReport, HanaInTransitStockView, HanaInspectionLot, HanaInventoryMmbeProjection,
    HanaMaintenanceOrderView, HanaMaterialLedgerView, HanaMaterialPlantStatusView,
    HanaMiroInvoiceView, HanaMiroLineView, HanaMrpBomProjection, HanaOpsWmPmQmProjection,
    HanaPartnerRole, HanaPaymentRunView, HanaPirForecastView, HanaPlannedOrderView,
    HanaPlantMaterialMeta, HanaPoLineView, HanaPoScheduleLine, HanaPricingCondition,
    HanaProcureMmProjection, HanaProductionOrderView, HanaProfitCenterView,
    HanaPurchaseOrderView, HanaPurchaseRequisitionView, HanaPurchasingInfoRecordView,
    HanaQualityDefectView, HanaQualityNotificationView, HanaQuotaEntry, HanaSalesLineView,
    HanaSalesOrderView, HanaSalesSdProjection, HanaScheduleLine, HanaSourceListEntry,
    HanaStockBucketRow, HanaSubconReconciliation, HanaTreasuryProjection, HanaWbsElementView,
    HanaWmQuantView, HanaWoConfirmation, HanaWoOperationView, HanaWoReservation, LedgerChecksum,
    TableCoverageEntry, TableMappingStatus, TieOutChecks, UnmappedTableNote, domain_keys,
};
use crate::hana::source::{
    HanaColumnMeta, HanaRow, HanaSqlSource, is_custom_z_column, is_custom_z_table,
    is_transactional_fy_table, normalize_sap_table_name,
};
use crate::hana::store::HanaSandboxStore;

const HANA_ACTOR: &str = "hana-sandbox-ingestor";
const HANA_WRITER: &str = "hana-sandbox";

struct TableCatalogSpec {
    domain: &'static str,
    status: TableMappingStatus,
    entity_kind: &'static str,
    key_cols: &'static [&'static str],
    target_entities: &'static [&'static str],
    ui_destinations: &'static [&'static str],
    business_need_note: Option<&'static str>,
}

fn catalog_spec_for_table(table: &str) -> TableCatalogSpec {
    let upper = normalize_sap_table_name(table);
    if is_custom_z_table(&upper) {
        return TableCatalogSpec {
            domain: "Custom Z",
            status: TableMappingStatus::PreservedCustomZ,
            entity_kind: "custom_table",
            key_cols: &["REDLINE_ID", "ID", "OBJKEY", "AENNR", "MATNR", "BELNR"],
            target_entities: &["HanaSandboxStore::hana_custom_tables"],
            ui_destinations: &["/operations/integrations"],
            business_need_note: Some(
                "Customer-specific Z* extension table; preserved 100% raw and searchable in hana_custom_tables with zero column loss.",
            ),
        };
    }

    match upper.as_str() {
        // Basis & Org
        "T000" => TableCatalogSpec {
            domain: "Basis",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "basis_client",
            key_cols: &["MANDT"],
            target_entities: &["HanaDomain::basis_org"],
            ui_destinations: &["/operations/integrations"],
            business_need_note: None,
        },
        "T001" => TableCatalogSpec {
            domain: "Basis",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "company",
            key_cols: &["BUKRS"],
            target_entities: &["MasterStore::Company", "EventStore::company.created", "HanaDomain::basis_org"],
            ui_destinations: &["/operations/integrations", "/books/reports"],
            business_need_note: None,
        },
        "T001W" | "T001K" => TableCatalogSpec {
            domain: "Basis",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "plant",
            key_cols: &["WERKS", "BWKEY"],
            target_entities: &["MasterStore::Plant", "HanaDomain::basis_org"],
            ui_destinations: &["/operations/inventory", "/operations/planning"],
            business_need_note: None,
        },
        "T001L" => TableCatalogSpec {
            domain: "Basis",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "storage_location",
            key_cols: &["WERKS", "LGORT"],
            target_entities: &["HanaDomain::basis_org"],
            ui_destinations: &["/operations/inventory"],
            business_need_note: None,
        },
        "TVKO" => TableCatalogSpec {
            domain: "Basis/SD",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "sales_org",
            key_cols: &["VKORG"],
            target_entities: &["HanaDomain::basis_org", "HanaDomain::sales_sd"],
            ui_destinations: &["/operations/sales", "/operations/integrations"],
            business_need_note: None,
        },
        "T141" | "T141T" => TableCatalogSpec {
            domain: "Basis",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "material_status_rule",
            key_cols: &["MMSTA", "SPRAS"],
            target_entities: &["HanaDomain::engineering_plm"],
            ui_destinations: &["/engineering/parts"],
            business_need_note: None,
        },
        "TCURX" | "TCURR" | "TCURF" | "T006" | "T006A" | "FINSC_LEDGER" | "T093" => TableCatalogSpec {
            domain: "Basis",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "basis_config",
            key_cols: &["CURRKEY", "KURST", "FCURR", "TCURR", "GDATU", "MSEHI", "RLDNR", "AFABE"],
            target_entities: &["HanaDomain::basis_org", "FxTable"],
            ui_destinations: &["/operations/integrations", "/books/reports"],
            business_need_note: None,
        },
        "T009" | "T009B" | "T001B" | "T007A" | "T007S" => TableCatalogSpec {
            domain: "FI/Fiscal",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "fiscal_config",
            key_cols: &["PERIV", "BUMON", "BUKRS", "OPVAR", "MKOAR", "KALSM", "MWSKZ"],
            target_entities: &["HanaDomain::basis_org", "HanaDomain::treasury_fi"],
            ui_destinations: &["/books/reports"],
            business_need_note: None,
        },
        "JEST" | "TJ02T" => TableCatalogSpec {
            domain: "Basis/Status",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "object_status",
            key_cols: &["OBJNR", "STAT"],
            target_entities: &["HanaDomain::engineering_plm", "HanaDomain::ops_wm_pm_qm"],
            ui_destinations: &["/engineering/changes", "/operations/planning"],
            business_need_note: None,
        },
        "DD03L" => TableCatalogSpec {
            domain: "Basis",
            status: TableMappingStatus::PreservedRaw,
            entity_kind: "dictionary",
            key_cols: &["TABNAME", "FIELDNAME"],
            target_entities: &["HanaSandboxStore::hana_custom_tables"],
            ui_destinations: &["/operations/integrations"],
            business_need_note: Some(
                "ABAP Data Dictionary schema metadata used for column type discovery; preserved 100% in raw metadata store.",
            ),
        },
        "TST03" | "BALHDR" => TableCatalogSpec {
            domain: "Basis Log",
            status: TableMappingStatus::PreservedRaw,
            entity_kind: "basis_log",
            key_cols: &["DNAME", "LOGNUMBER", "ID"],
            target_entities: &["HanaSandboxStore::hana_custom_tables"],
            ui_destinations: &["/operations/integrations"],
            business_need_note: Some(
                "ABAP spool/technical basis log (non-ERP operational artifact); preserved raw for audit transparency.",
            ),
        },
        // Business Partners & PII
        "BUT000" | "BUT100" | "BUT020" | "BUT0BK" | "TIBAN" | "DFKKBPTAXNUM" | "ADRC" | "ADR2"
        | "ADR6" | "CVI_CUST_LINK" | "CVI_VEND_LINK" => TableCatalogSpec {
            domain: "Business Partner",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "business_partner",
            key_cols: &["PARTNER", "PARTNER_GUID", "ADDRNUMBER", "RLTYP", "BKVID", "TAXTYPE", "BANKN"],
            target_entities: &["MasterStore::Customer", "MasterStore::Vendor", "HanaDomain::business_partners"],
            ui_destinations: &["/operations/sales", "/operations/integrations"],
            business_need_note: None,
        },
        "KNA1" | "KNB1" | "KNVV" | "KNVP" => TableCatalogSpec {
            domain: "Business Partner",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "customer",
            key_cols: &["KUNNR", "BUKRS", "VKORG", "VTWEG", "SPART", "PARVW"],
            target_entities: &["MasterStore::Customer", "HanaDomain::business_partners", "HanaDomain::sales_sd"],
            ui_destinations: &["/operations/sales"],
            business_need_note: None,
        },
        "LFA1" | "LFB1" | "LFM1" => TableCatalogSpec {
            domain: "Business Partner",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "vendor",
            key_cols: &["LIFNR", "BUKRS", "EKORG"],
            target_entities: &["MasterStore::Vendor", "HanaDomain::business_partners"],
            ui_destinations: &["/operations/planning", "/books/reports"],
            business_need_note: None,
        },
        // Material & Stock
        "MARA" | "MAKT" | "MARC" | "MBEW" | "MARM" => TableCatalogSpec {
            domain: "MM/Material",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "item",
            key_cols: &["MATNR", "WERKS", "BWKEY", "MEINH", "SPRAS"],
            target_entities: &["MasterStore::Item", "OData::A_Product", "HanaDomain::mrp_bom"],
            ui_destinations: &["/engineering/parts", "/operations/inventory", "/operations/planning"],
            business_need_note: None,
        },
        "MARD" | "MSLB" | "MSKA" | "MKOL" | "MCHB" | "MCHA" | "MCH1" => TableCatalogSpec {
            domain: "MM/Inventory",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "stock",
            key_cols: &["MATNR", "WERKS", "LGORT", "CHARG", "LIFNR", "VBELN", "POSNR"],
            target_entities: &["EventStore::stock.received", "HanaDomain::inventory_mmbe"],
            ui_destinations: &["/operations/inventory", "/operations/planning"],
            business_need_note: None,
        },
        "LQUA" | "LAGP" => TableCatalogSpec {
            domain: "WM/Warehouse",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "wm_quant",
            key_cols: &["LGNUM", "LQNUM", "LGTYP", "LGPLA", "MATNR"],
            target_entities: &["HanaDomain::ops_wm_pm_qm"],
            ui_destinations: &["/operations/inventory"],
            business_need_note: None,
        },
        "QALS" | "QAVE" => TableCatalogSpec {
            domain: "QM",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "inspection_lot",
            key_cols: &["PRUEFLOS"],
            target_entities: &["HanaDomain::inventory_mmbe"],
            ui_destinations: &["/operations/inventory"],
            business_need_note: None,
        },
        "QMEL" | "QMFE" => TableCatalogSpec {
            domain: "QM/Field",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "quality_notification",
            key_cols: &["QMNUM", "FENUM"],
            target_entities: &["HanaDomain::ops_wm_pm_qm"],
            ui_destinations: &["/operations/quality", "/engineering/changes"],
            business_need_note: None,
        },
        "EQUI" | "IFLOT" | "IFLOTX" | "AFIH" => TableCatalogSpec {
            domain: "PM/Maintenance",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "maintenance",
            key_cols: &["EQUNR", "TPLNR", "AUFNR"],
            target_entities: &["HanaDomain::ops_wm_pm_qm"],
            ui_destinations: &["/operations/planning"],
            business_need_note: None,
        },
        // BOM & Routing
        "MAST" | "STKO" | "STAS" | "STPO" => TableCatalogSpec {
            domain: "PP/BOM",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "bom",
            key_cols: &["STLNR", "STLAL", "STLKN", "MATNR", "WERKS", "POSNR", "IDNRK"],
            target_entities: &["MasterStore::Bom", "OData::MaterialBOM", "HanaDomain::mrp_bom"],
            ui_destinations: &["/operations/planning", "/engineering/changes"],
            business_need_note: None,
        },
        "MAPL" | "PLKO" | "PLAS" | "PLPO" => TableCatalogSpec {
            domain: "PP/Routing",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "routing",
            key_cols: &["PLNNR", "PLNAL", "PLNKN", "VORNR", "MATNR"],
            target_entities: &["MasterStore::Routing"],
            ui_destinations: &["/operations/planning"],
            business_need_note: None,
        },
        "CRHD" | "CRTX" | "KAKO" => TableCatalogSpec {
            domain: "PP/WorkCenter",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "work_center",
            key_cols: &["OBJID", "ARBPL", "WERKS", "KAPID"],
            target_entities: &["MasterStore::WorkCenter"],
            ui_destinations: &["/operations/planning"],
            business_need_note: None,
        },
        // MRP Supply / Demand & Sourcing
        "EINA" | "EINE" | "EORD" | "EQUK" | "EQUP" => TableCatalogSpec {
            domain: "MM/Sourcing",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "sourcing",
            key_cols: &["INFNR", "EKORG", "MATNR", "WERKS", "LIFNR", "QUNUM", "QUPOS"],
            target_entities: &["HanaDomain::mrp_bom", "HanaDomain::procure_mm"],
            ui_destinations: &["/operations/planning"],
            business_need_note: None,
        },
        "EBAN" | "PLAF" | "PBIM" | "PBED" => TableCatalogSpec {
            domain: "PP/MRP",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "mrp_element",
            key_cols: &["BANFN", "BNFPO", "PLNUM", "BDZEI", "PDATU"],
            target_entities: &["HanaDomain::mrp_bom"],
            ui_destinations: &["/operations/planning"],
            business_need_note: None,
        },
        "EKKO" | "EKPO" | "EKET" | "EKBE" => TableCatalogSpec {
            domain: "MM/Purchasing",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "purchase_order",
            key_cols: &["EBELN", "EBELP", "ETENR", "BELNR"],
            target_entities: &["MasterStore::PurchaseOrder", "EventStore::po.*", "OData::PurchaseOrder", "HanaDomain::procure_mm"],
            ui_destinations: &["/operations/planning"],
            business_need_note: None,
        },
        // Sales SD
        "VBAK" | "VBAP" | "VBEP" | "VBPA" | "VBKD" | "VBFA" | "PRCD_ELEMENTS" | "UKMBP_CMS_SGM"
        | "UKM_ITEM" | "UKM_TOTALS" | "LIKP" | "LIPS" | "VBRK" | "VBRP" | "FPLA" | "FPLT" => {
            TableCatalogSpec {
                domain: "SD",
                status: TableMappingStatus::MappedFirstClass,
                entity_kind: "sales_order",
                key_cols: &[
                    "VBELN", "POSNR", "ETENR", "PARVW", "VBELV", "KNUMV", "KPOSN", "STUNR",
                    "PARTNER", "FPLNR", "FPLTR",
                ],
                target_entities: &[
                    "MasterStore::SalesOrder",
                    "EventStore::so.created",
                    "OData::A_SalesOrder",
                    "HanaDomain::sales_sd",
                ],
                ui_destinations: &["/operations/sales"],
                business_need_note: None,
            }
        }
        // Production & Movements
        "AUFK" | "AFKO" | "AFPO" | "AFVC" | "AFRU" | "RESB" => TableCatalogSpec {
            domain: "PP/Production",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "work_order",
            key_cols: &["AUFNR", "POSNR", "VORNR", "RSNUM", "RSPOS", "RUECK"],
            target_entities: &["MasterStore::WorkOrder", "EventStore::wo.created", "HanaDomain::engineering_plm"],
            ui_destinations: &["/engineering/changes", "/operations/planning"],
            business_need_note: None,
        },
        "MATDOC" => TableCatalogSpec {
            domain: "MM/Inventory",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "material_doc",
            key_cols: &["MBLNR", "MJAHR", "ZEILE"],
            target_entities: &["OData::A_MaterialDocumentHeader", "HanaDomain::procure_mm"],
            ui_destinations: &["/operations/inventory", "/operations/planning"],
            business_need_note: None,
        },
        // Finance, Controlling, Assets, ML, Treasury, Audit
        "SKA1" | "SKAT" | "SKB1" => TableCatalogSpec {
            domain: "FI/GL",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "account",
            key_cols: &["SAKNR", "BUKRS", "KTOPL", "SPRAS"],
            target_entities: &["MasterStore::master_accounts"],
            ui_destinations: &["/books/reports"],
            business_need_note: None,
        },
        "BKPF" | "ACDOCA" | "CSKS" | "CEPC" | "PRPS" => TableCatalogSpec {
            domain: "FI/CO",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "journal_entry",
            key_cols: &["RLDNR", "RBUKRS", "BUKRS", "GJAHR", "BELNR", "DOCLN", "KOSTL", "PRCTR", "POSID", "PSPNR"],
            target_entities: &["EventStore::journal.posted", "HanaDomain::finance_fi", "HanaDomain::basis_org"],
            ui_destinations: &["/books/reports"],
            business_need_note: None,
        },
        "RBKP" | "RSEG" => TableCatalogSpec {
            domain: "FI/AP",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "miro_invoice",
            key_cols: &["BELNR", "GJAHR", "BUZEI"],
            target_entities: &["HanaDomain::finance_fi"],
            ui_destinations: &["/books/reports"],
            business_need_note: None,
        },
        "ANLA" | "ANLB" | "ANLC" | "ANLZ" => TableCatalogSpec {
            domain: "FI/AA",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "fixed_asset",
            key_cols: &["BUKRS", "ANLN1", "ANLN2", "GJAHR", "AFABE"],
            target_entities: &["MasterStore::FixedAsset", "HanaDomain::finance_fi"],
            ui_destinations: &["/books/reports"],
            business_need_note: None,
        },
        "CKMLHD" | "CKMLCR" => TableCatalogSpec {
            domain: "CO/ML",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "material_ledger",
            key_cols: &["KALNR", "BDATJ", "POPER", "CURTP"],
            target_entities: &["HanaDomain::finance_fi"],
            ui_destinations: &["/books/reports"],
            business_need_note: None,
        },
        "FEBKO" | "FEBEP" | "FEBRE" | "REGUH" | "REGUP" | "FQM_FLOW" => TableCatalogSpec {
            domain: "FI/Treasury",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "treasury",
            key_cols: &["KUKEY", "ESNUM", "LAUFD", "LAUFI", "ZBUKR", "VBLNR", "FLOW_ID"],
            target_entities: &["HanaDomain::treasury_fi"],
            ui_destinations: &["/books/reports"],
            business_need_note: None,
        },
        "CDHDR" | "CDPOS" => TableCatalogSpec {
            domain: "FI/Audit",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "change_audit",
            key_cols: &["OBJECTCLAS", "OBJECTID", "CHANGENR", "TABNAME", "FNAME"],
            target_entities: &["HanaDomain::change_audit"],
            ui_destinations: &["/books/reports"],
            business_need_note: None,
        },
        // PLM / ECM / DMS / Classification
        "AENR" | "AEOI" => TableCatalogSpec {
            domain: "PLM/ECM",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "eco",
            key_cols: &["AENNR", "OBJKT", "AETYP"],
            target_entities: &["HanaDomain::engineering_plm"],
            ui_destinations: &["/engineering/changes"],
            business_need_note: None,
        },
        "DRAW" | "DRAD" | "DRAT" => TableCatalogSpec {
            domain: "PLM/DMS",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "dms_document",
            key_cols: &["DOKAR", "DOKNR", "DOKVR", "DOKTL", "DOKOB", "OBJKY"],
            target_entities: &["HanaDomain::engineering_plm"],
            ui_destinations: &["/engineering/parts", "/engineering/changes"],
            business_need_note: None,
        },
        "KLAH" | "KSSK" | "CABN" | "CAWN" | "AUSP" => TableCatalogSpec {
            domain: "PLM/Class",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "classification",
            key_cols: &["OBJEK", "KLART", "CLASS", "ATINN", "ATNAM", "ATWRT"],
            target_entities: &["HanaDomain::engineering_plm", "HanaDomain::sales_sd"],
            ui_destinations: &["/engineering/parts", "/operations/sales"],
            business_need_note: None,
        },
        _ => TableCatalogSpec {
            domain: "Raw Preserved",
            status: TableMappingStatus::PreservedRaw,
            entity_kind: "custom_table",
            key_cols: &["ID", "MATNR", "BELNR", "VBELN", "EBELN"],
            target_entities: &["HanaSandboxStore::hana_custom_tables"],
            ui_destinations: &["/operations/integrations"],
            business_need_note: Some(
                "Unmodeled SAP table preserved 100% raw in hana_custom_tables with zero column drops.",
            ),
        },
    }
}

/// Exact set of SAP columns genuinely read & parsed by `basis.rs` / `ingestor.rs` for each
/// `MappedFirstClass` table. Used to compute an honest `columns_mapped_first_class` scorecard
/// (any remaining non-`ZZ_*` columns on a first-class table are honestly counted under
/// `columns_preserved_raw` and preserved 100% lossless in `hana_lineage_extensions.raw_columns`).
fn mapped_columns_for_table(canonical: &str) -> &'static [&'static str] {
    match canonical {
        "T000" => &["MANDT", "MTEXT", "ORT01", "MWAER", "CCCATEGORY"],
        "T001" => &["MANDT", "BUKRS", "BUTXT", "ORT01", "LAND1", "WAERS", "KTOPL", "PERIV", "OPVAR", "KKBER"],
        "T001K" => &["MANDT", "BWKEY", "BUKRS"],
        "T001W" => &["MANDT", "WERKS", "NAME1", "BWKEY", "BUKRS", "ORT01", "LAND1", "FABKL"],
        "T001L" => &["MANDT", "WERKS", "LGORT", "LGOBE"],
        "TVKO" => &["MANDT", "VKORG", "BUKRS", "WAERS", "VTEXT", "TXNAM_ADR"],
        "T141" => &["MANDT", "MMSTA", "MTSTB", "DEINB", "DFERT", "DSTLK"],
        "T141T" => &["MANDT", "SPRAS", "MMSTA", "MTSTB"],
        "FINSC_LEDGER" => &["MANDT", "RLDNR", "XLEADING", "NAME", "LTEXT", "CURTP", "CURTPK", "WAERS", "RKCUR"],
        "TCURX" => &["CURRKEY", "CURRDEC"],
        "TCURR" => &["MANDT", "KURST", "FCURR", "TCURR", "GDATU", "UKURS"],
        "TCURF" => &["MANDT", "KURST", "FCURR", "TCURR", "GDATU", "FFACT", "TFACT"],
        "T006" => &["MANDT", "MSEHI", "ISOCODE", "DIMID"],
        "T006A" => &["MANDT", "SPRAS", "LANGU", "MSEHI", "MSEH3", "MSEHT"],
        "T009" => &["MANDT", "PERIV", "XKALE", "ANZBP", "ANZSP", "LTEXT", "TEXT"],
        "T009B" => &["MANDT", "PERIV", "BDATJ", "BUMON", "BUTAG", "POPER", "RELJR"],
        "T001B" => &["MANDT", "BUKRS", "OPVAR", "MKOAR", "BKONT", "VKONT", "FRYE1", "FRPE1", "TOYE1", "TOPE1", "FRYE2", "FRPE2", "TOYE2", "TOPE2"],
        "T007A" => &["MANDT", "KALSM", "MWSKZ", "MWART", "KBETR", "TAX_RATE", "TEXT1"],
        "T007S" => &["MANDT", "SPRAS", "KALSM", "MWSKZ", "TEXT1"],
        "T093" => &["MANDT", "BUKRS", "AFAPL", "AFABE", "LDGRP", "RLDNR", "AREA_NAME", "AFABEZ", "NAME"],
        "JEST" => &["MANDT", "OBJNR", "STAT", "INACT"],
        "TJ02T" => &["SPRAS", "ISTAT", "TXT04", "TXT30"],
        "BUT000" => &["MANDT", "PARTNER", "PARTNER_GUID", "BU_GROUP", "NAME_ORG1", "NAME_ORG2", "NAME1", "NAME_FIRST", "NAME_LAST", "BIRTHDT", "BIRTHPL", "ADDRNUMBER", "LAND1", "ORT01"],
        "BUT100" => &["MANDT", "PARTNER", "RLTYP"],
        "BUT020" => &["MANDT", "PARTNER", "ADDRNUMBER"],
        "BUT0BK" => &["MANDT", "PARTNER", "BKVID", "BANKS", "BANKL", "BANKN", "BKONT", "BKREF", "KOINH", "IBAN"],
        "TIBAN" => &["MANDT", "BANKS", "BANKL", "BANKN", "BKONT", "IBAN"],
        "DFKKBPTAXNUM" => &["MANDT", "PARTNER", "TAXTYPE", "TAXNUM", "TAXNUMXL"],
        "ADRC" => &["MANDT", "ADDRNUMBER", "CITY1", "COUNTRY", "STREET", "HOUSE_NUM1", "MC_STREET", "STR_SUPPL1", "STR_SUPPL2", "STR_SUPPL3", "POST_CODE1", "REGION", "TEL_NUMBER"],
        "ADR2" => &["MANDT", "ADDRNUMBER", "TEL_NUMBER", "TELNR_LONG", "TELNR_CALL"],
        "ADR6" => &["MANDT", "ADDRNUMBER", "CONSNUMBER", "FLGDEFAULT", "SMTP_ADDR", "SMTP_SRCH"],
        "CVI_CUST_LINK" => &["MANDT", "PARTNER_GUID", "PARTNER", "CUSTOMER", "KUNNR"],
        "CVI_VEND_LINK" => &["MANDT", "PARTNER_GUID", "PARTNER", "VENDOR", "LIFNR"],
        "KNA1" => &["MANDT", "KUNNR", "NAME1", "LAND1", "ORT01", "REGIO", "PSTLZ", "STRAS", "TELF1", "STCEG", "STCD1", "STCD2", "ADRNR", "ADDRNUMBER", "SMTP_ADDR", "LOEVM"],
        "KNB1" => &["MANDT", "KUNNR", "BUKRS", "AKONT", "ZTERM", "SPERR", "LOEVM"],
        "KNVV" => &["MANDT", "KUNNR", "VKORG", "VTWEG", "SPART", "WAERS", "INCO1", "INCO2", "ZTERM", "KONDA", "LPRIO", "LOEVM"],
        "KNVP" => &["MANDT", "KUNNR", "VKORG", "VTWEG", "SPART", "PARVW", "KUNN2"],
        "LFA1" => &["MANDT", "LIFNR", "NAME1", "LAND1", "ORT01", "REGIO", "PSTLZ", "STRAS", "TELF1", "STCEG", "STCD1", "STCD2", "STCD3", "STCD4", "STCD5", "ADRNR", "ADDRNUMBER", "SMTP_ADDR", "VBUND", "LOEVM"],
        "LFB1" => &["MANDT", "LIFNR", "BUKRS", "AKONT", "ZTERM", "SPERR", "LOEVM"],
        "LFM1" => &["MANDT", "LIFNR", "EKORG", "WAERS", "ZTERM", "SPERM", "LOEVM"],
        "MARA" => &["MANDT", "MATNR", "MTART", "MEINS", "MATKL", "BRGEW", "NTGEW", "GEWEI", "MSTAE", "ZEINR", "XCHPF", "MHDHB", "LVORM", "MAKTX"],
        "MAKT" => &["MANDT", "MATNR", "SPRAS", "LANGU", "MAKTX"],
        "MARC" => &["MANDT", "MATNR", "WERKS", "DISMM", "DISPO", "DISLS", "PLIFZ", "DZEIT", "WEBAZ", "EISBE", "MINBE", "MABST", "BSTMI", "BSTMA", "BSTRF", "BESKZ", "SOBSL", "MMSTA", "MMSTD", "REVLV", "TRAME", "LVORM"],
        "MBEW" => &["MANDT", "MATNR", "BWKEY", "BWTAR", "BKLAS", "VPRSV", "STPRS", "VERPR", "PEINH", "LBKUM", "SALK3", "WAERS"],
        "MARM" => &["MANDT", "MATNR", "MEINH", "UMREZ", "UMREN"],
        "MARD" => &["MANDT", "MATNR", "WERKS", "LGORT", "LABST", "INSME", "SPEME", "RETME", "UMLME", "EINME", "LVORM"],
        "MSLB" => &["MANDT", "MATNR", "WERKS", "LIFNR", "SOBKZ", "LBLAB", "LBINS", "LBEIN"],
        "MSKA" => &["MANDT", "MATNR", "WERKS", "LGORT", "SOBKZ", "VBELN", "POSNR", "KALAB", "KAINS", "KASPE"],
        "MKOL" => &["MANDT", "MATNR", "WERKS", "LGORT", "LIFNR", "SOBKZ", "SLABS", "SINSM", "SSPEM"],
        "MCHB" => &["MANDT", "MATNR", "WERKS", "LGORT", "CHARG", "CLABS", "CINSM", "CSPEM", "CRETM"],
        "MCHA" => &["MANDT", "MATNR", "WERKS", "CHARG", "VFDAT", "ZUSCH"],
        "MCH1" => &["MANDT", "MATNR", "CHARG", "VFDAT"],
        "LQUA" => &["MANDT", "LGNUM", "LQNUM", "LGTYP", "LGPLA", "WERKS", "LGORT", "MATNR", "CHARG", "VERME", "EINME", "AUSME", "BESTQ", "SPGRU", "MEINS"],
        "LAGP" => &["MANDT", "LGNUM", "LGTYP", "LGPLA", "SKZUA", "SKZUE", "SPGRU"],
        "QALS" => &["MANDT", "PRUEFLOS", "WERKS", "MATNR", "CHARG", "EBELN", "LIFNR", "AUFNR", "LOSMENGE", "MENGENEINH", "STAT", "OBJNR"],
        "QAVE" => &["MANDT", "PRUEFLOS", "VCODE", "VDATUM"],
        "QMEL" => &["MANDT", "QMNUM", "QMART", "QMTXT", "MAWERK", "WERKS", "MATNR", "CHARG", "SERNR", "KUNUM", "LIFNUM", "QMDAT", "AENNR", "OBJNR"],
        "QMFE" => &["MANDT", "QMNUM", "FENUM", "FEGRP", "FECOD", "FETXT", "ANZFEHLER"],
        "EQUI" => &["MANDT", "EQUNR", "EQKTX", "SWERK", "WERKS", "TPLNR", "GEWRK", "ARBID", "ARBPL", "EQART", "OBJNR"],
        "IFLOT" => &["MANDT", "TPLNR", "PLTXT", "SWERK"],
        "IFLOTX" => &["MANDT", "SPRAS", "TPLNR", "PLTXT"],
        "AFIH" => &["MANDT", "AUFNR", "EQUNR", "TPLNR", "INGPR", "PRIOK", "ILART", "GEWRK", "ARBID", "ARBPL"],
        "MAST" => &["MANDT", "MATNR", "WERKS", "STLAN", "STLNR", "STLAL"],
        "STKO" => &["MANDT", "STLTY", "STLNR", "STLAL", "STLST", "BMENG", "BMEIN", "DATUV", "DATUB", "MATNR", "WERKS"],
        "STAS" => &["MANDT", "STLTY", "STLNR", "STLAL", "STLKN", "LKENZ"],
        "STPO" => &["MANDT", "STLTY", "STLNR", "STLKN", "POSNR", "IDNRK", "MENGE", "MEINS", "DUMPS", "DATUV", "DATUB", "ALPGR", "ALPST", "ALPRF", "EWAHR", "AENNR", "AUSCH", "LKENZ", "MATNR", "WERKS"],
        "MAPL" => &["MANDT", "MATNR", "WERKS", "PLNTY", "PLNNR", "PLNAL"],
        "PLKO" => &["MANDT", "PLNTY", "PLNNR", "PLNAL", "KTEXT", "MATNR", "WERKS"],
        "PLAS" => &["MANDT", "PLNTY", "PLNNR", "PLNAL", "PLNKN", "LOEKZ"],
        "PLPO" => &["MANDT", "PLNTY", "PLNNR", "PLNKN", "VORNR", "ARBID", "ARBPL", "STEUS", "BMSCH", "VGW01", "VGE01", "VGW02", "VGE02", "LTXA1", "LOEKZ"],
        "CRHD" => &["MANDT", "OBJID", "WERKS", "ARBPL", "KAPID", "KTEXT", "LVORM"],
        "CRTX" => &["MANDT", "OBJID", "SPRAS", "KTEXT"],
        "KAKO" => &["MANDT", "KAPID", "CAP_MIN", "BEGZT", "ENDZT", "PAUSE", "NGRAD", "ANZHL"],
        "EINA" => &["MANDT", "INFNR", "MATNR", "LIFNR", "MEINS", "IDNLF", "LOEKZ"],
        "EINE" => &["MANDT", "INFNR", "EKORG", "WERKS", "ESOKZ", "NETPR", "PEINH", "WAERS", "APLFZ", "MINBM", "LOEKZ"],
        "EORD" => &["MANDT", "MATNR", "WERKS", "ZEORD", "LIFNR", "VDATU", "BDATU", "FESKZ", "NOTKZ", "AUTET"],
        "EQUK" => &["MANDT", "QUNUM", "MATNR", "WERKS", "VDATU", "BDATU"],
        "EQUP" => &["MANDT", "QUNUM", "QUPOS", "LIFNR", "QUOTE", "MENGU", "BASMG"],
        "EBAN" => &["MANDT", "BANFN", "BNFPO", "MATNR", "WERKS", "MENGE", "BSMNG", "MEINS", "LFDAT", "STATU", "LOEKZ", "EBAKZ", "FLIEF", "EBELN"],
        "PLAF" => &["MANDT", "PLNUM", "MATNR", "PLWRK", "WERKS", "GSMNG", "MEINS", "PSTTR", "PEDTR", "PAART", "AUFFX", "KDAUF", "KDPOS"],
        "PBIM" => &["MANDT", "BDZEI", "MATNR", "WERKS", "BEDAE", "VERSB", "VERVS"],
        "PBED" => &["MANDT", "BDZEI", "PDATU", "PLNMG", "ENTMG", "MEINS"],
        "EKKO" => &["MANDT", "EBELN", "BUKRS", "BSART", "LIFNR", "WAERS", "BEDAT", "LOEKZ"],
        "EKPO" => &["MANDT", "EBELN", "EBELP", "MATNR", "WERKS", "MENGE", "MEINS", "NETPR", "PEINH", "PSTYP", "WAERS", "ELIKZ", "EREKZ", "LOEKZ", "KNTTP"],
        "EKET" => &["MANDT", "EBELN", "EBELP", "ETENR", "EINDT", "MENGE", "WEMNG"],
        "EKBE" => &["MANDT", "EBELN", "EBELP", "VGABE", "GJAHR", "BELNR", "BUZEI", "BWART", "SHKZG", "MENGE", "WRBTR", "DMBTR", "WAERS", "BUDAT"],
        "VBAK" => &["MANDT", "VBELN", "AUART", "VKORG", "BUKRS_VF", "KKBER", "KUNNR", "WAERK", "AUDAT", "VDATU", "KNUMV", "VGBEL", "BSTNK", "CMGST", "LIFSK", "FAKSK"],
        "VBAP" => &["MANDT", "VBELN", "POSNR", "MATNR", "WERKS", "KWMENG", "VRKME", "NETWR", "PSTYV", "ABGRU", "LIFSK", "CUOBJ", "PS_PSP_PNR", "FPLNR"],
        "VBEP" => &["MANDT", "VBELN", "POSNR", "ETENR", "EDATU", "WMENG", "BMENG"],
        "VBPA" => &["MANDT", "VBELN", "POSNR", "PARVW", "KUNNR", "LIFNR", "PERNR"],
        "VBKD" => &["MANDT", "VBELN", "POSNR", "INCO1", "INCO2", "ZTERM", "BSTKD", "FPLNR"],
        "VBFA" => &["MANDT", "VBELV", "POSNV", "VBELN", "POSNN", "VBTYP_V", "VBTYP_N", "RFMNG", "RFWRT", "WAERS"],
        "PRCD_ELEMENTS" => &["MANDT", "KNUMV", "KPOSN", "STUNR", "KSCHL", "KRECH", "KBETR", "KWERT", "WAERS", "KSTAT", "KINAK", "MWSK1", "VARCOND"],
        "UKMBP_CMS_SGM" => &["MANDT", "PARTNER", "CREDIT_SGMNT", "CREDIT_LIMIT", "OPEN_EXPOSURE", "CURRENCY", "XBLOCKED"],
        "UKM_ITEM" | "UKM_TOTALS" => &["MANDT", "PARTNER", "CREDIT_SGMNT", "AMOUNT", "CURRENCY", "OPEN_AMOUNT"],
        "LIKP" => &["MANDT", "VBELN", "LFART", "VSTEL", "KUNNR", "WBSTK", "WADAT_IST"],
        "LIPS" => &["MANDT", "VBELN", "POSNR", "MATNR", "WERKS", "LGORT", "CHARG", "LFIMG", "VRKME", "VGBEL", "VGPOS"],
        "VBRK" => &["MANDT", "VBELN", "FKART", "VKORG", "BUKRS", "KUNRG", "WAERK", "FKDAT", "NETWR", "FKSTO"],
        "VBRP" => &["MANDT", "VBELN", "POSNR", "MATNR", "FKIMG", "NETWR", "VGBEL", "VGPOS", "AUBEL", "AUPOS"],
        "FPLA" => &["MANDT", "FPLNR", "FPLART", "VBELN", "POSNR"],
        "FPLT" => &["MANDT", "FPLNR", "FPLTR", "AFDAT", "FKDAT", "FPROZ", "FAKWR", "WAERS", "FAKSP", "FKSAF", "MLSTN", "TETXT"],
        "AUFK" => &["MANDT", "AUFNR", "AUART", "AUTYP", "BUKRS", "WERKS", "KTEXT", "OBJNR", "LOEKZ", "PSPEL", "AENNR"],
        "AFKO" => &["MANDT", "AUFNR", "AUFPL", "PLNBEZ", "MATNR", "WERKS", "GAMNG", "GMEIN", "GSTRP", "GLTRP", "REVLV", "AENNR"],
        "AFPO" => &["MANDT", "AUFNR", "POSNR", "MATNR", "PSMNG", "WEMNG", "DWERK", "REVLV", "ELIKZ", "KDAUF", "KDPOS", "PROJN"],
        "AFVC" => &["MANDT", "AUFNR", "AUFPL", "VORNR", "ARBID", "ARBPL", "STEUS", "LTXA1"],
        "AFRU" => &["MANDT", "RUECK", "AUFNR", "VORNR", "ARBID", "ARBPL", "LMNGA", "XMNGA", "BUDAT", "STOKZ", "STZHL"],
        "RESB" => &["MANDT", "RSNUM", "RSPOS", "AUFNR", "EBELN", "EBELP", "MATNR", "WERKS", "BDMNG", "ENMNG", "MEINS", "XLOEK", "KZEAR"],
        "MATDOC" => &["MANDT", "MBLNR", "MJAHR", "ZEILE", "BWART", "SOBKZ", "MATNR", "WERKS", "LGORT", "LIFNR", "EBELN", "EBELP", "KDAUF", "KDPOS", "MENGE", "MEINS", "DMBTR", "WAERS", "SHKZG", "BUDAT", "CANCELLED"],
        "SKA1" => &["MANDT", "KTOPL", "SAKNR", "XBILK", "KTOKS", "GVTYP"],
        "SKAT" => &["MANDT", "SPRAS", "LANGU", "KTOPL", "SAKNR", "TXT20", "TXT50"],
        "SKB1" => &["MANDT", "BUKRS", "SAKNR", "WAERS", "MITKZ"],
        "BKPF" => &["MANDT", "BUKRS", "BELNR", "GJAHR", "MONAT", "BLART", "BLDAT", "BUDAT", "WAERS", "XBLNR", "STBLG", "STJAH", "BSTAT", "USNAM"],
        "ACDOCA" => &["RCLNT", "RLDNR", "RBUKRS", "GJAHR", "POPER", "BSTAT", "KOART", "MWSKZ", "BELNR", "DOCLN", "RACCT", "BUDAT", "BLART", "KTOSL", "RWCUR", "RTCUR", "WSL", "TSL", "RHCUR", "HSL", "RKCUR", "KSL", "RASSC", "VBUND", "RCNTR", "PRCTR", "SEGMENT", "PS_POSID", "AUGBL", "AUGDT", "REBZG", "EBELN", "EBELP", "LIFNR", "KUNNR", "SGTXT"],
        "RBKP" => &["MANDT", "BELNR", "GJAHR", "BUKRS", "LIFNR", "WAERS", "RBSTAT", "ZLSPR", "RMWWR", "BLDAT", "BUDAT", "XRECH", "STBLG"],
        "RSEG" => &["MANDT", "BELNR", "GJAHR", "BUZEI", "EBELN", "EBELP", "MATNR", "WERKS", "MENGE", "WRBTR", "SHKZG", "SPGRP", "SPGRM"],
        "ANLA" => &["MANDT", "BUKRS", "ANLN1", "ANLN2", "ANLKL", "TXT50", "AKTIV", "DEAKT"],
        "ANLB" => &["MANDT", "BUKRS", "ANLN1", "ANLN2", "AFABE", "AFASL", "NDJAR"],
        "ANLC" => &["MANDT", "BUKRS", "ANLN1", "ANLN2", "GJAHR", "AFABE", "KANSW", "ANSWL", "KNAFA", "NAFAP", "AFASL_TEXT"],
        "ANLZ" => &["MANDT", "BUKRS", "ANLN1", "ANLN2", "KOSTL", "BDATU"],
        "CKMLHD" => &["MANDT", "KALNR", "MATNR", "BWKEY"],
        "CKMLCR" => &["MANDT", "KALNR", "BDATJ", "POPER", "CURTP", "WAERS", "VPRSV", "STPRS", "PVPRS", "PEINH", "PRDM"],
        "CSKS" => &["MANDT", "KOKRS", "KOSTL", "BUKRS", "PRCTR", "KHINR", "DATAB", "DATBI", "KTEXT", "LTEXT"],
        "CEPC" => &["MANDT", "KOKRS", "PRCTR", "SEGMENT", "DATAB", "DATBI", "KTEXT", "LTEXT"],
        "PRPS" => &["MANDT", "PSPNR", "POSID", "POST1", "PBUKR", "PRCTR", "STUFE"],
        "FEBKO" => &["MANDT", "KUKEY", "BUKRS", "HBKID", "HKTID", "AZNUM", "AZDAT", "WAERS", "SSBTR", "ESBTR"],
        "FEBEP" => &["MANDT", "KUKEY", "ESNUM", "BVDAT", "BUDAT", "KWBTR", "KWBAER", "WAERS", "EPVOZ", "PARTN", "KTONR", "BELNR", "VWEZW"],
        "FEBRE" => &["MANDT", "KUKEY", "ESNUM", "RSNUM", "VWEZW"],
        "REGUH" => &["MANDT", "LAUFD", "LAUFI", "ZBUKR", "LIFNR", "KUNNR", "WAERS", "RWBTR", "RZAWE", "ZIBAN", "ZBNKN", "ZBNKL", "ZNME1", "EMPFG", "VBLNR"],
        "REGUP" => &["MANDT", "LAUFD", "LAUFI", "ZBUKR", "LIFNR", "BELNR", "WRBTR", "WAERS"],
        "FQM_FLOW" => &["MANDT", "FLOW_ID", "COMPANY_CODE", "BUKRS", "TRANSACTION_DATE", "BUDAT", "CURRENCY", "WAERS", "AMOUNT", "PLANNING_LEVEL", "EBENE", "CERTAINTY_LEVEL", "FLOW_TYPE", "BANK_ACCOUNT"],
        "CDHDR" => &["MANDT", "OBJECTCLAS", "OBJECTID", "CHANGENR", "USERNAME", "UDATE", "UTIME", "TCODE"],
        "CDPOS" => &["MANDT", "OBJECTCLAS", "OBJECTID", "CHANGENR", "TABNAME", "TABKEY", "FNAME", "CHNGIND", "VALUE_OLD", "VALUE_NEW"],
        "AENR" => &["MANDT", "AENNR", "DATUV", "AENST", "RLKEY", "AETXT", "AEGRU"],
        "AEOI" => &["MANDT", "AENNR", "AETYP", "OBJKT", "REVLV", "FROM_REV", "TO_REV", "OITXT"],
        "DRAW" => &["MANDT", "DOKAR", "DOKNR", "DOKVR", "DOKTL", "DOKST", "LOEDK"],
        "DRAD" => &["MANDT", "DOKAR", "DOKNR", "DOKVR", "DOKTL", "DOKOB", "OBJKY"],
        "DRAT" => &["MANDT", "DOKAR", "DOKNR", "DOKVR", "DOKTL", "LANGU", "SPRAS", "DKTXT"],
        "KLAH" => &["MANDT", "CLINT", "KLART", "CLASS"],
        "KSSK" => &["MANDT", "OBJEK", "KLART", "CLINT", "CLASS"],
        "CABN" => &["MANDT", "ATINN", "ATNAM", "ATFOR", "MSEHI"],
        "CAWN" => &["MANDT", "ATINN", "ATZHL", "ATWRT", "ATWTB"],
        "AUSP" => &["MANDT", "OBJEK", "ATINN", "KLART", "ATNAM", "ATWRT", "ATFLV", "LKENZ"],
        _ => &[],
    }
}

fn col<'a>(row: &'a HanaRow, key: &str) -> &'a str {
    row.get(key).map(|s| s.trim()).unwrap_or("")
}

fn opt_col(row: &HanaRow, key: &str) -> Option<String> {
    let v = col(row, key);
    if v.is_empty() {
        None
    } else {
        Some(v.to_string())
    }
}

fn col_any<'a>(row: &'a HanaRow, keys: &[&str]) -> &'a str {
    for k in keys {
        let v = col(row, k);
        if !v.is_empty() {
            return v;
        }
    }
    ""
}

fn opt_col_any(row: &HanaRow, keys: &[&str]) -> Option<String> {
    let v = col_any(row, keys);
    if v.is_empty() {
        None
    } else {
        Some(v.to_string())
    }
}

/// Derives a deterministic RFC 4122 UUIDv5-shaped [`EventId`] from
/// `SHA-256("hana-event-v1|" + sandbox_id + "|" + mandt + "|" + company + "|" + source_table + "|" + composite_pk + "|" + kind)`
/// so re-running `ingest_hana_sandbox` produces 0 duplicate events or doubled balances.
pub fn deterministic_hana_event_id(
    sandbox_id: &str,
    mandt: &str,
    company: &str,
    source_table: &str,
    composite_pk: &str,
    kind: &str,
) -> EventId {
    let mut hasher = Sha256::new();
    hasher.update(b"hana-event-v1|");
    hasher.update(sandbox_id.as_bytes());
    hasher.update(b"|");
    hasher.update(mandt.as_bytes());
    hasher.update(b"|");
    hasher.update(company.as_bytes());
    hasher.update(b"|");
    hasher.update(source_table.as_bytes());
    hasher.update(b"|");
    hasher.update(composite_pk.as_bytes());
    hasher.update(b"|");
    hasher.update(kind.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    EventId(uuid::Uuid::from_bytes(bytes))
}

fn compose_sap_key(row: &HanaRow, key_cols: &[&str], fallback_idx: usize) -> String {
    let parts: Vec<String> = key_cols
        .iter()
        .filter_map(|k| opt_col(row, k))
        .collect();
    if parts.is_empty() {
        format!("ROW-{fallback_idx:05}")
    } else {
        parts.join("/")
    }
}

fn extract_zz_extensions(row: &HanaRow) -> BTreeMap<String, String> {
    let mut zz = BTreeMap::new();
    for (k, v) in row {
        if is_custom_z_column(k) && !v.trim().is_empty() {
            zz.insert(k.clone(), v.trim().to_string());
        }
    }
    zz
}

fn upsert_master<T: MasterEntity>(conn: &Connection, entity: &T) -> SapBridgeResult<()> {
    match MasterStore::get::<T>(conn, entity.entity_id())? {
        None => {
            MasterStore::create(conn, entity)?;
        }
        Some(existing) => {
            MasterStore::update(conn, entity, existing.version)?;
        }
    }
    Ok(())
}

fn date_to_utc(d: NaiveDate) -> chrono::DateTime<Utc> {
    let dt = d.and_hms_opt(12, 0, 0).expect("valid noon");
    Utc.from_utc_datetime(&dt)
}

fn parse_sap_hhmmss_minutes(raw: &str) -> Option<Decimal> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() == 6 {
        let hh = digits[0..2].parse::<u32>().ok()?;
        let mm = digits[2..4].parse::<u32>().ok()?;
        let ss = digits[4..6].parse::<u32>().ok()?;
        return Some(
            Decimal::from(hh * 60 + mm)
                + (Decimal::from(ss) / Decimal::from(60)).round_dp(2),
        );
    }
    parse_sap_decimal(raw).ok()
}

fn convert_sap_time_to_minutes(val: Decimal, unit_code: &str) -> Decimal {
    match unit_code.trim().to_ascii_uppercase().as_str() {
        "H" | "HR" | "HRS" | "HUR" | "STD" => (val * Decimal::from(60)).round_dp(4).normalize(),
        "S" | "SEC" => (val / Decimal::from(60)).round_dp(4).normalize(),
        "D" | "DAY" | "TAG" => (val * Decimal::from(1440)).round_dp(4).normalize(),
        _ => val,
    }
}

fn classify_sap_account(code_display: &str, xbilk: &str, ktoks: &str, gvtyp: &str) -> AccountType {
    let k = ktoks.trim().to_ascii_uppercase();
    if k.contains("CASH") || k.contains("AST") || k.contains("INV") || k.contains("AR") || k.contains("BANK") {
        return AccountType::Asset;
    }
    if k.contains("AP") || k.contains("LIAB") {
        return AccountType::Liability;
    }
    if k.contains("CLR") || k.contains("GRIR") {
        return AccountType::Clearing;
    }
    if k.contains("EQ") {
        return AccountType::Equity;
    }
    if k.contains("REV") || k.contains("ERL") {
        return AccountType::Revenue;
    }
    if k.contains("EXP") || k.contains("COGS") || k.contains("AUF") {
        return AccountType::Expense;
    }
    if code_display == "1590" {
        return AccountType::ContraAsset;
    }
    if code_display == "2110" {
        return AccountType::Clearing;
    }
    if !gvtyp.trim().is_empty() {
        // Explicit P&L indicator on SKA1
        return match code_display.chars().find(|c| *c != '0') {
            Some('4' | '8') => AccountType::Revenue,
            _ => AccountType::Expense,
        };
    }
    match code_display.chars().find(|c| *c != '0') {
        Some('1') => AccountType::Asset,
        Some('2') => AccountType::Liability,
        Some('3') => AccountType::Equity,
        Some('4') => AccountType::Revenue,
        Some('5' | '6' | '7' | '8' | '9') => AccountType::Expense,
        _ if xbilk.eq_ignore_ascii_case("X") => AccountType::Asset,
        _ => AccountType::Expense,
    }
}

fn partner_role_label(parvw: &str) -> &'static str {
    match parvw {
        "AG" | "SP" => "Sold-To Party",
        "WE" | "SH" => "Ship-To Party",
        "RE" | "BP" => "Bill-To Party",
        "RG" | "PY" => "Payer",
        _ => "Partner",
    }
}

fn vbtyp_label(vbtyp: &str) -> &'static str {
    match vbtyp {
        "G" => "Value Contract",
        "C" => "Sales Order",
        "H" => "Return Order",
        "K" => "Credit Memo Request",
        "J" => "Outbound Delivery",
        "T" => "Returns Delivery",
        "R" => "Goods Movement (PGI)",
        "M" => "Customer Invoice",
        "O" => "Credit Memo",
        "+" => "Accounting AR Document",
        _ => "SD Document",
    }
}

fn condition_description(kschl: &str) -> &'static str {
    match kschl {
        "PR00" => "Base List Price",
        "K004" => "Material Discount",
        "ZK07" => "Frame-Contract Rebate",
        "VA00" => "Variant Config Surcharge",
        "ZF00" => "Export/Hazmat Crate Surcharge",
        "HD00" => "Freight (Apportioned)",
        "MWST" => "Output VAT / Export Tax",
        "VPRS" => "Internal Standard Cost (Statistical)",
        "ZRSK" => "Restocking Fee / Dispute Deduction",
        _ => "Pricing Condition",
    }
}

fn inventory_class_for_mtart(mtart: &str) -> InventoryClass {
    match mtart.trim().to_ascii_uppercase().as_str() {
        "FERT" | "HAWA" | "KMAT" => InventoryClass::FinishedGoods,
        "HALB" => InventoryClass::Wip,
        _ => InventoryClass::Raw,
    }
}

fn item_kind_for_sap(mtart: &str, is_phantom: bool) -> ItemKind {
    if is_phantom {
        return ItemKind::Phantom;
    }
    match mtart.trim().to_ascii_uppercase().as_str() {
        "FERT" | "HALB" | "KMAT" => ItemKind::Manufactured,
        "DIEN" => ItemKind::Service,
        "NLAG" => ItemKind::NonInventory,
        _ => ItemKind::Purchased,
    }
}

fn normalize_aetyp(raw: &str) -> String {
    match raw.trim().to_ascii_uppercase().as_str() {
        "41" => "MARA".to_string(),
        "02" => "STPO".to_string(),
        "25" => "DRAW".to_string(),
        other => other.to_string(),
    }
}

fn timezone_for_country(country_iso2: &str) -> &'static str {
    match country_iso2.trim().to_ascii_uppercase().as_str() {
        "DE" => "Europe/Berlin",
        "NO" => "Europe/Oslo",
        "GB" | "UK" => "Europe/London",
        "NL" => "Europe/Amsterdam",
        "CZ" => "Europe/Prague",
        "JP" => "Asia/Tokyo",
        "MX" => "America/Mexico_City",
        _ => "America/Chicago",
    }
}

/// Executes a full read-only SAP HANA SQL sandbox ingestion into `TenantDb` using standard
/// [`HanaImportOptions`] (backwards-compatible entry point).
pub fn ingest_hana_sandbox<S: HanaSqlSource + ?Sized>(
    source: &S,
    db: &TenantDb,
    opts: &HanaImportOptions,
) -> SapBridgeResult<HanaImportReport> {
    let cfg = HanaImportConfig::from(opts.clone());
    ingest_hana_sandbox_with_config(source, db, &cfg)
}

/// Executes a full read-only SAP HANA SQL sandbox ingestion into `TenantDb` with full production
/// configuration (`HanaImportConfig`: schema prefix, fiscal-year cutoff, table allowlist/denylist,
/// fail-closed GDPR table filtering, chunked streaming, and source locator persistence).
pub fn ingest_hana_sandbox_with_config<S: HanaSqlSource + ?Sized>(
    source: &S,
    db: &TenantDb,
    cfg: &HanaImportConfig,
) -> SapBridgeResult<HanaImportReport> {
    let opts = &cfg.options;
    let run_id = format!("HANA-RUN-{}", uuid::Uuid::now_v7());
    let imported_at = Utc::now();
    let chunk_size = cfg.chunk_size.max(1);
    let masker = PiiMasker::new(
        opts.pii_secret_key
            .as_deref()
            .unwrap_or(&opts.sandbox_id)
            .as_bytes(),
    );

    let allowlist_set: BTreeSet<String> = cfg
        .table_allowlist
        .iter()
        .map(|t| normalize_sap_table_name(t))
        .filter(|t| !t.is_empty())
        .collect();
    let denylist_set: BTreeSet<String> = cfg
        .table_denylist
        .iter()
        .map(|t| normalize_sap_table_name(t))
        .filter(|t| !t.is_empty())
        .collect();

    // 1. Discover every table in the HANA source, normalize `SAPHANADB.*` prefixes, enforce
    //    fail-closed GDPR denylist, push `WHERE MANDT/RCLNT = ?` down to SQL, compute exact
    //    `GROUP BY` excluded-client stats without pulling excluded rows into RAM, and stream chunks!
    let raw_discovered_tables = source.list_tables()?;
    let mut ordered_tables: Vec<(String, String)> = Vec::with_capacity(raw_discovered_tables.len());
    let mut seen_canonical: BTreeSet<String> = BTreeSet::new();
    for raw_tbl in raw_discovered_tables {
        let canonical = normalize_sap_table_name(&raw_tbl);
        if canonical.is_empty() || !seen_canonical.insert(canonical.clone()) {
            continue;
        }
        ordered_tables.push((raw_tbl, canonical));
    }

    let mut table_cols: BTreeMap<String, Vec<HanaColumnMeta>> = BTreeMap::new();
    let mut table_source_counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut tables_excluded_gdpr: Vec<ExcludedTableNote> = Vec::new();
    let mut tables_excluded_policy: Vec<ExcludedTableNote> = Vec::new();
    let mut excluded_gdpr_set: BTreeSet<String> = BTreeSet::new();
    let mut excluded_policy_set: BTreeSet<String> = BTreeSet::new();
    let mut all_excluded_clients: BTreeSet<String> = BTreeSet::new();
    let mut total_decoy_rows_filtered: usize = 0;

    // Pre-pass: build ADDRNUMBER/ADRNR -> PARTNER map from BP/KNA1/LFA1 (already MANDT-filtered)
    // BEFORE streaming & masking ADR6 so emails mask deterministically with partner hints without
    // holding a second full-database unmasked copy in RAM!
    let mut addr_to_partner: BTreeMap<String, String> = BTreeMap::new();
    for (raw_tbl, canonical) in &ordered_tables {
        if !matches!(canonical.as_str(), "BUT000" | "BUT020" | "KNA1" | "LFA1") {
            continue;
        }
        if !allowlist_set.is_empty() && !allowlist_set.contains(canonical) {
            continue;
        }
        if denylist_set.contains(canonical) {
            continue;
        }
        let _ = source.query_rows_chunked(raw_tbl, Some(&opts.mandt), chunk_size, &mut |batch| {
            for r in batch {
                let addr = col_any(&r, &["ADDRNUMBER", "ADRNR"]).to_string();
                let partner = opt_col_any(&r, &["PARTNER", "KUNNR", "LIFNR"]);
                if !addr.is_empty()
                    && let Some(p) = partner
                {
                    addr_to_partner.insert(addr, p);
                }
            }
            Ok(())
        });
    }

    let mut tables: BTreeMap<String, Vec<HanaRow>> = BTreeMap::new();
    let mut mandt_leak_detected = false;

    for (raw_tbl, canonical) in &ordered_tables {
        let cols = source.describe_table(raw_tbl)?;
        table_cols.insert(canonical.clone(), cols.clone());

        // Fail-closed GDPR HR/Payroll/Security denylist
        if !cfg.allow_gdpr_sensitive_tables && is_gdpr_denied_table(canonical) {
            excluded_gdpr_set.insert(canonical.clone());
            tables_excluded_gdpr.push(ExcludedTableNote {
                sap_table: canonical.clone(),
                policy: "gdpr_fail_closed_denylist".to_string(),
                reason: gdpr_denial_reason(canonical),
                columns_discovered: cols.len(),
            });
            table_source_counts.insert(canonical.clone(), (0, 0));
            continue;
        }
        if denylist_set.contains(canonical)
            || (!allowlist_set.is_empty() && !allowlist_set.contains(canonical))
        {
            excluded_policy_set.insert(canonical.clone());
            tables_excluded_policy.push(ExcludedTableNote {
                sap_table: canonical.clone(),
                policy: "import_table_filter".to_string(),
                reason: format!("Excluded by explicit table allowlist/denylist policy ({canonical})."),
                columns_discovered: cols.len(),
            });
            table_source_counts.insert(canonical.clone(), (0, 0));
            continue;
        }

        // Exact T4 excluded-client GROUP BY stats pushed to SQL (ZERO excluded rows in RAM!)
        let excl_map = source.excluded_client_counts(raw_tbl, &opts.mandt)?;
        let mut filtered_other = 0usize;
        for (client_code, cnt) in excl_map {
            filtered_other += cnt;
            if !client_code.trim().is_empty() {
                all_excluded_clients.insert(client_code);
            }
        }
        total_decoy_rows_filtered += filtered_other;

        let is_tx_table = is_transactional_fy_table(canonical);
        let fy_for_table = if is_tx_table { cfg.fiscal_year_from } else { None };
        let posting_cutoff = if is_tx_table { cfg.posting_date_from } else { None };
        let mut kept_rows: Vec<HanaRow> = Vec::new();

        source.query_rows_chunked_filtered(
            raw_tbl,
            Some(&opts.mandt),
            fy_for_table,
            chunk_size,
            &mut |batch| {
                for mut r in batch {
                    // Defense-in-depth MANDT verification
                    if let Some(mval) = r.get("MANDT").or_else(|| r.get("RCLNT")) {
                        let mtrim = mval.trim();
                        if !opts.mandt.trim().is_empty() && mtrim != opts.mandt.trim() {
                            mandt_leak_detected = true;
                            filtered_other += 1;
                            total_decoy_rows_filtered += 1;
                            if !mtrim.is_empty() {
                                all_excluded_clients.insert(mtrim.to_string());
                            }
                            continue;
                        }
                    }
                    // Optional posting date cutoff on transactional tables
                    if let Some(min_date) = posting_cutoff
                        && let Some(raw_dt) = opt_col_any(&r, &["BUDAT", "UDATE", "AZDAT"])
                        && let Ok(Some(dt)) = parse_sap_opt_date(&raw_dt)
                        && dt < min_date
                    {
                        continue;
                    }
                    // Immediate per-chunk PII masking (ZERO unmasked second RAM copy!)
                    if opts.mask_pii {
                        let hint = opt_col_any(&r, &["PARTNER", "KUNNR", "LIFNR"]).or_else(|| {
                            let addr = col_any(&r, &["ADDRNUMBER", "ADRNR"]);
                            addr_to_partner.get(addr).cloned()
                        });
                        masker.mask_sap_row(canonical, &mut r, hint.as_deref());
                    }
                    kept_rows.push(r);
                }
                Ok(())
            },
        )?;

        let source_total = kept_rows.len() + filtered_other;
        table_source_counts.insert(canonical.clone(), (source_total, filtered_other));
        tables.insert(canonical.clone(), kept_rows);
    }

    let get_rows = |name: &str| -> &[HanaRow] {
        tables.get(name).map(Vec::as_slice).unwrap_or(&[])
    };

    // 2. SAP Basis Layer: T000, T001/T001K/T001W/T001L/T141/T141T, TVKO, FINSC_LEDGER,
    //    T009/T009B, T001B, T007A/T007S, T093, TCURX, TCURR/TCURF, T006/T006A/MARM, JEST, CSKS/CEPC/PRPS
    let mut topology = SapOrgTopology::from_tables(
        get_rows("T001"),
        get_rows("T001K"),
        get_rows("T001W"),
        get_rows("T001L"),
        get_rows("T141"),
    )?;
    topology.enrich_t000(get_rows("T000"), &opts.mandt);
    topology.enrich_finsc_ledger(get_rows("FINSC_LEDGER"));
    topology.enrich_tvko(get_rows("TVKO"));
    topology.enrich_t141t(get_rows("T141T"));
    topology.enrich_t009(get_rows("T009"), get_rows("T009B"));
    topology.enrich_t001b(get_rows("T001B"));
    topology.enrich_t007a(get_rows("T007A"), get_rows("T007S"));
    topology.enrich_t093(get_rows("T093"));

    // Resolve dynamic group currency from leading ledger 0L ACDOCA.RKCUR -> FINSC_LEDGER -> T000.MWAER -> USD
    let mut rkcur_counts: BTreeMap<Currency, usize> = BTreeMap::new();
    for r in get_rows("ACDOCA") {
        let rldnr = opt_col(r, "RLDNR").unwrap_or_else(|| "0L".to_string());
        if rldnr == "0L"
            && let Ok(c) = Currency::new(col(r, "RKCUR"))
        {
            *rkcur_counts.entry(c).or_insert(0) += 1;
        }
    }
    if let Some((&dominant_rkcur, _)) = rkcur_counts.iter().max_by_key(|(_, cnt)| *cnt) {
        topology.group_currency = dominant_rkcur;
    }

    let tcurx = TcurxTable::from_rows(get_rows("TCURX"));
    let (fx_rates, fx_table) =
        resolve_tcurr_and_tcurf(get_rows("TCURR"), get_rows("TCURF"), &opts.target_kurst)?;
    let uom_resolver = SapUomResolver::from_rows(get_rows("T006"), get_rows("T006A"));
    let marm_conversions = uom_resolver.parse_marm(get_rows("MARM"))?;

    // Active JEST object system statuses (INACT != 'X')
    let mut jest_by_objnr: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for r in get_rows("JEST") {
        let objnr = col(r, "OBJNR");
        let stat = col(r, "STAT").to_ascii_uppercase();
        let inact = col(r, "INACT").eq_ignore_ascii_case("X");
        if !objnr.is_empty() && !stat.is_empty() && !inact {
            let list = jest_by_objnr.entry(objnr.to_string()).or_default();
            if !list.contains(&stat) {
                list.push(stat);
            }
        }
    }

    // Controlling Master Data (CSKS, CEPC, PRPS — zero phantom tables!)
    let mut cost_centers: Vec<HanaCostCenterView> = Vec::new();
    for r in get_rows("CSKS") {
        let kostl = col(r, "KOSTL").to_string();
        if kostl.is_empty() {
            continue;
        }
        cost_centers.push(HanaCostCenterView {
            kokrs: col(r, "KOKRS").to_string(),
            kostl: kostl.clone(),
            bukrs: col(r, "BUKRS").to_string(),
            name: opt_col_any(r, &["LTEXT", "KTEXT"]).unwrap_or(kostl),
            prctr: opt_col(r, "PRCTR"),
            khinr: opt_col(r, "KHINR"),
            valid_from: parse_sap_opt_date(col(r, "DATAB")).ok().flatten(),
            valid_to: parse_sap_opt_date(col(r, "DATBI")).ok().flatten(),
        });
    }
    let mut profit_centers: Vec<HanaProfitCenterView> = Vec::new();
    for r in get_rows("CEPC") {
        let prctr = col(r, "PRCTR").to_string();
        if prctr.is_empty() {
            continue;
        }
        profit_centers.push(HanaProfitCenterView {
            kokrs: col(r, "KOKRS").to_string(),
            prctr: prctr.clone(),
            segment: col(r, "SEGMENT").to_string(),
            name: opt_col_any(r, &["LTEXT", "KTEXT"]).unwrap_or(prctr),
            valid_from: parse_sap_opt_date(col(r, "DATAB")).ok().flatten(),
            valid_to: parse_sap_opt_date(col(r, "DATBI")).ok().flatten(),
        });
    }
    let mut wbs_elements: Vec<HanaWbsElementView> = Vec::new();
    let mut prps_posid_by_pspnr: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("PRPS") {
        let posid = col(r, "POSID").to_string();
        let pspnr = col(r, "PSPNR").to_string();
        if posid.is_empty() && pspnr.is_empty() {
            continue;
        }
        let eff_posid = if posid.is_empty() { pspnr.clone() } else { posid.clone() };
        if !pspnr.is_empty() {
            prps_posid_by_pspnr.insert(pspnr.clone(), eff_posid.clone());
            prps_posid_by_pspnr.insert(strip_alpha_zeros(&pspnr), eff_posid.clone());
        }
        wbs_elements.push(HanaWbsElementView {
            pspnr,
            posid: eff_posid.clone(),
            description: opt_col(r, "POST1").unwrap_or(eff_posid),
            pbukr: col(r, "PBUKR").to_string(),
            prctr: col(r, "PRCTR").to_string(),
            level: col(r, "STUFE").parse::<u8>().unwrap_or(1),
        });
    }

    let default_company = topology
        .companies
        .keys()
        .next()
        .cloned()
        .unwrap_or_else(|| CompanyCode::new("1000"));
    let default_plant = topology
        .plants
        .keys()
        .next()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "1010".to_string());

    // 3. Business Partners (BUT000 + BUT100 + BUT020 + ADRC + ADR2 + ADR6 + BUT0BK + TIBAN +
    //    DFKKBPTAXNUM + CVI_CUST_LINK + CVI_VEND_LINK + KNA1 + KNB1 + LFA1 + LFB1 + LFM1)
    let mut partner_by_guid: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("BUT000") {
        let p = col(r, "PARTNER");
        let guid = col(r, "PARTNER_GUID");
        if !p.is_empty() && !guid.is_empty() {
            partner_by_guid.insert(guid.to_ascii_uppercase(), p.to_string());
        }
    }
    let mut but020_addr_by_partner: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("BUT020") {
        let p = col(r, "PARTNER");
        let a = col(r, "ADDRNUMBER");
        if !p.is_empty() && !a.is_empty() {
            but020_addr_by_partner
                .entry(p.to_string())
                .or_insert_with(|| a.to_string());
        }
    }
    // ADRC central addresses: ADDRNUMBER -> (street, city, state, postal, country, phone)
    let mut adrc_by_addr: BTreeMap<String, (String, String, String, String, String, Option<String>)> =
        BTreeMap::new();
    for r in get_rows("ADRC") {
        let a = col(r, "ADDRNUMBER");
        if a.is_empty() {
            continue;
        }
        let street = match (opt_col(r, "STREET"), opt_col(r, "HOUSE_NUM1")) {
            (Some(st), Some(hn)) => format!("{st} {hn}"),
            (Some(st), None) => st,
            _ => String::new(),
        };
        adrc_by_addr.insert(
            a.to_string(),
            (
                street,
                col(r, "CITY1").to_string(),
                col(r, "REGION").to_string(),
                col(r, "POST_CODE1").to_string(),
                col(r, "COUNTRY").to_string(),
                opt_col(r, "TEL_NUMBER"),
            ),
        );
    }
    let mut phone_by_addr: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("ADR2") {
        let a = col(r, "ADDRNUMBER");
        let tel = col_any(r, &["TELNR_LONG", "TEL_NUMBER", "TELNR_CALL"]);
        if !a.is_empty() && !tel.is_empty() {
            phone_by_addr
                .entry(a.to_string())
                .or_insert_with(|| tel.to_string());
        }
    }
    let mut email_by_addr: BTreeMap<String, String> = BTreeMap::new();
    let mut email_default_addr: BTreeSet<String> = BTreeSet::new();
    for r in get_rows("ADR6") {
        let a = col(r, "ADDRNUMBER");
        let e = col(r, "SMTP_ADDR");
        let is_def = col(r, "FLGDEFAULT").eq_ignore_ascii_case("X");
        if !a.is_empty() && !e.is_empty() && (is_def || !email_default_addr.contains(a)) {
            if is_def {
                email_default_addr.insert(a.to_string());
            }
            email_by_addr.insert(a.to_string(), e.to_string());
        }
    }
    // TIBAN lookup: (BANKS, BANKL, BANKN, BKONT) and (BANKS, BANKL, BANKN) -> IBAN
    let mut tiban_by_bank: BTreeMap<(String, String, String, String), String> = BTreeMap::new();
    let mut tiban_by_bank3: BTreeMap<(String, String, String), String> = BTreeMap::new();
    for r in get_rows("TIBAN") {
        let banks = col(r, "BANKS").to_ascii_uppercase();
        let bankl = col(r, "BANKL").to_string();
        let bankn = col(r, "BANKN").to_string();
        let bkont = col(r, "BKONT").to_string();
        let iban = col(r, "IBAN").to_string();
        if !iban.is_empty() {
            tiban_by_bank.insert((banks.clone(), bankl.clone(), bankn.clone(), bkont), iban.clone());
            tiban_by_bank3.insert((banks, bankl, bankn), iban);
        }
    }

    let mut kna1_by_kunnr: BTreeMap<String, &HanaRow> = BTreeMap::new();
    for r in get_rows("KNA1") {
        let k = col(r, "KUNNR");
        if !k.is_empty() {
            kna1_by_kunnr.insert(k.to_string(), r);
        }
    }
    let mut lfa1_by_lifnr: BTreeMap<String, &HanaRow> = BTreeMap::new();
    for r in get_rows("LFA1") {
        let l = col(r, "LIFNR");
        if !l.is_empty() {
            lfa1_by_lifnr.insert(l.to_string(), r);
        }
    }
    let mut knb1_by_kunnr: BTreeMap<String, Vec<(String, String, String)>> = BTreeMap::new();
    let mut recon_ar_sets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for r in get_rows("KNB1") {
        let k = col(r, "KUNNR");
        let b = col(r, "BUKRS");
        let akont = strip_alpha_zeros(col(r, "AKONT"));
        let zterm = col(r, "ZTERM").to_string();
        if !k.is_empty() && !b.is_empty() {
            knb1_by_kunnr
                .entry(k.to_string())
                .or_default()
                .push((b.to_string(), akont.clone(), zterm));
            if !akont.is_empty() {
                recon_ar_sets.entry(b.to_string()).or_default().insert(akont);
            }
        }
    }
    let mut lfb1_by_lifnr: BTreeMap<String, Vec<(String, String, String)>> = BTreeMap::new();
    let mut recon_ap_sets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for r in get_rows("LFB1") {
        let l = col(r, "LIFNR");
        let b = col(r, "BUKRS");
        let akont = strip_alpha_zeros(col(r, "AKONT"));
        let zterm = col(r, "ZTERM").to_string();
        if !l.is_empty() && !b.is_empty() {
            lfb1_by_lifnr
                .entry(l.to_string())
                .or_default()
                .push((b.to_string(), akont.clone(), zterm));
            if !akont.is_empty() {
                recon_ap_sets.entry(b.to_string()).or_default().insert(akont);
            }
        }
    }
    let mut lfm1_ccy_by_lifnr: BTreeMap<String, Currency> = BTreeMap::new();
    for r in get_rows("LFM1") {
        let l = col(r, "LIFNR");
        if !l.is_empty()
            && let Ok(c) = Currency::new(col(r, "WAERS"))
        {
            lfm1_ccy_by_lifnr.entry(l.to_string()).or_insert(c);
        }
    }

    let mut roles_by_bp: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for r in get_rows("BUT100") {
        let p = col(r, "PARTNER");
        let role = col(r, "RLTYP");
        if !p.is_empty() && !role.is_empty() {
            let list = roles_by_bp.entry(p.to_string()).or_default();
            if !list.contains(&role.to_string()) {
                list.push(role.to_string());
            }
        }
    }
    // Dual S4_STD (PARTNER_GUID + CUSTOMER/VENDOR) + BKQ_LEGACY (PARTNER + KUNNR/LIFNR) CVI link!
    let mut cust_by_bp: BTreeMap<String, String> = BTreeMap::new();
    let mut bp_by_cust: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("CVI_CUST_LINK") {
        let p = opt_col(r, "PARTNER").or_else(|| {
            let g = col(r, "PARTNER_GUID").to_ascii_uppercase();
            partner_by_guid.get(&g).cloned()
        });
        let k = opt_col_any(r, &["CUSTOMER", "KUNNR"]);
        if let (Some(partner), Some(kunnr)) = (p, k) {
            cust_by_bp.insert(partner.clone(), kunnr.clone());
            bp_by_cust.insert(kunnr, partner);
        }
    }
    let mut vend_by_bp: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("CVI_VEND_LINK") {
        let p = opt_col(r, "PARTNER").or_else(|| {
            let g = col(r, "PARTNER_GUID").to_ascii_uppercase();
            partner_by_guid.get(&g).cloned()
        });
        let l = opt_col_any(r, &["VENDOR", "LIFNR"]);
        if let (Some(partner), Some(lifnr)) = (p, l) {
            vend_by_bp.insert(partner, lifnr);
        }
    }
    let mut iban_by_bp: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("BUT0BK") {
        let p = col(r, "PARTNER");
        if p.is_empty() {
            continue;
        }
        let iban = opt_col(r, "IBAN").or_else(|| {
            let banks = col(r, "BANKS").to_ascii_uppercase();
            let bankl = col(r, "BANKL").to_string();
            let bankn = col(r, "BANKN").to_string();
            let bkont = col(r, "BKONT").to_string();
            tiban_by_bank
                .get(&(banks.clone(), bankl.clone(), bankn.clone(), bkont))
                .or_else(|| tiban_by_bank3.get(&(banks, bankl, bankn)))
                .cloned()
        });
        if let Some(ib) = iban {
            iban_by_bp.entry(p.to_string()).or_insert(ib);
        }
    }
    let mut tax_by_bp: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("DFKKBPTAXNUM") {
        let p = col(r, "PARTNER");
        let t = col_any(r, &["TAXNUM", "TAXNUMXL"]);
        if !p.is_empty() && !t.is_empty() {
            tax_by_bp.entry(p.to_string()).or_insert_with(|| t.to_string());
        }
    }

    let mut bp_views: Vec<HanaBusinessPartnerView> = Vec::new();
    let mut bp_by_partner: BTreeMap<String, HanaBusinessPartnerView> = BTreeMap::new();
    for r in get_rows("BUT000") {
        let raw_p = col(r, "PARTNER");
        if raw_p.is_empty() {
            continue;
        }
        let bp_id = if raw_p.starts_with("BP-") {
            raw_p.to_string()
        } else {
            format!("BP-{raw_p}")
        };
        let addr = opt_col(r, "ADDRNUMBER")
            .or_else(|| but020_addr_by_partner.get(raw_p).cloned())
            .unwrap_or_default();
        let cust_kunnr = cust_by_bp.get(raw_p).cloned();
        let vend_lifnr = vend_by_bp.get(raw_p).cloned();
        let adrc_rec = adrc_by_addr.get(&addr);
        let (city, country) = adrc_rec
            .map(|(_, cty, _, _, land, _)| {
                (
                    if cty.is_empty() { None } else { Some(cty.clone()) },
                    if land.is_empty() { None } else { Some(land.clone()) },
                )
            })
            .or_else(|| {
                cust_kunnr
                    .as_deref()
                    .and_then(|k| kna1_by_kunnr.get(k))
                    .map(|kr| (opt_col(kr, "ORT01"), opt_col(kr, "LAND1")))
            })
            .or_else(|| {
                vend_lifnr
                    .as_deref()
                    .and_then(|l| lfa1_by_lifnr.get(l))
                    .map(|lr| (opt_col(lr, "ORT01"), opt_col(lr, "LAND1")))
            })
            .unwrap_or((opt_col(r, "ORT01"), opt_col(r, "LAND1")));
        let name = opt_col_any(r, &["NAME_ORG1", "NAME1"])
            .or_else(|| {
                let first = col(r, "NAME_FIRST");
                let last = col(r, "NAME_LAST");
                if !first.is_empty() || !last.is_empty() {
                    Some(format!("{first} {last}").trim().to_string())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| raw_p.to_string());
        let view = HanaBusinessPartnerView {
            bp_id,
            raw_partner: raw_p.to_string(),
            name,
            roles: roles_by_bp.get(raw_p).cloned().unwrap_or_default(),
            customer_kunnr: cust_kunnr,
            vendor_lifnr: vend_lifnr,
            country_iso2: country,
            city,
            iban: iban_by_bp.get(raw_p).cloned(),
            tax_num: tax_by_bp.get(raw_p).cloned(),
            email: email_by_addr.get(&addr).cloned(),
            pii_masked: opts.mask_pii,
        };
        bp_by_partner.insert(raw_p.to_string(), view.clone());
        bp_views.push(view);
    }

    // 4. Material Master (MARA + MAKT [SPRAS-aware!] + MARC + MBEW + MARM)
    let mut makt_by_matnr: BTreeMap<String, String> = BTreeMap::new();
    let mut makt_preferred: BTreeSet<String> = BTreeSet::new();
    for r in get_rows("MAKT") {
        let m = strip_alpha_zeros(col(r, "MATNR"));
        let txt = col(r, "MAKTX");
        let spras = col_any(r, &["SPRAS", "LANGU"]);
        if !m.is_empty() && !txt.is_empty() {
            let pref = is_preferred_sap_language(spras);
            if pref || !makt_preferred.contains(&m) {
                if pref {
                    makt_preferred.insert(m.clone());
                }
                makt_by_matnr.insert(m, txt.to_string());
            }
        }
    }

    let mut mara_by_matnr: BTreeMap<String, &HanaRow> = BTreeMap::new();
    for r in get_rows("MARA") {
        let m = strip_alpha_zeros(col(r, "MATNR"));
        if !m.is_empty() {
            mara_by_matnr.insert(m, r);
        }
    }

    let mut marm_by_matnr: BTreeMap<String, Vec<UomConversion>> = BTreeMap::new();
    for mc in &marm_conversions {
        let base_uom = mara_by_matnr
            .get(&mc.matnr)
            .map(|r| col(r, "MEINS"))
            .filter(|s| !s.is_empty())
            .unwrap_or("BASE");
        marm_by_matnr
            .entry(mc.matnr.clone())
            .or_default()
            .push(UomConversion {
                from_unit: mc.alt_uom_sap.clone(),
                to_unit: base_uom.to_string(),
                factor: mc.factor_to_base,
                alloy: None,
                density_lb_per_in3: None,
                cross_section_in2: None,
                saw_kerf_in: None,
            });
    }

    let mut mbew_cost_by_key: BTreeMap<(String, String), (Decimal, Currency, Decimal, Decimal)> =
        BTreeMap::new();
    let mut mbew_header_seen: BTreeSet<(String, String)> = BTreeSet::new();
    for r in get_rows("MBEW") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let bwkey = col(r, "BWKEY");
        let bwtar = col(r, "BWTAR");
        if matnr.is_empty() || bwkey.is_empty() {
            continue;
        }
        let key = (matnr.clone(), bwkey.to_string());
        if !bwtar.is_empty() && mbew_header_seen.contains(&key) {
            continue;
        }
        let co = topology
            .company_for_plant(bwkey)
            .unwrap_or_else(|| default_company.clone());
        let waers = Currency::new(col(r, "WAERS")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let peinh = parse_sap_decimal(col(r, "PEINH")).unwrap_or(Decimal::ONE);
        let stprs_s = tcurx.scale_str(col(r, "STPRS"), waers)?.scaled_amount;
        let verpr_s = tcurx.scale_str(col(r, "VERPR"), waers)?.scaled_amount;
        let salk3_s = tcurx.scale_str(col(r, "SALK3"), waers)?.scaled_amount;
        let lbkum = parse_sap_decimal(col(r, "LBKUM")).unwrap_or(Decimal::ZERO);
        let raw_price = if col(r, "VPRSV").eq_ignore_ascii_case("S") && stprs_s > Decimal::ZERO {
            stprs_s
        } else if verpr_s > Decimal::ZERO {
            verpr_s
        } else {
            stprs_s
        };
        let unit_cost = normalize_price_per_unit(raw_price, peinh)?;
        if bwtar.is_empty() {
            mbew_header_seen.insert(key.clone());
        }
        mbew_cost_by_key.insert(key, (unit_cost, waers, lbkum, salk3_s));
    }

    let mut marc_by_matnr: BTreeMap<String, Vec<&HanaRow>> = BTreeMap::new();
    let mut marc_revlv_by_mat_plant: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut phantom_matnrs: BTreeSet<String> = BTreeSet::new();
    let mut plant_materials: Vec<HanaPlantMaterialMeta> = Vec::new();
    let mut material_plant_statuses: Vec<HanaMaterialPlantStatusView> = Vec::new();

    for r in get_rows("MARC") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS");
        if matnr.is_empty() || werks.is_empty() {
            continue;
        }
        marc_by_matnr.entry(matnr.clone()).or_default().push(r);
        let sobsl = col(r, "SOBSL").to_string();
        let is_phantom = sobsl == "50";
        if is_phantom {
            phantom_matnrs.insert(matnr.clone());
        }
        let co = topology
            .company_for_plant(werks)
            .unwrap_or_else(|| default_company.clone());
        let (std_unit_cost, val_ccy) = mbew_cost_by_key
            .get(&(matnr.clone(), werks.to_string()))
            .map(|(uc, c, _, _)| (*uc, *c))
            .unwrap_or_else(|| (Decimal::ZERO, topology.currency_for_company(&co)));
        let mstae = mara_by_matnr
            .get(&matnr)
            .map(|mr| col(mr, "MSTAE").to_string())
            .unwrap_or_default();
        let mmsta = col(r, "MMSTA").to_string();
        let mmstd = parse_sap_opt_date(col(r, "MMSTD"))?;
        let revlv = col(r, "REVLV").to_string();
        if !revlv.is_empty() {
            marc_revlv_by_mat_plant.insert((matnr.clone(), werks.to_string()), revlv.clone());
        }
        let rule = topology.material_statuses.get(&mmsta);
        plant_materials.push(HanaPlantMaterialMeta {
            matnr: matnr.clone(),
            werks: werks.to_string(),
            company_code: co.as_str().to_string(),
            dismm: col(r, "DISMM").to_string(),
            plifz: col(r, "PLIFZ").parse::<u32>().unwrap_or(0),
            eisbe: parse_sap_decimal(col(r, "EISBE")).unwrap_or(Decimal::ZERO),
            beskz: col(r, "BESKZ").to_string(),
            sobsl,
            is_phantom,
            mstae: mstae.clone(),
            mmsta: mmsta.clone(),
            mmstd,
            revlv: revlv.clone(),
            zz_critical_spare: opt_col(r, "ZZ_CRITICAL_SPARE"),
            standard_unit_cost: std_unit_cost,
            valuation_currency: val_ccy,
            trame_in_transit: parse_sap_decimal(col(r, "TRAME")).unwrap_or(Decimal::ZERO),
            disls: col(r, "DISLS").to_string(),
            bstmi: parse_sap_decimal(col(r, "BSTMI")).unwrap_or(Decimal::ZERO),
            bstma: parse_sap_decimal(col(r, "BSTMA")).unwrap_or(Decimal::ZERO),
            bstrf: parse_sap_decimal(col(r, "BSTRF")).unwrap_or(Decimal::ZERO),
            minbe_reorder_point: parse_sap_decimal(col(r, "MINBE")).unwrap_or(Decimal::ZERO),
            mabst_max_stock: parse_sap_decimal(col(r, "MABST")).unwrap_or(Decimal::ZERO),
            dzeit_inhouse_days: col(r, "DZEIT").parse::<u32>().unwrap_or(0),
            webaz_gr_days: col(r, "WEBAZ").parse::<u32>().unwrap_or(0),
            deleted_lvorm: col(r, "LVORM").eq_ignore_ascii_case("X"),
        });
        if !mmsta.is_empty() || !revlv.is_empty() {
            material_plant_statuses.push(HanaMaterialPlantStatusView {
                matnr,
                mstae,
                werks: werks.to_string(),
                mmsta: mmsta.clone(),
                mmstd,
                revlv,
                status_description: rule
                    .map(|s| s.description.clone())
                    .unwrap_or_else(|| {
                        if mmsta.is_empty() {
                            "Active".to_string()
                        } else {
                            format!("Status {mmsta}")
                        }
                    }),
                blocks_procurement: rule.map(|s| s.blocks_procurement).unwrap_or(mmsta == "04"),
                blocks_production: rule
                    .map(|s| s.blocks_production)
                    .unwrap_or(mmsta == "04" || mmsta == "02"),
            });
        }
    }

    // 5. Classification (KLAH + KSSK [multi-class safe!] + CABN + CAWN + AUSP)
    let mut cabn_name_by_atinn: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("CABN") {
        let atinn = strip_alpha_zeros(col(r, "ATINN"));
        let atnam = col(r, "ATNAM");
        if !atinn.is_empty() && !atnam.is_empty() {
            cabn_name_by_atinn.insert(atinn, atnam.to_string());
        }
    }
    // CAWN allowed characteristic values (previously phantom — now actively parsed!)
    let mut cawn_values_by_atnam: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for r in get_rows("CAWN") {
        let atinn = strip_alpha_zeros(col(r, "ATINN"));
        let atnam = cabn_name_by_atinn
            .get(&atinn)
            .cloned()
            .unwrap_or(atinn);
        let val = col_any(r, &["ATWRT", "ATWTB"]).to_string();
        if !atnam.is_empty() && !val.is_empty() {
            let list = cawn_values_by_atnam.entry(atnam).or_default();
            if !list.contains(&val) {
                list.push(val);
            }
        }
    }
    let mut klah_name_by_clint: BTreeMap<String, (String, String)> = BTreeMap::new();
    for r in get_rows("KLAH") {
        let clint = strip_alpha_zeros(col(r, "CLINT"));
        let klart = col(r, "KLART").to_string();
        let class_name = col(r, "CLASS").to_string();
        if !clint.is_empty() && !class_name.is_empty() {
            klah_name_by_clint.insert(clint, (klart, class_name));
        }
    }
    // Preserve ALL classes per object (no silent overwrite when a material has >1 class!)
    let mut kssk_entries: Vec<(String, String, String)> = Vec::new();
    for r in get_rows("KSSK") {
        let objek = col(r, "OBJEK").to_string();
        let clint = strip_alpha_zeros(col(r, "CLINT"));
        let klart = col(r, "KLART").to_string();
        let class_name = klah_name_by_clint
            .get(&clint)
            .map(|(_, c)| c.clone())
            .or_else(|| opt_col(r, "CLASS"))
            .unwrap_or_else(|| format!("CLASS-{clint}"));
        if !objek.is_empty() {
            kssk_entries.push((objek, klart, class_name));
        }
    }
    let mut ausp_by_objek: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for r in get_rows("AUSP") {
        if col(r, "LKENZ").eq_ignore_ascii_case("X") {
            continue;
        }
        let objek = col(r, "OBJEK").to_string();
        if objek.is_empty() {
            continue;
        }
        let atnam = opt_col(r, "ATNAM").unwrap_or_else(|| {
            let atinn = strip_alpha_zeros(col(r, "ATINN"));
            cabn_name_by_atinn
                .get(&atinn)
                .cloned()
                .unwrap_or(atinn)
        });
        let val = opt_col(r, "ATWRT")
            .or_else(|| {
                opt_col(r, "ATFLV").map(|raw_f| {
                    if let Ok(f) = raw_f.parse::<f64>() {
                        if f.fract() == 0.0 && f.abs() < 1e15 {
                            format!("{f:.0}")
                        } else {
                            format!("{f}")
                        }
                    } else {
                        raw_f
                    }
                })
            })
            .unwrap_or_default();
        if !atnam.is_empty() && !val.is_empty() {
            ausp_by_objek
                .entry(objek.clone())
                .or_default()
                .insert(atnam.clone(), val.clone());
            let stripped = strip_alpha_zeros(&objek);
            if stripped != objek {
                ausp_by_objek
                    .entry(stripped)
                    .or_default()
                    .insert(atnam, val);
            }
        }
    }

    let mut classifications: Vec<HanaClassificationView> = Vec::new();
    for (objek, klart, class_name) in kssk_entries {
        let attrs = ausp_by_objek.get(&objek).cloned().unwrap_or_default();
        let mut allowed_values = BTreeMap::new();
        for attr_name in attrs.keys() {
            if let Some(vals) = cawn_values_by_atnam.get(attr_name) {
                allowed_values.insert(attr_name.clone(), vals.clone());
            }
        }
        classifications.push(HanaClassificationView {
            object_key: objek,
            class_type: klart,
            class_name,
            attributes: attrs,
            allowed_values,
        });
    }

    // 6. Hydrate BOMs (MAST + STKO + STAS + STPO — honoring STAS/LKENZ/STLST + future DATUV & ALPGR!)
    let mut mast_by_stlnr_stlal: BTreeMap<(String, String), (String, String)> = BTreeMap::new();
    let mut mast_by_stlnr: BTreeMap<String, (String, String)> = BTreeMap::new();
    for r in get_rows("MAST") {
        let stlnr = col(r, "STLNR").to_string();
        let stlal = opt_col(r, "STLAL").unwrap_or_else(|| "01".to_string());
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        if !stlnr.is_empty() && !matnr.is_empty() {
            mast_by_stlnr_stlal.insert((stlnr.clone(), stlal), (matnr.clone(), werks.clone()));
            mast_by_stlnr.entry(stlnr).or_insert((matnr, werks));
        }
    }
    // STAS BOM item selection (tracks deleted STLKN nodes per STLNR+STLAL)
    let mut stas_active_nodes: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    let mut stas_deleted_nodes: BTreeSet<(String, String)> = BTreeSet::new();
    let mut stas_stlnrs: BTreeSet<String> = BTreeSet::new();
    for r in get_rows("STAS") {
        let stlnr = col(r, "STLNR").to_string();
        let stlal = opt_col(r, "STLAL").unwrap_or_else(|| "01".to_string());
        let stlkn = col(r, "STLKN").to_string();
        if stlnr.is_empty() || stlkn.is_empty() {
            continue;
        }
        stas_stlnrs.insert(stlnr.clone());
        if col(r, "LKENZ").eq_ignore_ascii_case("X") {
            stas_deleted_nodes.insert((stlnr, stlkn));
        } else {
            stas_active_nodes
                .entry((stlnr, stlal))
                .or_default()
                .insert(stlkn);
        }
    }
    // Inactive BOM headers from STKO (STLST != 1/01 when explicitly set)
    let mut inactive_boms: BTreeSet<(String, String)> = BTreeSet::new();
    for r in get_rows("STKO") {
        let stlnr = col(r, "STLNR").to_string();
        let stlal = opt_col(r, "STLAL").unwrap_or_else(|| "01".to_string());
        let stlst = col(r, "STLST").trim_start_matches('0');
        if !stlnr.is_empty() && !stlst.is_empty() && stlst != "1" {
            inactive_boms.insert((stlnr, stlal));
        }
    }

    let mut bom_edges: Vec<HanaBomEdgeView> = Vec::new();
    let mut bom_lines_by_stlnr: BTreeMap<String, Vec<(Option<String>, BomLineRecord)>> = BTreeMap::new();
    for r in get_rows("STPO") {
        if col(r, "LKENZ").eq_ignore_ascii_case("X") {
            continue;
        }
        let stlnr = col(r, "STLNR").to_string();
        let stlkn = opt_col(r, "STLKN");
        if let Some(ref kn) = stlkn
            && stas_deleted_nodes.contains(&(stlnr.clone(), kn.clone()))
        {
            continue;
        }
        let (parent_matnr, werks) = mast_by_stlnr
            .get(&stlnr)
            .cloned()
            .unwrap_or_else(|| (strip_alpha_zeros(col(r, "MATNR")), col(r, "WERKS").to_string()));
        let child_matnr = strip_alpha_zeros(col(r, "IDNRK"));
        if stlnr.is_empty() || child_matnr.is_empty() {
            continue;
        }
        let qty_per = parse_sap_decimal(col(r, "MENGE"))?;
        let uom_str = col(r, "MEINS");
        let uom = uom_resolver.resolve(uom_str);
        let dumps_phantom = col(r, "DUMPS").eq_ignore_ascii_case("X");
        let is_phantom = dumps_phantom || phantom_matnrs.contains(&child_matnr);
        let valid_from = parse_sap_opt_date(col(r, "DATUV"))?;
        let valid_to = parse_sap_opt_date(col(r, "DATUB"))?;
        let alt_item_group = opt_col(r, "ALPGR");
        let alt_strategy = opt_col(r, "ALPST");
        let alt_priority = opt_col(r, "ALPRF").and_then(|s| s.parse::<u32>().ok());
        let usage_prob_pct = opt_col(r, "EWAHR")
            .and_then(|s| parse_sap_decimal(&s).ok())
            .filter(|d| *d > Decimal::ZERO);
        let eco_number = opt_col(r, "AENNR");

        bom_edges.push(HanaBomEdgeView {
            stlnr: stlnr.clone(),
            parent_matnr: parent_matnr.clone(),
            child_matnr: child_matnr.clone(),
            werks,
            posnr: col(r, "POSNR").to_string(),
            qty_per,
            uom: uom.code().to_string(),
            is_phantom,
            valid_from,
            valid_to,
            alt_item_group: alt_item_group.clone(),
            alt_strategy,
            alt_priority,
            usage_prob_pct,
            eco_number,
        });

        bom_lines_by_stlnr.entry(stlnr).or_default().push((
            stlkn,
            BomLineRecord {
                component_item_id: PartId::new(&child_matnr),
                qty_per,
                unit: uom,
                component_scrap_pct: parse_sap_decimal(col(r, "AUSCH")).unwrap_or(Decimal::ZERO),
                is_phantom,
                operation_seq: None,
                is_optional: false,
                effective_from: valid_from,
                effective_to: valid_to,
                alt_group: alt_item_group,
                usage_probability_pct: usage_prob_pct,
                is_co_product: false,
                is_by_product: qty_per < Decimal::ZERO,
            },
        ));
    }

    // 7. Quotas (EQUK/EQUP), Source List (EORD), Purchasing Info Records (EINA/EINE),
    //    and Open MRP Supply/Demand (EBAN, PLAF, PBIM/PBED)
    let mut equk_by_qunum: BTreeMap<String, (String, String, Option<NaiveDate>, Option<NaiveDate>)> =
        BTreeMap::new();
    for r in get_rows("EQUK") {
        let qunum = col(r, "QUNUM");
        if qunum.is_empty() {
            continue;
        }
        equk_by_qunum.insert(
            qunum.to_string(),
            (
                strip_alpha_zeros(col(r, "MATNR")),
                col(r, "WERKS").to_string(),
                parse_sap_opt_date(col(r, "VDATU"))?,
                parse_sap_opt_date(col(r, "BDATU"))?,
            ),
        );
    }
    let mut quota_arrangements: Vec<HanaQuotaEntry> = Vec::new();
    for r in get_rows("EQUP") {
        let qunum = col(r, "QUNUM");
        let Some((matnr, werks, vdatu, bdatu)) = equk_by_qunum.get(qunum) else {
            continue;
        };
        quota_arrangements.push(HanaQuotaEntry {
            qunum: qunum.to_string(),
            qupos: col(r, "QUPOS").to_string(),
            matnr: matnr.clone(),
            werks: werks.clone(),
            vendor_id: col(r, "LIFNR").to_string(),
            quota_pct: parse_sap_decimal(col(r, "QUOTE"))?,
            valid_from: *vdatu,
            valid_to: *bdatu,
        });
    }

    let mut source_lists: Vec<HanaSourceListEntry> = Vec::new();
    let mut blocked_eord_vendors: BTreeSet<(String, String, String)> = BTreeSet::new();
    for r in get_rows("EORD") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        let vendor_id = col(r, "LIFNR").to_string();
        let is_blocked = col(r, "NOTKZ").eq_ignore_ascii_case("X");
        let is_fixed = col(r, "FESKZ").eq_ignore_ascii_case("X");
        if is_blocked {
            blocked_eord_vendors.insert((matnr.clone(), werks.clone(), vendor_id.clone()));
        }
        source_lists.push(HanaSourceListEntry {
            matnr,
            werks,
            vendor_id,
            valid_from: parse_sap_opt_date(col(r, "VDATU"))?,
            valid_to: parse_sap_opt_date(col(r, "BDATU"))?,
            is_fixed,
            is_blocked,
        });
    }

    // EINA + EINE Purchasing Info Records (previously phantom — now actively parsed!)
    let mut eina_by_infnr: BTreeMap<String, (String, String, String)> = BTreeMap::new();
    for r in get_rows("EINA") {
        if col(r, "LOEKZ").eq_ignore_ascii_case("X") {
            continue;
        }
        let infnr = col(r, "INFNR");
        if !infnr.is_empty() {
            eina_by_infnr.insert(
                infnr.to_string(),
                (
                    strip_alpha_zeros(col(r, "MATNR")),
                    col(r, "LIFNR").to_string(),
                    uom_resolver.resolve(col(r, "MEINS")).code().to_string(),
                ),
            );
        }
    }
    let mut purchasing_info_records: Vec<HanaPurchasingInfoRecordView> = Vec::new();
    for r in get_rows("EINE") {
        if col(r, "LOEKZ").eq_ignore_ascii_case("X") {
            continue;
        }
        let infnr = col(r, "INFNR");
        let Some((matnr, vendor_id, uom)) = eina_by_infnr.get(infnr) else {
            continue;
        };
        let werks = col(r, "WERKS").to_string();
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| default_company.clone());
        let waers = Currency::new(col(r, "WAERS")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let peinh = parse_sap_decimal(col(r, "PEINH")).unwrap_or(Decimal::ONE);
        let netpr_scaled = tcurx.scale_str(col(r, "NETPR"), waers)?.scaled_amount;
        let net_price_norm = normalize_price_per_unit(netpr_scaled, peinh)?;
        let esokz = col(r, "ESOKZ").to_string();
        purchasing_info_records.push(HanaPurchasingInfoRecordView {
            infnr: infnr.to_string(),
            matnr: matnr.clone(),
            vendor_id: vendor_id.clone(),
            ekorg: col(r, "EKORG").to_string(),
            werks,
            is_subcontract: esokz == "3",
            esokz,
            net_price_normalized: net_price_norm,
            currency: waers,
            planned_delivery_days_aplfz: col(r, "APLFZ").parse::<u32>().unwrap_or(0),
            min_order_qty_minbm: parse_sap_decimal(col(r, "MINBM")).unwrap_or(Decimal::ZERO),
            uom: uom.clone(),
        });
    }

    // EBAN Open Purchase Requisitions
    let mut purchase_requisitions: Vec<HanaPurchaseRequisitionView> = Vec::new();
    for r in get_rows("EBAN") {
        let banfn = col(r, "BANFN").to_string();
        let bnfpo = col(r, "BNFPO").to_string();
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        if banfn.is_empty() || matnr.is_empty() {
            continue;
        }
        let qty = parse_sap_decimal(col(r, "MENGE")).unwrap_or(Decimal::ZERO);
        let ordered = parse_sap_decimal(col(r, "BSMNG")).unwrap_or(Decimal::ZERO);
        let closed = col(r, "LOEKZ").eq_ignore_ascii_case("X")
            || col(r, "LOEKZ").eq_ignore_ascii_case("L")
            || col(r, "EBAKZ").eq_ignore_ascii_case("X");
        let open_qty = if closed {
            Decimal::ZERO
        } else {
            (qty - ordered).max(Decimal::ZERO)
        };
        purchase_requisitions.push(HanaPurchaseRequisitionView {
            banfn,
            bnfpo,
            matnr,
            werks: col(r, "WERKS").to_string(),
            qty,
            ordered_qty: ordered,
            open_qty,
            uom: uom_resolver.resolve(col(r, "MEINS")).code().to_string(),
            delivery_date: parse_sap_opt_date(col(r, "LFDAT")).ok().flatten(),
            status: col(r, "STATU").to_string(),
            fixed_vendor: opt_col(r, "FLIEF"),
            converted_po: opt_col(r, "EBELN"),
            is_closed_or_deleted: closed,
        });
    }

    // PLAF Open MRP Planned Orders
    let mut planned_orders: Vec<HanaPlannedOrderView> = Vec::new();
    for r in get_rows("PLAF") {
        let plnum = col(r, "PLNUM").to_string();
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        if plnum.is_empty() || matnr.is_empty() {
            continue;
        }
        planned_orders.push(HanaPlannedOrderView {
            plnum,
            matnr,
            werks: col_any(r, &["PLWRK", "WERKS"]).to_string(),
            qty: parse_sap_decimal(col(r, "GSMNG")).unwrap_or(Decimal::ZERO),
            uom: uom_resolver.resolve(col(r, "MEINS")).code().to_string(),
            start_date: parse_sap_opt_date(col(r, "PSTTR")).ok().flatten(),
            finish_date: parse_sap_opt_date(col(r, "PEDTR")).ok().flatten(),
            order_type_paart: opt_col(r, "PAART").unwrap_or_else(|| "LA".to_string()),
            is_firmed: col(r, "AUFFX").eq_ignore_ascii_case("X"),
            sales_order_id: opt_col(r, "KDAUF"),
            sales_order_item: opt_col(r, "KDPOS"),
        });
    }

    // PBIM + PBED Planned Independent Requirements (PIR Forecasts)
    let mut pbim_by_bdzei: BTreeMap<String, (String, String, String, bool)> = BTreeMap::new();
    for r in get_rows("PBIM") {
        let bdzei = col(r, "BDZEI");
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        if !bdzei.is_empty() && !matnr.is_empty() {
            let vervs = col(r, "VERVS");
            let active = vervs.is_empty() || vervs.eq_ignore_ascii_case("X");
            pbim_by_bdzei.insert(
                bdzei.to_string(),
                (
                    matnr,
                    werks,
                    opt_col(r, "VERSB").unwrap_or_else(|| "00".to_string()),
                    active,
                ),
            );
        }
    }
    let mut pir_forecasts: Vec<HanaPirForecastView> = Vec::new();
    for r in get_rows("PBED") {
        let bdzei = col(r, "BDZEI");
        let Some((matnr, werks, version, active)) = pbim_by_bdzei.get(bdzei) else {
            continue;
        };
        let plnmg = parse_sap_decimal(col(r, "PLNMG")).unwrap_or(Decimal::ZERO);
        let entmg = parse_sap_decimal(col(r, "ENTMG")).unwrap_or(Decimal::ZERO);
        pir_forecasts.push(HanaPirForecastView {
            bdzei: bdzei.to_string(),
            matnr: matnr.clone(),
            werks: werks.clone(),
            version: version.clone(),
            active: *active,
            period_date: parse_sap_opt_date(col(r, "PDATU")).ok().flatten(),
            planned_qty: plnmg,
            withdrawn_qty: entmg,
            open_qty: (plnmg - entmg).max(Decimal::ZERO),
            uom: uom_resolver.resolve(col(r, "MEINS")).code().to_string(),
        });
    }

    // 8. Inventory 5-Way Special Stock + In-Transit (UMLME/TRAME) + Batch QM/Blocked/Returns + QALS/QAVE/JEST
    let mut qals_by_mat_plant: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut qave_by_lot: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("QAVE") {
        let lot = col(r, "PRUEFLOS");
        let code = col(r, "VCODE");
        if !lot.is_empty() && !code.is_empty() {
            qave_by_lot.insert(lot.to_string(), code.to_string());
        }
    }
    let mut inspection_lots: Vec<HanaInspectionLot> = Vec::new();
    for r in get_rows("QALS") {
        let lot = col(r, "PRUEFLOS").to_string();
        let werks = col(r, "WERKS").to_string();
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        if lot.is_empty() {
            continue;
        }
        qals_by_mat_plant.insert((matnr.clone(), werks.clone()), lot.clone());
        let objnr = col(r, "OBJNR");
        let jest_statuses = jest_by_objnr.get(objnr).cloned().unwrap_or_default();
        let status = opt_col(r, "STAT").unwrap_or_else(|| {
            if jest_statuses.iter().any(|s| s == "I0218") {
                "UD".to_string()
            } else if jest_statuses.iter().any(|s| s == "I0002") {
                "REL".to_string()
            } else {
                jest_statuses.first().cloned().unwrap_or_default()
            }
        });
        inspection_lots.push(HanaInspectionLot {
            prueflos: lot.clone(),
            werks,
            matnr,
            lot_qty: parse_sap_decimal(col(r, "LOSMENGE"))?,
            uom: uom_resolver.resolve(col(r, "MENGENEINH")).code().to_string(),
            status,
            usage_decision: qave_by_lot.get(&lot).cloned(),
            charg: opt_col(r, "CHARG"),
            ebeln: opt_col(r, "EBELN"),
            lifnr: opt_col(r, "LIFNR"),
            aufnr: opt_col(r, "AUFNR"),
            jest_statuses,
        });
    }

    let mut mcha_meta: BTreeMap<(String, String, String), (Option<NaiveDate>, Option<String>)> =
        BTreeMap::new();
    for r in get_rows("MCH1") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let charg = col(r, "CHARG").to_string();
        let vfdat = parse_sap_opt_date(col(r, "VFDAT"))?;
        let heat = opt_col(r, "ZZ_HEAT_LOT");
        mcha_meta.insert((matnr, "*".to_string(), charg), (vfdat, heat));
    }
    for r in get_rows("MCHA") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        let charg = col(r, "CHARG").to_string();
        let vfdat = parse_sap_opt_date(col(r, "VFDAT"))?.or_else(|| {
            mcha_meta
                .get(&(matnr.clone(), "*".to_string(), charg.clone()))
                .and_then(|(v, _)| *v)
        });
        let heat = opt_col(r, "ZZ_HEAT_LOT").or_else(|| {
            mcha_meta
                .get(&(matnr.clone(), "*".to_string(), charg.clone()))
                .and_then(|(_, h)| h.clone())
        });
        mcha_meta.insert((matnr, werks, charg), (vfdat, heat));
    }

    let mut batched_mard_labst: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut batched_mard_insme: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut batched_mard_speme: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut batched_mard_retme: BTreeSet<(String, String, String)> = BTreeSet::new();
    for r in get_rows("MCHB") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        let lgort = col(r, "LGORT").to_string();
        if matnr.is_empty() {
            continue;
        }
        let k = (matnr, werks, lgort);
        if parse_sap_decimal(col(r, "CLABS")).unwrap_or(Decimal::ZERO) > Decimal::ZERO {
            batched_mard_labst.insert(k.clone());
        }
        if parse_sap_decimal(col(r, "CINSM")).unwrap_or(Decimal::ZERO) > Decimal::ZERO {
            batched_mard_insme.insert(k.clone());
        }
        if parse_sap_decimal(col(r, "CSPEM")).unwrap_or(Decimal::ZERO) > Decimal::ZERO {
            batched_mard_speme.insert(k.clone());
        }
        if parse_sap_decimal(col(r, "CRETM")).unwrap_or(Decimal::ZERO) > Decimal::ZERO {
            batched_mard_retme.insert(k);
        }
    }

    let mut stock_rows: Vec<HanaStockBucketRow> = Vec::new();
    let mut stock_events: Vec<EventEnvelope> = Vec::new();
    let mut stock_qty_by_company_bucket: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut valuated_qty_by_mat_plant: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut in_transit_stock: Vec<HanaInTransitStockView> = Vec::new();
    let mut umlme_seen_mat_plant: BTreeSet<(String, String)> = BTreeSet::new();
    let as_of_ts = date_to_utc(opts.as_of_date);

    let mut push_stock_layer = |co: &CompanyCode,
                                plant: &str,
                                sloc: &str,
                                matnr: &str,
                                bucket: StockBucket,
                                lot: Option<String>,
                                qty: Decimal,
                                unit_cost: Decimal,
                                currency: Currency,
                                sap_code: &str,
                                sap_table: &str,
                                sap_key: &str,
                                reason: String|
     -> SapBridgeResult<()> {
        if qty <= Decimal::ZERO {
            return Ok(());
        }
        let mtart = mara_by_matnr
            .get(matnr)
            .map(|r| col(r, "MTART"))
            .unwrap_or("ROH");
        let meins = mara_by_matnr
            .get(matnr)
            .map(|r| col(r, "MEINS"))
            .unwrap_or("EA");
        let base_unit = uom_resolver.resolve(meins);
        let inv_class = inventory_class_for_mtart(mtart);
        let stock_key = StockKey::new(
            co.clone(),
            PlantId::new(plant),
            StorageLocation::new(sloc),
            PartId::new(matnr),
            bucket.clone(),
            lot.as_ref().map(|l| LotId::new(l)),
            None,
        );
        let total_value = if bucket.is_vendor_consignment_k() {
            Decimal::ZERO
        } else {
            (qty * unit_cost).round_dp(currency.minor_units())
        };
        let eff_unit_cost = if bucket.is_vendor_consignment_k() {
            Decimal::ZERO
        } else {
            unit_cost
        };
        // Deterministic EventId kills re-sync stock layer doubling!
        let ev_id = deterministic_hana_event_id(
            &opts.sandbox_id,
            &opts.mandt,
            co.as_str(),
            sap_table,
            sap_key,
            "stock.received",
        );
        let layer_id = format!(
            "HANA-{}-{}-{}-{}-{}-{}",
            co.as_str(),
            plant,
            sloc,
            matnr,
            bucket,
            lot.as_deref().unwrap_or("NONE")
        );
        let delta = LayerDelta {
            stock_key: stock_key.clone(),
            layer_id,
            received_at: as_of_ts,
            source_event_id: ev_id,
            unit_cost: eff_unit_cost,
            qty_delta: qty,
            value_delta: total_value,
            currency,
            base_unit,
            inventory_class: inv_class,
            valuation_method: ValuationMethod::MovingAverage,
        };
        let payload = StockEventPayload {
            movement_type: MovementType::GoodsReceiptPo,
            sap_code: sap_code.to_string(),
            part_id: PartId::new(matnr),
            posting_date: opts.as_of_date,
            reference: format!("HANA-SYNC:{sap_table}:{sap_key}"),
            base_unit,
            base_qty: qty,
            tx_qty: Qty::new(qty, base_unit),
            currency,
            valuation_method: ValuationMethod::MovingAverage,
            inventory_class: inv_class,
            total_value,
            variance_account: None,
            variance_amount: None,
            source_key: None,
            dest_key: Some(stock_key.clone()),
            lot_id: lot.map(LotId::new),
            serial_no: None,
            order_id: None,
            wbs_id: None,
            partner_company: None,
            wip_delta: Decimal::ZERO,
            layer_deltas: vec![delta],
            reservation_deltas: Vec::new(),
            journal_event_id: None,
            paired_event_id: None,
            reason: Some(reason),
        };
        let mut env = EventEnvelope::new(
            co.clone(),
            Some(PlantId::new(plant)),
            HANA_ACTOR,
            HANA_WRITER,
            "stock",
            stock_key.pool_slug(),
            "stock.received",
            serde_json::to_value(&payload)?,
        )
        .with_occurred_at(as_of_ts)
        .with_correlation(&run_id);
        env.id = ev_id;
        stock_events.push(env);

        let bkey = format!("{}:{}", co.as_str(), bucket);
        *stock_qty_by_company_bucket.entry(bkey).or_insert(Decimal::ZERO) += qty;
        if !bucket.is_vendor_consignment_k() {
            *valuated_qty_by_mat_plant
                .entry((matnr.to_string(), plant.to_string()))
                .or_insert(Decimal::ZERO) += qty;
        }
        Ok(())
    };

    // 8a. MARD (LABST, INSME, SPEME, RETME, UMLME in-transit!)
    for r in get_rows("MARD") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        let lgort = col(r, "LGORT").to_string();
        if matnr.is_empty() || werks.is_empty() {
            continue;
        }
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| default_company.clone());
        let ccy = topology.currency_for_company(&co);
        let unit_cost = mbew_cost_by_key
            .get(&(matnr.clone(), werks.clone()))
            .map(|(uc, _, _, _)| *uc)
            .unwrap_or(Decimal::ZERO);
        let inv_class = inventory_class_for_mtart(
            mara_by_matnr.get(&matnr).map(|m| col(m, "MTART")).unwrap_or("ROH"),
        );
        let uom = uom_resolver
            .resolve(mara_by_matnr.get(&matnr).map(|m| col(m, "MEINS")).unwrap_or("EA"))
            .code()
            .to_string();

        let labst = parse_sap_decimal(col(r, "LABST")).unwrap_or(Decimal::ZERO);
        let insme = parse_sap_decimal(col(r, "INSME")).unwrap_or(Decimal::ZERO);
        let speme = parse_sap_decimal(col(r, "SPEME")).unwrap_or(Decimal::ZERO);
        let retme = parse_sap_decimal(col(r, "RETME")).unwrap_or(Decimal::ZERO);
        let umlme = parse_sap_decimal(col(r, "UMLME")).unwrap_or(Decimal::ZERO);
        let mkey = (matnr.clone(), werks.clone(), lgort.clone());

        if labst > Decimal::ZERO && !batched_mard_labst.contains(&mkey) {
            let sap_key = format!("{matnr}/{werks}/{lgort}/LABST");
            let gl_acct = StockBucket::Unrestricted.inventory_account(inv_class).0;
            stock_rows.push(HanaStockBucketRow {
                company_code: co.as_str().to_string(),
                plant: werks.clone(),
                sloc: lgort.clone(),
                matnr: matnr.clone(),
                bucket_kind: "unrestricted".to_string(),
                special_stock_ind: String::new(),
                partner_or_order_ref: None,
                batch: None,
                vfdat: None,
                expired: false,
                nettable_for_mrp: true,
                qty: labst,
                uom: uom.clone(),
                gl_account: gl_acct,
                gl_value: (labst * unit_cost).round_dp(ccy.minor_units()),
                currency: ccy,
                qals_lot_id: None,
                zz_heat_lot: None,
                zz_mill_cert_url: None,
                sap_table: "MARD".to_string(),
                sap_key: sap_key.clone(),
            });
            push_stock_layer(
                &co,
                &werks,
                &lgort,
                &matnr,
                StockBucket::Unrestricted,
                None,
                labst,
                unit_cost,
                ccy,
                "561",
                "MARD",
                &sap_key,
                "HANA MARD.LABST unrestricted stock".to_string(),
            )?;
        }
        if insme > Decimal::ZERO && !batched_mard_insme.contains(&mkey) {
            let sap_key = format!("{matnr}/{werks}/{lgort}/INSME");
            let qals_lot = qals_by_mat_plant.get(&(matnr.clone(), werks.clone())).cloned();
            stock_rows.push(HanaStockBucketRow {
                company_code: co.as_str().to_string(),
                plant: werks.clone(),
                sloc: lgort.clone(),
                matnr: matnr.clone(),
                bucket_kind: "quarantine".to_string(),
                special_stock_ind: "Q-INSP".to_string(),
                partner_or_order_ref: qals_lot.clone(),
                batch: None,
                vfdat: None,
                expired: false,
                nettable_for_mrp: false,
                qty: insme,
                uom: uom.clone(),
                gl_account: accounts::INVENTORY_QUARANTINE.to_string(),
                gl_value: (insme * unit_cost).round_dp(ccy.minor_units()),
                currency: ccy,
                qals_lot_id: qals_lot,
                zz_heat_lot: None,
                zz_mill_cert_url: None,
                sap_table: "MARD".to_string(),
                sap_key: sap_key.clone(),
            });
            push_stock_layer(
                &co,
                &werks,
                &lgort,
                &matnr,
                StockBucket::Quarantine,
                None,
                insme,
                unit_cost,
                ccy,
                "322",
                "MARD",
                &sap_key,
                "HANA MARD.INSME quality inspection stock".to_string(),
            )?;
        }
        if speme > Decimal::ZERO && !batched_mard_speme.contains(&mkey) {
            let sap_key = format!("{matnr}/{werks}/{lgort}/SPEME");
            stock_rows.push(HanaStockBucketRow {
                company_code: co.as_str().to_string(),
                plant: werks.clone(),
                sloc: lgort.clone(),
                matnr: matnr.clone(),
                bucket_kind: "blocked".to_string(),
                special_stock_ind: "BLK".to_string(),
                partner_or_order_ref: None,
                batch: None,
                vfdat: None,
                expired: false,
                nettable_for_mrp: false,
                qty: speme,
                uom: uom.clone(),
                gl_account: inv_class.inventory_account().0,
                gl_value: (speme * unit_cost).round_dp(ccy.minor_units()),
                currency: ccy,
                qals_lot_id: None,
                zz_heat_lot: None,
                zz_mill_cert_url: None,
                sap_table: "MARD".to_string(),
                sap_key: sap_key.clone(),
            });
            push_stock_layer(
                &co,
                &werks,
                &lgort,
                &matnr,
                StockBucket::Blocked,
                None,
                speme,
                unit_cost,
                ccy,
                "344",
                "MARD",
                &sap_key,
                "HANA MARD.SPEME blocked stock".to_string(),
            )?;
        }
        if retme > Decimal::ZERO && !batched_mard_retme.contains(&mkey) {
            let sap_key = format!("{matnr}/{werks}/{lgort}/RETME");
            stock_rows.push(HanaStockBucketRow {
                company_code: co.as_str().to_string(),
                plant: werks.clone(),
                sloc: lgort.clone(),
                matnr: matnr.clone(),
                bucket_kind: "customer_returns".to_string(),
                special_stock_ind: "651".to_string(),
                partner_or_order_ref: None,
                batch: None,
                vfdat: None,
                expired: false,
                nettable_for_mrp: false,
                qty: retme,
                uom: uom.clone(),
                gl_account: accounts::INVENTORY_QUARANTINE.to_string(),
                gl_value: (retme * unit_cost).round_dp(ccy.minor_units()),
                currency: ccy,
                qals_lot_id: None,
                zz_heat_lot: None,
                zz_mill_cert_url: None,
                sap_table: "MARD".to_string(),
                sap_key: sap_key.clone(),
            });
            push_stock_layer(
                &co,
                &werks,
                &lgort,
                &matnr,
                StockBucket::CustomerReturns,
                None,
                retme,
                unit_cost,
                ccy,
                "651",
                "MARD",
                &sap_key,
                "HANA MARD.RETME customer returns stock (BWART 651)".to_string(),
            )?;
        }
        if umlme > Decimal::ZERO {
            let sap_key = format!("{matnr}/{werks}/{lgort}/UMLME");
            umlme_seen_mat_plant.insert((matnr.clone(), werks.clone()));
            in_transit_stock.push(HanaInTransitStockView {
                company_code: co.as_str().to_string(),
                plant: werks.clone(),
                sloc: lgort.clone(),
                matnr: matnr.clone(),
                source_field: "MARD.UMLME".to_string(),
                qty: umlme,
                uom: uom.clone(),
            });
            stock_rows.push(HanaStockBucketRow {
                company_code: co.as_str().to_string(),
                plant: werks.clone(),
                sloc: lgort.clone(),
                matnr: matnr.clone(),
                bucket_kind: "in_transit".to_string(),
                special_stock_ind: "T".to_string(),
                partner_or_order_ref: None,
                batch: None,
                vfdat: None,
                expired: false,
                nettable_for_mrp: true,
                qty: umlme,
                uom,
                gl_account: accounts::INTERCOMPANY_IN_TRANSIT.to_string(),
                gl_value: (umlme * unit_cost).round_dp(ccy.minor_units()),
                currency: ccy,
                qals_lot_id: None,
                zz_heat_lot: None,
                zz_mill_cert_url: None,
                sap_table: "MARD".to_string(),
                sap_key: sap_key.clone(),
            });
            push_stock_layer(
                &co,
                &werks,
                &lgort,
                &matnr,
                StockBucket::InTransit,
                None,
                umlme,
                unit_cost,
                ccy,
                "303",
                "MARD",
                &sap_key,
                "HANA MARD.UMLME in-transfer stock".to_string(),
            )?;
        }
    }

    // 8a2. MARC.TRAME (Plant-level STO stock in transit when not already counted in MARD.UMLME)
    for pm in &plant_materials {
        if pm.trame_in_transit > Decimal::ZERO
            && !umlme_seen_mat_plant.contains(&(pm.matnr.clone(), pm.werks.clone()))
        {
            let co = CompanyCode::new(&pm.company_code);
            let ccy = topology.currency_for_company(&co);
            let uom = uom_resolver
                .resolve(mara_by_matnr.get(&pm.matnr).map(|m| col(m, "MEINS")).unwrap_or("EA"))
                .code()
                .to_string();
            let sap_key = format!("{}/{}/TRAME", pm.matnr, pm.werks);
            in_transit_stock.push(HanaInTransitStockView {
                company_code: pm.company_code.clone(),
                plant: pm.werks.clone(),
                sloc: "TRANSIT".to_string(),
                matnr: pm.matnr.clone(),
                source_field: "MARC.TRAME".to_string(),
                qty: pm.trame_in_transit,
                uom: uom.clone(),
            });
            stock_rows.push(HanaStockBucketRow {
                company_code: pm.company_code.clone(),
                plant: pm.werks.clone(),
                sloc: "TRANSIT".to_string(),
                matnr: pm.matnr.clone(),
                bucket_kind: "in_transit".to_string(),
                special_stock_ind: "STO".to_string(),
                partner_or_order_ref: None,
                batch: None,
                vfdat: None,
                expired: false,
                nettable_for_mrp: true,
                qty: pm.trame_in_transit,
                uom,
                gl_account: accounts::INTERCOMPANY_IN_TRANSIT.to_string(),
                gl_value: (pm.trame_in_transit * pm.standard_unit_cost).round_dp(ccy.minor_units()),
                currency: ccy,
                qals_lot_id: None,
                zz_heat_lot: None,
                zz_mill_cert_url: None,
                sap_table: "MARC".to_string(),
                sap_key: sap_key.clone(),
            });
            push_stock_layer(
                &co,
                &pm.werks,
                "TRANSIT",
                &pm.matnr,
                StockBucket::InTransit,
                None,
                pm.trame_in_transit,
                pm.standard_unit_cost,
                ccy,
                "641",
                "MARC",
                &sap_key,
                "HANA MARC.TRAME STO stock in transit".to_string(),
            )?;
        }
    }

    // 8b. MCHB (Batch-managed stock: CLABS + CINSM + CSPEM + CRETM + MCHA.VFDAT expiry!)
    for r in get_rows("MCHB") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        let lgort = col(r, "LGORT").to_string();
        let charg = col(r, "CHARG").to_string();
        if matnr.is_empty() {
            continue;
        }
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| default_company.clone());
        let ccy = topology.currency_for_company(&co);
        let unit_cost = mbew_cost_by_key
            .get(&(matnr.clone(), werks.clone()))
            .map(|(uc, _, _, _)| *uc)
            .unwrap_or(Decimal::ZERO);
        let inv_class = inventory_class_for_mtart(
            mara_by_matnr.get(&matnr).map(|m| col(m, "MTART")).unwrap_or("ROH"),
        );
        let uom = uom_resolver
            .resolve(mara_by_matnr.get(&matnr).map(|m| col(m, "MEINS")).unwrap_or("EA"))
            .code()
            .to_string();
        let (vfdat, heat_lot) = mcha_meta
            .get(&(matnr.clone(), werks.clone(), charg.clone()))
            .or_else(|| mcha_meta.get(&(matnr.clone(), "*".to_string(), charg.clone())))
            .cloned()
            .unwrap_or((None, None));
        let expired = vfdat.is_some_and(|d| d < opts.as_of_date);
        let cert_url = opt_col(r, "ZZ_MILL_CERT_URL");

        let clabs = parse_sap_decimal(col(r, "CLABS")).unwrap_or(Decimal::ZERO);
        let cinsm = parse_sap_decimal(col(r, "CINSM")).unwrap_or(Decimal::ZERO);
        let cspem = parse_sap_decimal(col(r, "CSPEM")).unwrap_or(Decimal::ZERO);
        let cretm = parse_sap_decimal(col(r, "CRETM")).unwrap_or(Decimal::ZERO);

        if clabs > Decimal::ZERO {
            let sap_key = format!("{matnr}/{werks}/{lgort}/{charg}");
            stock_rows.push(HanaStockBucketRow {
                company_code: co.as_str().to_string(),
                plant: werks.clone(),
                sloc: lgort.clone(),
                matnr: matnr.clone(),
                bucket_kind: if expired { "expired_batch".to_string() } else { "unrestricted".to_string() },
                special_stock_ind: "BATCH".to_string(),
                partner_or_order_ref: None,
                batch: Some(charg.clone()),
                vfdat,
                expired,
                nettable_for_mrp: !expired,
                qty: clabs,
                uom: uom.clone(),
                gl_account: inv_class.inventory_account().0,
                gl_value: (clabs * unit_cost).round_dp(ccy.minor_units()),
                currency: ccy,
                qals_lot_id: None,
                zz_heat_lot: heat_lot.clone(),
                zz_mill_cert_url: cert_url.clone(),
                sap_table: "MCHB".to_string(),
                sap_key: sap_key.clone(),
            });
            let bucket = if expired { StockBucket::Blocked } else { StockBucket::Unrestricted };
            push_stock_layer(
                &co,
                &werks,
                &lgort,
                &matnr,
                bucket,
                Some(charg.clone()),
                clabs,
                unit_cost,
                ccy,
                "561",
                "MCHB",
                &sap_key,
                format!("HANA MCHB batch {charg} (expired={expired})"),
            )?;
        }
        if cinsm > Decimal::ZERO {
            let sap_key = format!("{matnr}/{werks}/{lgort}/{charg}/CINSM");
            stock_rows.push(HanaStockBucketRow {
                company_code: co.as_str().to_string(),
                plant: werks.clone(),
                sloc: lgort.clone(),
                matnr: matnr.clone(),
                bucket_kind: "quarantine".to_string(),
                special_stock_ind: "Q-BATCH".to_string(),
                partner_or_order_ref: qals_by_mat_plant.get(&(matnr.clone(), werks.clone())).cloned(),
                batch: Some(charg.clone()),
                vfdat,
                expired,
                nettable_for_mrp: false,
                qty: cinsm,
                uom: uom.clone(),
                gl_account: accounts::INVENTORY_QUARANTINE.to_string(),
                gl_value: (cinsm * unit_cost).round_dp(ccy.minor_units()),
                currency: ccy,
                qals_lot_id: qals_by_mat_plant.get(&(matnr.clone(), werks.clone())).cloned(),
                zz_heat_lot: heat_lot.clone(),
                zz_mill_cert_url: cert_url.clone(),
                sap_table: "MCHB".to_string(),
                sap_key: sap_key.clone(),
            });
            push_stock_layer(
                &co,
                &werks,
                &lgort,
                &matnr,
                StockBucket::Quarantine,
                Some(charg.clone()),
                cinsm,
                unit_cost,
                ccy,
                "322",
                "MCHB",
                &sap_key,
                format!("HANA MCHB.CINSM batch {charg} QM quarantine"),
            )?;
        }
        if cspem > Decimal::ZERO {
            let sap_key = format!("{matnr}/{werks}/{lgort}/{charg}/CSPEM");
            stock_rows.push(HanaStockBucketRow {
                company_code: co.as_str().to_string(),
                plant: werks.clone(),
                sloc: lgort.clone(),
                matnr: matnr.clone(),
                bucket_kind: "blocked".to_string(),
                special_stock_ind: "BLK-BATCH".to_string(),
                partner_or_order_ref: None,
                batch: Some(charg.clone()),
                vfdat,
                expired,
                nettable_for_mrp: false,
                qty: cspem,
                uom: uom.clone(),
                gl_account: inv_class.inventory_account().0,
                gl_value: (cspem * unit_cost).round_dp(ccy.minor_units()),
                currency: ccy,
                qals_lot_id: None,
                zz_heat_lot: heat_lot.clone(),
                zz_mill_cert_url: cert_url.clone(),
                sap_table: "MCHB".to_string(),
                sap_key: sap_key.clone(),
            });
            push_stock_layer(
                &co,
                &werks,
                &lgort,
                &matnr,
                StockBucket::Blocked,
                Some(charg.clone()),
                cspem,
                unit_cost,
                ccy,
                "344",
                "MCHB",
                &sap_key,
                format!("HANA MCHB.CSPEM batch {charg} blocked"),
            )?;
        }
        if cretm > Decimal::ZERO {
            let sap_key = format!("{matnr}/{werks}/{lgort}/{charg}/CRETM");
            stock_rows.push(HanaStockBucketRow {
                company_code: co.as_str().to_string(),
                plant: werks.clone(),
                sloc: lgort.clone(),
                matnr: matnr.clone(),
                bucket_kind: "customer_returns".to_string(),
                special_stock_ind: "651-BATCH".to_string(),
                partner_or_order_ref: None,
                batch: Some(charg.clone()),
                vfdat,
                expired,
                nettable_for_mrp: false,
                qty: cretm,
                uom,
                gl_account: accounts::INVENTORY_QUARANTINE.to_string(),
                gl_value: (cretm * unit_cost).round_dp(ccy.minor_units()),
                currency: ccy,
                qals_lot_id: None,
                zz_heat_lot: heat_lot,
                zz_mill_cert_url: cert_url,
                sap_table: "MCHB".to_string(),
                sap_key: sap_key.clone(),
            });
            push_stock_layer(
                &co,
                &werks,
                &lgort,
                &matnr,
                StockBucket::CustomerReturns,
                Some(charg),
                cretm,
                unit_cost,
                ccy,
                "651",
                "MCHB",
                &sap_key,
                "HANA MCHB.CRETM batch returns stock".to_string(),
            )?;
        }
    }

    // 8c. MSLB (Special Stock O — Subcontractor stock, GL 1315)
    let mut total_mslb_by_vendor_mat: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut total_mslb_value_by_co: BTreeMap<String, Decimal> = BTreeMap::new();
    for r in get_rows("MSLB") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        let lifnr = col(r, "LIFNR").to_string();
        let lblab = parse_sap_decimal(col(r, "LBLAB")).unwrap_or(Decimal::ZERO);
        let lbins = parse_sap_decimal(col(r, "LBINS")).unwrap_or(Decimal::ZERO);
        let total_o = lblab + lbins;
        if matnr.is_empty() || total_o <= Decimal::ZERO {
            continue;
        }
        *total_mslb_by_vendor_mat
            .entry((lifnr.clone(), matnr.clone()))
            .or_insert(Decimal::ZERO) += total_o;
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| default_company.clone());
        let ccy = topology.currency_for_company(&co);
        let unit_cost = mbew_cost_by_key
            .get(&(matnr.clone(), werks.clone()))
            .map(|(uc, _, _, _)| *uc)
            .unwrap_or(Decimal::ZERO);
        let gl_val = (total_o * unit_cost).round_dp(ccy.minor_units());
        *total_mslb_value_by_co
            .entry(co.as_str().to_string())
            .or_insert(Decimal::ZERO) += gl_val;
        let uom = uom_resolver
            .resolve(mara_by_matnr.get(&matnr).map(|m| col(m, "MEINS")).unwrap_or("EA"))
            .code()
            .to_string();
        let sap_key = format!("{matnr}/{werks}/O/{lifnr}");
        stock_rows.push(HanaStockBucketRow {
            company_code: co.as_str().to_string(),
            plant: werks.clone(),
            sloc: "SUBCON".to_string(),
            matnr: matnr.clone(),
            bucket_kind: "at_subcontractor".to_string(),
            special_stock_ind: "O".to_string(),
            partner_or_order_ref: Some(lifnr.clone()),
            batch: None,
            vfdat: None,
            expired: false,
            nettable_for_mrp: false,
            qty: total_o,
            uom,
            gl_account: accounts::INVENTORY_AT_SUBCONTRACTOR.to_string(),
            gl_value: gl_val,
            currency: ccy,
            qals_lot_id: None,
            zz_heat_lot: None,
            zz_mill_cert_url: None,
            sap_table: "MSLB".to_string(),
            sap_key: sap_key.clone(),
        });
        push_stock_layer(
            &co,
            &werks,
            "SUBCON",
            &matnr,
            StockBucket::AtSubcontractor {
                vendor_id: lifnr.clone(),
            },
            None,
            total_o,
            unit_cost,
            ccy,
            "541",
            "MSLB",
            &sap_key,
            format!("HANA MSLB special stock O at subcontractor {lifnr}"),
        )?;
    }

    // 8d. MSKA (Special Stock E — MTO Sales Order Stock)
    for r in get_rows("MSKA") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        let lgort = opt_col(r, "LGORT").unwrap_or_else(|| "1001".to_string());
        let vbeln = col(r, "VBELN");
        let posnr = col(r, "POSNR");
        let kalab = parse_sap_decimal(col(r, "KALAB")).unwrap_or(Decimal::ZERO);
        let kains = parse_sap_decimal(col(r, "KAINS")).unwrap_or(Decimal::ZERO);
        let kaspe = parse_sap_decimal(col(r, "KASPE")).unwrap_or(Decimal::ZERO);
        let total_e = kalab + kains + kaspe;
        if matnr.is_empty() || total_e <= Decimal::ZERO {
            continue;
        }
        let so_ref = format!("{vbeln}/{posnr}");
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| default_company.clone());
        let ccy = topology.currency_for_company(&co);
        let unit_cost = mbew_cost_by_key
            .get(&(matnr.clone(), werks.clone()))
            .map(|(uc, _, _, _)| *uc)
            .unwrap_or(Decimal::ZERO);
        let inv_class = inventory_class_for_mtart(
            mara_by_matnr.get(&matnr).map(|m| col(m, "MTART")).unwrap_or("ROH"),
        );
        let uom = uom_resolver
            .resolve(mara_by_matnr.get(&matnr).map(|m| col(m, "MEINS")).unwrap_or("EA"))
            .code()
            .to_string();
        let sap_key = format!("{matnr}/{werks}/{lgort}/E/{so_ref}");
        stock_rows.push(HanaStockBucketRow {
            company_code: co.as_str().to_string(),
            plant: werks.clone(),
            sloc: lgort.clone(),
            matnr: matnr.clone(),
            bucket_kind: "sales_order_e_stock".to_string(),
            special_stock_ind: "E".to_string(),
            partner_or_order_ref: Some(so_ref.clone()),
            batch: None,
            vfdat: None,
            expired: false,
            nettable_for_mrp: false,
            qty: total_e,
            uom,
            gl_account: inv_class.inventory_account().0,
            gl_value: (total_e * unit_cost).round_dp(ccy.minor_units()),
            currency: ccy,
            qals_lot_id: None,
            zz_heat_lot: None,
            zz_mill_cert_url: None,
            sap_table: "MSKA".to_string(),
            sap_key: sap_key.clone(),
        });
        push_stock_layer(
            &co,
            &werks,
            &lgort,
            &matnr,
            StockBucket::SalesOrderEStock {
                sales_order_id: so_ref.clone(),
            },
            None,
            total_e,
            unit_cost,
            ccy,
            "561",
            "MSKA",
            &sap_key,
            format!("HANA MSKA special stock E pegged to {so_ref}"),
        )?;
    }

    // 8e. MKOL (Special Stock K — Vendor Consignment Stock @ $0.00 GL valuation!)
    for r in get_rows("MKOL") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        let lgort = opt_col(r, "LGORT").unwrap_or_else(|| "1001".to_string());
        let lifnr = col(r, "LIFNR").to_string();
        let slabs = parse_sap_decimal(col(r, "SLABS")).unwrap_or(Decimal::ZERO);
        let sinsm = parse_sap_decimal(col(r, "SINSM")).unwrap_or(Decimal::ZERO);
        let sspem = parse_sap_decimal(col(r, "SSPEM")).unwrap_or(Decimal::ZERO);
        let total_k = slabs + sinsm + sspem;
        if matnr.is_empty() || total_k <= Decimal::ZERO {
            continue;
        }
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| default_company.clone());
        let ccy = topology.currency_for_company(&co);
        let uom = uom_resolver
            .resolve(mara_by_matnr.get(&matnr).map(|m| col(m, "MEINS")).unwrap_or("EA"))
            .code()
            .to_string();
        let sap_key = format!("{matnr}/{werks}/{lgort}/K/{lifnr}");
        stock_rows.push(HanaStockBucketRow {
            company_code: co.as_str().to_string(),
            plant: werks.clone(),
            sloc: lgort.clone(),
            matnr: matnr.clone(),
            bucket_kind: "vendor_consignment_k_stock".to_string(),
            special_stock_ind: "K".to_string(),
            partner_or_order_ref: Some(lifnr.clone()),
            batch: None,
            vfdat: None,
            expired: false,
            nettable_for_mrp: false,
            qty: total_k,
            uom,
            gl_account: "CONSIGNMENT-OFF-BS".to_string(),
            gl_value: Decimal::ZERO,
            currency: ccy,
            qals_lot_id: None,
            zz_heat_lot: None,
            zz_mill_cert_url: None,
            sap_table: "MKOL".to_string(),
            sap_key: sap_key.clone(),
        });
        push_stock_layer(
            &co,
            &werks,
            &lgort,
            &matnr,
            StockBucket::VendorConsignmentKStock {
                vendor_id: lifnr.clone(),
            },
            None,
            total_k,
            Decimal::ZERO,
            ccy,
            "561K",
            "MKOL",
            &sap_key,
            format!("HANA MKOL special stock K vendor consignment ({lifnr}, $0.00 GL)"),
        )?;
    }

    // 9. Sales & Distribution:
    //    VBAK/VBAP/VBEP/VBPA/VBKD/VBFA + PRCD_ELEMENTS (KRECH='A' fixed!) +
    //    UKMBP_CMS_SGM + UKM_ITEM/UKM_TOTALS + LIKP/LIPS (WBSTK='C'!) + VBRK/VBRP +
    //    FPLA/FPLT + KNVV/KNVP + TVKO (VKORG != BUKRS!)
    let mut ukm_exposure_by_partner_sgm: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for tbl in ["UKM_ITEM", "UKM_TOTALS"] {
        for r in get_rows(tbl) {
            let p = col(r, "PARTNER").to_string();
            let sgm = col(r, "CREDIT_SGMNT").to_string();
            let ccy = Currency::new(col(r, "CURRENCY")).unwrap_or(topology.group_currency);
            let amt = tcurx
                .scale_str(col_any(r, &["AMOUNT", "OPEN_AMOUNT"]), ccy)?
                .scaled_amount;
            if !p.is_empty() && !sgm.is_empty() {
                *ukm_exposure_by_partner_sgm.entry((p, sgm)).or_insert(Decimal::ZERO) += amt;
            }
        }
    }
    let mut ukm_by_partner_sgm: BTreeMap<(String, String), (Decimal, Decimal)> = BTreeMap::new();
    for r in get_rows("UKMBP_CMS_SGM") {
        let p = col(r, "PARTNER").to_string();
        let sgm = col(r, "CREDIT_SGMNT").to_string();
        let ccy = Currency::new(col(r, "CURRENCY")).unwrap_or(topology.group_currency);
        let limit = tcurx.scale_str(col(r, "CREDIT_LIMIT"), ccy)?.scaled_amount;
        let exposure = ukm_exposure_by_partner_sgm
            .get(&(p.clone(), sgm.clone()))
            .copied()
            .or_else(|| {
                opt_col(r, "OPEN_EXPOSURE")
                    .and_then(|s| tcurx.scale_str(&s, ccy).ok())
                    .map(|s| s.scaled_amount)
            })
            .unwrap_or(Decimal::ZERO);
        ukm_by_partner_sgm.insert((p, sgm), (limit, exposure));
    }

    let mut prcd_by_key: BTreeMap<(String, String), Vec<&HanaRow>> = BTreeMap::new();
    for r in get_rows("PRCD_ELEMENTS") {
        let knumv = col(r, "KNUMV").to_string();
        let kposn = col(r, "KPOSN").to_string();
        prcd_by_key.entry((knumv, kposn)).or_default().push(r);
    }

    let mut vbep_by_key: BTreeMap<(String, String), Vec<&HanaRow>> = BTreeMap::new();
    for r in get_rows("VBEP") {
        vbep_by_key
            .entry((col(r, "VBELN").to_string(), col(r, "POSNR").to_string()))
            .or_default()
            .push(r);
    }

    let mut vbpa_by_vbeln: BTreeMap<String, Vec<&HanaRow>> = BTreeMap::new();
    for r in get_rows("VBPA") {
        vbpa_by_vbeln
            .entry(col(r, "VBELN").to_string())
            .or_default()
            .push(r);
    }

    // VBKD keyed by (VBELN, POSNR) so item-level Incoterms/ZTERM don't overwrite header '000000'
    let mut vbkd_by_vbeln_pos: BTreeMap<(String, String), &HanaRow> = BTreeMap::new();
    let mut vbkd_header_by_vbeln: BTreeMap<String, &HanaRow> = BTreeMap::new();
    for r in get_rows("VBKD") {
        let v = col(r, "VBELN").to_string();
        let pos = col(r, "POSNR").to_string();
        if pos.is_empty() || pos == "000000" {
            vbkd_header_by_vbeln.insert(v.clone(), r);
        } else {
            vbkd_header_by_vbeln.entry(v.clone()).or_insert(r);
        }
        vbkd_by_vbeln_pos.insert((v, pos), r);
    }

    // LIKP + LIPS Deliveries: ONLY count PGI-posted deliveries (`WBSTK='C'`, or `WADAT_IST` non-empty
    // when `WBSTK` column absent) in `shipped_by_so_line`!
    let mut lips_by_vbeln: BTreeMap<String, Vec<&HanaRow>> = BTreeMap::new();
    for r in get_rows("LIPS") {
        lips_by_vbeln
            .entry(col(r, "VBELN").to_string())
            .or_default()
            .push(r);
    }
    let mut shipped_by_so_line: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut deliveries: Vec<HanaDeliveryView> = Vec::new();
    let likp_has_wbstk = table_cols
        .get("LIKP")
        .map(|cs| cs.iter().any(|c| c.name == "WBSTK"))
        .unwrap_or(false);
    let likp_has_wadat = table_cols
        .get("LIKP")
        .map(|cs| cs.iter().any(|c| c.name == "WADAT_IST"))
        .unwrap_or(false);

    for r in get_rows("LIKP") {
        let vbeln = col(r, "VBELN").to_string();
        if vbeln.is_empty() {
            continue;
        }
        let lfart = col(r, "LFART").to_string();
        let wbstk = col(r, "WBSTK").to_ascii_uppercase();
        let actual_gi_date = parse_sap_opt_date(col(r, "WADAT_IST"))?;
        let pgi_posted = if likp_has_wbstk && !wbstk.is_empty() {
            wbstk == "C"
        } else if likp_has_wadat {
            actual_gi_date.is_some()
        } else {
            true
        };
        let mut d_lines = Vec::new();
        if let Some(l_rows) = lips_by_vbeln.get(&vbeln) {
            for lr in l_rows {
                let vgbel = col(lr, "VGBEL").to_string();
                let vgpos = col(lr, "VGPOS").to_string();
                let lfimg = parse_sap_decimal(col(lr, "LFIMG")).unwrap_or(Decimal::ZERO);
                if pgi_posted
                    && !lfart.eq_ignore_ascii_case("LR")
                    && !vgbel.is_empty()
                    && lfimg > Decimal::ZERO
                {
                    *shipped_by_so_line
                        .entry((vgbel.clone(), vgpos.clone()))
                        .or_insert(Decimal::ZERO) += lfimg;
                }
                d_lines.push(HanaDeliveryLineView {
                    posnr: col(lr, "POSNR").to_string(),
                    matnr: strip_alpha_zeros(col(lr, "MATNR")),
                    werks: col(lr, "WERKS").to_string(),
                    lgort: col(lr, "LGORT").to_string(),
                    charg: opt_col(lr, "CHARG"),
                    qty: lfimg,
                    uom: uom_resolver.resolve(col(lr, "VRKME")).code().to_string(),
                    ref_sales_order: vgbel,
                    ref_sales_item: vgpos,
                });
            }
        }
        deliveries.push(HanaDeliveryView {
            vbeln,
            lfart,
            vstel: col(r, "VSTEL").to_string(),
            ship_to_kunnr: col(r, "KUNNR").to_string(),
            wbstk: if wbstk.is_empty() && pgi_posted { "C".to_string() } else { wbstk },
            pgi_posted,
            actual_gi_date,
            lines: d_lines,
        });
    }

    // VBRK + VBRP Billing Documents (previously phantom — now actively parsed!)
    let mut vbrp_by_vbeln: BTreeMap<String, Vec<&HanaRow>> = BTreeMap::new();
    for r in get_rows("VBRP") {
        vbrp_by_vbeln
            .entry(col(r, "VBELN").to_string())
            .or_default()
            .push(r);
    }
    let mut invoiced_by_so_line: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut billing_docs: Vec<HanaBillingDocView> = Vec::new();
    for r in get_rows("VBRK") {
        let vbeln = col(r, "VBELN").to_string();
        if vbeln.is_empty() {
            continue;
        }
        let vkorg = col(r, "VKORG").to_string();
        let co = topology.company_for_sales_org(&vkorg, opt_col(r, "BUKRS").as_deref());
        let waerk = Currency::new(col(r, "WAERK")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let is_cancelled = col(r, "FKSTO").eq_ignore_ascii_case("X");
        let netwr = tcurx.scale_str(col(r, "NETWR"), waerk)?.scaled_amount;
        let mut b_lines = Vec::new();
        if let Some(l_rows) = vbrp_by_vbeln.get(&vbeln) {
            for lr in l_rows {
                let fkimg = parse_sap_decimal(col(lr, "FKIMG")).unwrap_or(Decimal::ZERO);
                let l_net = tcurx.scale_str(col(lr, "NETWR"), waerk)?.scaled_amount;
                let aubel = col(lr, "AUBEL").to_string();
                let aupos = col(lr, "AUPOS").to_string();
                if !is_cancelled && !aubel.is_empty() && fkimg > Decimal::ZERO {
                    *invoiced_by_so_line
                        .entry((aubel.clone(), aupos.clone()))
                        .or_insert(Decimal::ZERO) += fkimg;
                }
                b_lines.push(HanaBillingLineView {
                    posnr: col(lr, "POSNR").to_string(),
                    matnr: strip_alpha_zeros(col(lr, "MATNR")),
                    billed_qty: fkimg,
                    net_value: l_net,
                    ref_delivery: col(lr, "VGBEL").to_string(),
                    ref_sales_order: aubel,
                    ref_sales_item: aupos,
                });
            }
        }
        billing_docs.push(HanaBillingDocView {
            vbeln,
            fkart: col(r, "FKART").to_string(),
            vkorg,
            company_code: co.as_str().to_string(),
            payer_kunrg: col(r, "KUNRG").to_string(),
            currency: waerk,
            billing_date: parse_sap_opt_date(col(r, "FKDAT"))?,
            net_value: netwr,
            is_cancelled,
            lines: b_lines,
        });
    }

    // FPLA + FPLT SD Milestone & Periodic Billing Plans
    let mut fplt_by_fplnr: BTreeMap<String, Vec<&HanaRow>> = BTreeMap::new();
    for r in get_rows("FPLT") {
        fplt_by_fplnr
            .entry(col(r, "FPLNR").to_string())
            .or_default()
            .push(r);
    }
    let mut billing_plans: Vec<HanaBillingPlanView> = Vec::new();
    for r in get_rows("FPLA") {
        let fplnr = col(r, "FPLNR").to_string();
        if fplnr.is_empty() {
            continue;
        }
        let mut milestones = Vec::new();
        if let Some(m_rows) = fplt_by_fplnr.get(&fplnr) {
            for mr in m_rows {
                let ccy = Currency::new(col(mr, "WAERS")).unwrap_or(topology.group_currency);
                let fakwr = tcurx.scale_str(col(mr, "FAKWR"), ccy)?.scaled_amount;
                let fproz = parse_sap_decimal(col(mr, "FPROZ")).unwrap_or(Decimal::ZERO);
                milestones.push(HanaBillingMilestoneView {
                    fpltr: col(mr, "FPLTR").to_string(),
                    billing_date: parse_sap_opt_date(col_any(mr, &["FKDAT", "AFDAT"])).ok().flatten(),
                    percentage: fproz,
                    amount: fakwr,
                    currency: ccy,
                    billing_block_faksp: opt_col(mr, "FAKSP"),
                    billing_status_fksaf: col(mr, "FKSAF").to_string(),
                    description: opt_col_any(mr, &["TETXT", "MLSTN"])
                        .unwrap_or_else(|| format!("Milestone {}", col(mr, "FPLTR"))),
                });
            }
        }
        billing_plans.push(HanaBillingPlanView {
            fplnr,
            fplart: col(r, "FPLART").to_string(),
            vbeln: col(r, "VBELN").to_string(),
            posnr: col(r, "POSNR").to_string(),
            milestones,
        });
    }

    // KNVV + KNVP Customer Sales Areas & Partner Functions
    let mut knvp_by_area: BTreeMap<(String, String, String, String), Vec<HanaCustomerPartnerFuncView>> =
        BTreeMap::new();
    for r in get_rows("KNVP") {
        let key = (
            col(r, "KUNNR").to_string(),
            col(r, "VKORG").to_string(),
            col(r, "VTWEG").to_string(),
            col(r, "SPART").to_string(),
        );
        if !key.0.is_empty() {
            knvp_by_area
                .entry(key)
                .or_default()
                .push(HanaCustomerPartnerFuncView {
                    parvw: col(r, "PARVW").to_string(),
                    partner_kunn2: col(r, "KUNN2").to_string(),
                });
        }
    }
    let mut customer_sales_areas: Vec<HanaCustomerSalesAreaView> = Vec::new();
    for r in get_rows("KNVV") {
        if col(r, "LOEVM").eq_ignore_ascii_case("X") {
            continue;
        }
        let kunnr = col(r, "KUNNR").to_string();
        let vkorg = col(r, "VKORG").to_string();
        let vtweg = col(r, "VTWEG").to_string();
        let spart = col(r, "SPART").to_string();
        if kunnr.is_empty() {
            continue;
        }
        let co = topology.company_for_sales_org(&vkorg, None);
        let ccy = Currency::new(col(r, "WAERS")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let inco = match (opt_col(r, "INCO1"), opt_col(r, "INCO2")) {
            (Some(i1), Some(i2)) => Some(format!("{i1} {i2}")),
            (Some(i1), None) => Some(i1),
            _ => None,
        };
        let pfuncs = knvp_by_area
            .get(&(kunnr.clone(), vkorg.clone(), vtweg.clone(), spart.clone()))
            .cloned()
            .unwrap_or_default();
        customer_sales_areas.push(HanaCustomerSalesAreaView {
            kunnr,
            vkorg,
            vtweg,
            spart,
            currency: ccy,
            incoterms: inco,
            payment_terms: opt_col(r, "ZTERM"),
            price_group: opt_col(r, "KONDA"),
            delivery_priority: col(r, "LPRIO").to_string(),
            partner_functions: pfuncs,
        });
    }

    // Build O(N) VBFA adjacency list for fast BFS document-flow traversal!
    let mut all_vbfa_edges: Vec<HanaDocFlowEdge> = Vec::new();
    let mut vbfa_out_adj: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for r in get_rows("VBFA") {
        let vbelv = col(r, "VBELV").to_string();
        let vbeln = col(r, "VBELN").to_string();
        let vt_v = col(r, "VBTYP_V").to_string();
        let vt_n = col(r, "VBTYP_N").to_string();
        let waers = col(r, "WAERS").to_string();
        let ccy = Currency::new(&waers).unwrap_or(topology.group_currency);
        let rfmg = parse_sap_decimal(col(r, "RFMNG")).unwrap_or(Decimal::ZERO);
        let rfwrt = tcurx.scale_str(col(r, "RFWRT"), ccy)?.scaled_amount;
        let idx = all_vbfa_edges.len();
        vbfa_out_adj.entry(vbelv.clone()).or_default().push(idx);
        all_vbfa_edges.push(HanaDocFlowEdge {
            preceding_doc: vbelv,
            preceding_type: vt_v.clone(),
            preceding_label: vbtyp_label(&vt_v).to_string(),
            subsequent_doc: vbeln,
            subsequent_type: vt_n.clone(),
            subsequent_label: vbtyp_label(&vt_n).to_string(),
            qty: rfmg,
            value: rfwrt,
            currency: waers,
        });
    }

    let mut vbap_by_vbeln: BTreeMap<String, Vec<&HanaRow>> = BTreeMap::new();
    for r in get_rows("VBAP") {
        vbap_by_vbeln
            .entry(col(r, "VBELN").to_string())
            .or_default()
            .push(r);
    }

    let mut sd_orders: Vec<HanaSalesOrderView> = Vec::new();
    let mut master_sales_orders: Vec<SalesOrderRecord> = Vec::new();
    let mut so_events: Vec<EventEnvelope> = Vec::new();
    let mut so_net_by_ccy: BTreeMap<String, Decimal> = BTreeMap::new();

    for r in get_rows("VBAK") {
        let vbeln = col(r, "VBELN").to_string();
        if vbeln.is_empty() {
            continue;
        }
        let auart = col(r, "AUART").to_ascii_uppercase();
        let is_return = auart == "RE";
        let is_credit_memo = auart == "CR";
        let is_contract = auart == "G" || auart == "WK1";
        let vkorg = col(r, "VKORG").to_string();
        // Resolve VKORG -> BUKRS via VBAK.BUKRS_VF -> TVKO(VKORG).BUKRS -> fallback VKORG!
        let co = topology.company_for_sales_org(&vkorg, opt_col(r, "BUKRS_VF").as_deref());
        let waerk = Currency::new(col(r, "WAERK")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let kunnr = col(r, "KUNNR").to_string();
        let bp_partner = bp_by_cust.get(&kunnr).cloned().unwrap_or_else(|| kunnr.clone());
        let sold_to_name = kna1_by_kunnr
            .get(&kunnr)
            .and_then(|kr| opt_col(kr, "NAME1"))
            .or_else(|| bp_by_partner.get(&bp_partner).map(|b| b.name.clone()))
            .unwrap_or_else(|| kunnr.clone());
        let knumv = col(r, "KNUMV").to_string();
        let cmgst = col(r, "CMGST").to_string();
        let kkber = opt_col(r, "KKBER")
            .or_else(|| {
                topology
                    .companies
                    .get(&co)
                    .map(|c| c.credit_control_area.clone())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| vkorg.clone());
        let co_str = co.as_str().to_string();
        let (credit_limit, credit_exposure) = ukm_by_partner_sgm
            .get(&(bp_partner.clone(), kkber.clone()))
            .or_else(|| ukm_by_partner_sgm.get(&(bp_partner.clone(), co_str.clone())))
            .or_else(|| ukm_by_partner_sgm.get(&(bp_partner.clone(), vkorg.clone())))
            .or_else(|| ukm_by_partner_sgm.get(&(kunnr.clone(), kkber)))
            .or_else(|| ukm_by_partner_sgm.get(&(kunnr.clone(), co_str)))
            .or_else(|| ukm_by_partner_sgm.get(&(kunnr.clone(), vkorg.clone())))
            .copied()
            .unwrap_or((Decimal::ZERO, Decimal::ZERO));
        let credit_over_limit = (credit_exposure - credit_limit).max(Decimal::ZERO);
        let credit_blocked = cmgst.eq_ignore_ascii_case("B")
            || cmgst.eq_ignore_ascii_case("C")
            || (cmgst.is_empty()
                && credit_over_limit > Decimal::ZERO
                && !is_return
                && !is_credit_memo);
        let vbkd = vbkd_header_by_vbeln.get(&vbeln).copied();
        let incoterms = vbkd.and_then(|d| {
            let i1 = col(d, "INCO1");
            let i2 = col(d, "INCO2");
            if i1.is_empty() {
                None
            } else if i2.is_empty() {
                Some(i1.to_string())
            } else {
                Some(format!("{i1} {i2}"))
            }
        });
        let payment_terms = vbkd.and_then(|d| opt_col(d, "ZTERM"));
        let customer_po = opt_col(r, "BSTNK").or_else(|| vbkd.and_then(|d| opt_col(d, "BSTKD")));

        let mut partners = Vec::new();
        if let Some(p_rows) = vbpa_by_vbeln.get(&vbeln) {
            for pr in p_rows {
                let p_posnr = col(pr, "POSNR");
                if !p_posnr.is_empty() && p_posnr != "000000" {
                    continue;
                }
                let parvw = col(pr, "PARVW").to_ascii_uppercase();
                let pkunnr = col_any(pr, &["KUNNR", "LIFNR", "PERNR"]).to_string();
                let krec = kna1_by_kunnr.get(&pkunnr);
                partners.push(HanaPartnerRole {
                    parvw: parvw.clone(),
                    role_label: partner_role_label(&parvw).to_string(),
                    partner_id: pkunnr.clone(),
                    name: krec
                        .and_then(|kr| opt_col(kr, "NAME1"))
                        .unwrap_or_else(|| pkunnr.clone()),
                    city: krec.and_then(|kr| opt_col(kr, "ORT01")).unwrap_or_default(),
                    country_iso2: krec.and_then(|kr| opt_col(kr, "LAND1")).unwrap_or_default(),
                });
            }
        }

        let mut lines = Vec::new();
        let mut master_lines = Vec::new();
        let mut active_backlog_total = Decimal::ZERO;
        let mut first_plant = topology
            .plants
            .values()
            .find(|p| p.company_code == co)
            .map(|p| p.plant_id.as_str().to_string())
            .unwrap_or_else(|| default_plant.clone());
        let mut disputed_amount: Option<Decimal> = None;
        let mut restocking_deduction: Option<Decimal> = None;

        if let Some(l_rows) = vbap_by_vbeln.get(&vbeln) {
            for (idx, lr) in l_rows.iter().enumerate() {
                let posnr = col(lr, "POSNR").to_string();
                let matnr = strip_alpha_zeros(col(lr, "MATNR"));
                let werks = col(lr, "WERKS").to_string();
                if idx == 0 && !werks.is_empty() {
                    first_plant = werks.clone();
                }
                let ordered_qty = parse_sap_decimal(col(lr, "KWMENG"))?;
                let shipped_qty = shipped_by_so_line
                    .get(&(vbeln.clone(), posnr.clone()))
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                let invoiced_qty = invoiced_by_so_line
                    .get(&(vbeln.clone(), posnr.clone()))
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                let abgru = opt_col(lr, "ABGRU");
                let is_rejected = abgru.is_some();
                let open_qty = if is_rejected || is_return {
                    Decimal::ZERO
                } else {
                    (ordered_qty - shipped_qty).max(Decimal::ZERO)
                };
                let net_value = tcurx.scale_str(col(lr, "NETWR"), waerk)?.scaled_amount;
                let cuobj = opt_col(lr, "CUOBJ");
                let variant_characteristics = cuobj
                    .as_deref()
                    .and_then(|c| {
                        ausp_by_objek
                            .get(c)
                            .or_else(|| ausp_by_objek.get(&strip_alpha_zeros(c)))
                            .cloned()
                    })
                    .unwrap_or_default();
                let wbs_id = opt_col(lr, "PS_PSP_PNR").map(|raw_w| {
                    prps_posid_by_pspnr
                        .get(&raw_w)
                        .or_else(|| prps_posid_by_pspnr.get(&strip_alpha_zeros(&raw_w)))
                        .cloned()
                        .unwrap_or(raw_w)
                });
                let billing_plan_fplnr = opt_col(lr, "FPLNR").or_else(|| {
                    vbkd_by_vbeln_pos
                        .get(&(vbeln.clone(), posnr.clone()))
                        .and_then(|d| opt_col(d, "FPLNR"))
                });

                let mut pricing_conditions = Vec::new();
                let mut pricing_net_total = Decimal::ZERO;
                let mut vprs_cost = Decimal::ZERO;
                if let Some(c_rows) = prcd_by_key.get(&(knumv.clone(), posnr.clone())) {
                    for cr in c_rows {
                        let kschl = col(cr, "KSCHL").to_ascii_uppercase();
                        let kstat = col(cr, "KSTAT").eq_ignore_ascii_case("X");
                        let kinak = !col(cr, "KINAK").is_empty();
                        let krech = col(cr, "KRECH").to_ascii_uppercase();
                        let raw_unit = col(cr, "WAERS").to_string();
                        // CRITICAL FIX: Percentage condition (KRECH == 'A' OR WAERS == '%')
                        // MUST NEVER be scaled by TCURX (fixes 100x JPY % bug)!
                        let is_percent = krech == "A" || raw_unit == "%";
                        let c_unit = if is_percent && raw_unit.is_empty() {
                            "%".to_string()
                        } else {
                            raw_unit
                        };
                        let rate = if is_percent {
                            parse_sap_decimal(col(cr, "KBETR"))?
                        } else {
                            let cc = Currency::new(&c_unit).unwrap_or(waerk);
                            tcurx.scale_str(col(cr, "KBETR"), cc)?.scaled_amount
                        };
                        let amount = tcurx.scale_str(col(cr, "KWERT"), waerk)?.scaled_amount;
                        if kschl == "VPRS" {
                            vprs_cost = amount.abs();
                        } else if !kstat && !kinak {
                            pricing_net_total += amount;
                        }
                        if is_credit_memo && kschl == "ZRSK" {
                            restocking_deduction = Some(amount.abs());
                            disputed_amount = Some(amount.abs());
                        }
                        pricing_conditions.push(HanaPricingCondition {
                            stunr: col(cr, "STUNR").to_string(),
                            kschl: kschl.clone(),
                            description: condition_description(&kschl).to_string(),
                            rate,
                            amount,
                            currency_or_unit: c_unit,
                            is_statistical: kstat,
                            is_inactive: kinak,
                            tax_code: opt_col(cr, "MWSK1"),
                            variant_key: opt_col(cr, "VARCOND"),
                        });
                    }
                } else {
                    pricing_net_total = net_value;
                }
                let margin_amt = if vprs_cost > Decimal::ZERO {
                    pricing_net_total - vprs_cost
                } else {
                    Decimal::ZERO
                };
                let margin_pct = if vprs_cost > Decimal::ZERO && pricing_net_total > Decimal::ZERO {
                    ((margin_amt * Decimal::from(100)) / pricing_net_total).round_dp(2)
                } else {
                    Decimal::ZERO
                };

                let schedule_lines = vbep_by_key
                    .get(&(vbeln.clone(), posnr.clone()))
                    .map(|rows| {
                        rows.iter()
                            .map(|sr| HanaScheduleLine {
                                etenr: col(sr, "ETENR").to_string(),
                                delivery_date: parse_sap_opt_date(col(sr, "EDATU")).ok().flatten(),
                                ordered_qty: parse_sap_decimal(col(sr, "WMENG")).unwrap_or(Decimal::ZERO),
                                confirmed_qty: parse_sap_decimal(col(sr, "BMENG")).unwrap_or(Decimal::ZERO),
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                if !is_rejected && !is_return && !is_credit_memo && !is_contract {
                    active_backlog_total += net_value;
                    let u = uom_resolver.resolve(col(lr, "VRKME"));
                    let unit_price = if ordered_qty > Decimal::ZERO {
                        (net_value / ordered_qty).round_dp(6)
                    } else {
                        Decimal::ZERO
                    };
                    let line_no = posnr
                        .trim_start_matches('0')
                        .parse::<u32>()
                        .unwrap_or(((idx + 1) * 10) as u32);
                    master_lines.push(SalesOrderLineRecord {
                        line_no,
                        item_id: PartId::new(&matnr),
                        description: makt_by_matnr
                            .get(&matnr)
                            .cloned()
                            .unwrap_or_else(|| matnr.clone()),
                        qty_ordered: ordered_qty,
                        qty_shipped: shipped_qty,
                        unit: u,
                        unit_price,
                        requested_date: parse_sap_opt_date(col(r, "VDATU"))?,
                        wbs_id: wbs_id.as_ref().map(|w| WbsId::new(w)),
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    });
                }

                lines.push(HanaSalesLineView {
                    posnr,
                    matnr: matnr.clone(),
                    description: makt_by_matnr
                        .get(&matnr)
                        .cloned()
                        .unwrap_or_else(|| matnr.clone()),
                    werks,
                    ordered_qty,
                    shipped_qty,
                    open_qty,
                    uom: uom_resolver.resolve(col(lr, "VRKME")).code().to_string(),
                    net_value,
                    pstyv: col(lr, "PSTYV").to_string(),
                    abgru,
                    is_rejected,
                    delivery_block_lifsk: opt_col(lr, "LIFSK"),
                    cuobj,
                    zz_tag_no: opt_col(lr, "ZZ_TAG_NO"),
                    schedule_lines,
                    pricing_conditions,
                    pricing_net_total,
                    vprs_cost,
                    contribution_margin_amount: margin_amt,
                    contribution_margin_pct: margin_pct,
                    variant_characteristics,
                    invoiced_qty,
                    wbs_id,
                    billing_plan_fplnr,
                });
            }
        }

        // O(V + E) BFS over VBFA adjacency list starting from contract or this order
        let mut connected_docs: BTreeSet<String> = BTreeSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        connected_docs.insert(vbeln.clone());
        queue.push_back(vbeln.clone());
        if let Some(vgbel) = opt_col(r, "VGBEL")
            && connected_docs.insert(vgbel.clone())
        {
            queue.push_back(vgbel);
        }
        let mut edge_indices: BTreeSet<usize> = BTreeSet::new();
        while let Some(doc) = queue.pop_front() {
            if let Some(out_edges) = vbfa_out_adj.get(&doc) {
                for &edge_idx in out_edges {
                    edge_indices.insert(edge_idx);
                    let next_doc = &all_vbfa_edges[edge_idx].subsequent_doc;
                    if connected_docs.insert(next_doc.clone()) {
                        queue.push_back(next_doc.clone());
                    }
                }
            }
        }
        let document_flow: Vec<HanaDocFlowEdge> = edge_indices
            .into_iter()
            .map(|idx| all_vbfa_edges[idx].clone())
            .collect();

        let order_date = parse_sap_opt_date(col(r, "AUDAT"))?;
        let req_date = parse_sap_opt_date(col(r, "VDATU"))?;
        let func_ccy = topology.currency_for_company(&co);
        let fx_rate_to_func = if waerk == func_ccy {
            Decimal::ONE
        } else {
            fx_table
                .rate(waerk, func_ccy, order_date.unwrap_or(opts.as_of_date))
                .unwrap_or(Decimal::ONE)
        };

        if !is_return && !is_credit_memo && !is_contract && !master_lines.is_empty() {
            *so_net_by_ccy
                .entry(waerk.as_str().to_string())
                .or_insert(Decimal::ZERO) += active_backlog_total;
            let any_shipped = master_lines.iter().any(|l| l.qty_shipped > Decimal::ZERO);
            let master_so = SalesOrderRecord {
                id: vbeln.clone(),
                company: co.clone(),
                plant_id: PlantId::new(&first_plant),
                customer_id: CustomerId::new(&kunnr),
                customer_po: customer_po.clone(),
                order_date: order_date.unwrap_or(opts.as_of_date),
                requested_date: req_date,
                currency: waerk,
                payment_terms_days: 30,
                bill_to: None,
                ship_to: None,
                status: if any_shipped {
                    MasterSalesOrderStatus::PartiallyShipped
                } else {
                    MasterSalesOrderStatus::Confirmed
                },
                lines: master_lines.clone(),
                delivery_block: None,
                billing_block: None,
                credit_status: None,
                partners: None,
                notes: Vec::new(),
            };
            let canonical_so_lines: Vec<SalesOrderLine> = master_lines
                .iter()
                .zip(lines.iter().filter(|lv| !lv.is_rejected))
                .map(|(l, lv)| SalesOrderLine {
                    line_no: l.line_no,
                    part_id: l.item_id.clone(),
                    description: l.description.clone(),
                    ordered_qty: l.qty_ordered,
                    allocated_qty: Decimal::ZERO,
                    shipped_qty: l.qty_shipped,
                    invoiced_qty: lv.invoiced_qty,
                    unit: l.unit,
                    list_unit_price: l.unit_price,
                    discount_pct: Decimal::ZERO,
                    net_unit_price: l.unit_price,
                    line_total: (l.unit_price * l.qty_ordered).round_dp(waerk.minor_units()),
                    commodity_code: None,
                    wbs_id: l.wbs_id.clone(),
                    source_plant: Some(PlantId::new(&first_plant)),
                    fulfillment_path: None,
                    promised_date: l.requested_date,
                })
                .collect();
            let canonical_so = SalesOrder {
                id: vbeln.clone(),
                company: co.clone(),
                plant: PlantId::new(&first_plant),
                customer_id: CustomerId::new(&kunnr),
                quote_id: None,
                customer_po: customer_po.clone(),
                currency: waerk,
                functional_currency: func_ccy,
                fx_rate_to_functional: fx_rate_to_func,
                order_date: order_date.unwrap_or(opts.as_of_date),
                requested_delivery_date: req_date.unwrap_or(opts.as_of_date),
                promised_delivery_date: req_date,
                status: if any_shipped {
                    CanonicalSalesOrderStatus::PartiallyShipped
                } else {
                    CanonicalSalesOrderStatus::Created
                },
                lines: canonical_so_lines,
                subtotal: active_backlog_total,
                shipments: Vec::new(),
                invoice_ids: Vec::new(),
                partner_company: None,
                created_by: HANA_ACTOR.to_string(),
                created_at: date_to_utc(order_date.unwrap_or(opts.as_of_date)),
            };
            let mut ev_payload = serde_json::to_value(&canonical_so)?;
            if let Some(obj) = ev_payload.as_object_mut() {
                obj.insert(
                    "total_amount".to_string(),
                    serde_json::Value::String(active_backlog_total.to_string()),
                );
                obj.insert(
                    "credit_blocked".to_string(),
                    serde_json::Value::Bool(credit_blocked),
                );
            }
            let mut env = EventEnvelope::new(
                co.clone(),
                Some(PlantId::new(&first_plant)),
                HANA_ACTOR,
                HANA_WRITER,
                "so",
                &vbeln,
                "so.created",
                ev_payload,
            )
            .with_occurred_at(date_to_utc(order_date.unwrap_or(opts.as_of_date)))
            .with_correlation(&run_id);
            env.id = deterministic_hana_event_id(
                &opts.sandbox_id,
                &opts.mandt,
                co.as_str(),
                "VBAK",
                &vbeln,
                "so.created",
            );
            so_events.push(env);
            master_sales_orders.push(master_so);
        }

        sd_orders.push(HanaSalesOrderView {
            vbeln,
            auart,
            is_return,
            is_credit_memo,
            is_contract,
            vkorg,
            company_code: co.as_str().to_string(),
            sold_to_kunnr: kunnr,
            sold_to_name,
            currency: waerk,
            order_date,
            requested_delivery_date: req_date,
            knumv,
            reference_doc_vgbel: opt_col(r, "VGBEL"),
            customer_po,
            incoterms,
            payment_terms,
            zz_end_use_project: opt_col(r, "ZZ_END_USE_PROJECT"),
            credit_status_cmgst: cmgst,
            credit_blocked,
            credit_limit,
            credit_exposure,
            credit_over_limit,
            delivery_block_lifsk: opt_col(r, "LIFSK"),
            billing_block_faksk: opt_col(r, "FAKSK"),
            active_backlog_total,
            disputed_amount,
            restocking_deduction,
            partners,
            lines,
            document_flow,
        });
    }

    // 10. Procurement: EKKO, EKPO (LOEKZ/ELIKZ!), EKET (previously phantom!), EKBE (WRBTR vs DMBTR!)
    let mut ekbe_by_po_line: BTreeMap<(String, String), Vec<&HanaRow>> = BTreeMap::new();
    for r in get_rows("EKBE") {
        ekbe_by_po_line
            .entry((col(r, "EBELN").to_string(), col(r, "EBELP").to_string()))
            .or_default()
            .push(r);
    }
    let mut eket_by_po_line: BTreeMap<(String, String), Vec<HanaPoScheduleLine>> = BTreeMap::new();
    for r in get_rows("EKET") {
        let ebeln = col(r, "EBELN").to_string();
        let ebelp = col(r, "EBELP").to_string();
        if ebeln.is_empty() {
            continue;
        }
        let menge = parse_sap_decimal(col(r, "MENGE")).unwrap_or(Decimal::ZERO);
        let wemng = parse_sap_decimal(col(r, "WEMNG")).unwrap_or(Decimal::ZERO);
        eket_by_po_line
            .entry((ebeln, ebelp))
            .or_default()
            .push(HanaPoScheduleLine {
                etenr: col(r, "ETENR").to_string(),
                delivery_date: parse_sap_opt_date(col(r, "EINDT")).ok().flatten(),
                scheduled_qty: menge,
                received_qty: wemng,
                open_qty: (menge - wemng).max(Decimal::ZERO),
            });
    }
    let mut ekpo_by_ebeln: BTreeMap<String, Vec<&HanaRow>> = BTreeMap::new();
    let mut po_line_lookup: BTreeMap<(String, String), (Decimal, Decimal)> = BTreeMap::new();
    for r in get_rows("EKPO") {
        ekpo_by_ebeln
            .entry(col(r, "EBELN").to_string())
            .or_default()
            .push(r);
    }

    let mut purchase_orders: Vec<HanaPurchaseOrderView> = Vec::new();
    let mut master_purchase_orders: Vec<PurchaseOrderRecord> = Vec::new();
    let mut po_events: Vec<EventEnvelope> = Vec::new();
    let mut po_net_by_ccy: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut jpy_po_sample_total: Option<String> = None;

    for r in get_rows("EKKO") {
        let ebeln = col(r, "EBELN").to_string();
        if ebeln.is_empty() {
            continue;
        }
        let hdr_deleted = col(r, "LOEKZ").eq_ignore_ascii_case("L")
            || col(r, "LOEKZ").eq_ignore_ascii_case("X");
        if hdr_deleted {
            continue;
        }
        let bukrs = col(r, "BUKRS").to_string();
        let co = CompanyCode::new(&bukrs);
        let co_ccy = topology.currency_for_company(&co);
        let bsart = col(r, "BSART").to_ascii_uppercase();
        let is_sto = bsart == "UB" || bsart == "NB2";
        let lifnr = col(r, "LIFNR").to_string();
        let vendor_name = lfa1_by_lifnr
            .get(&lifnr)
            .and_then(|lr| opt_col(lr, "NAME1"))
            .unwrap_or_else(|| lifnr.clone());
        let waers = Currency::new(col(r, "WAERS")).unwrap_or(co_ccy);
        let bedat = parse_sap_opt_date(col(r, "BEDAT"))?;

        let mut lines = Vec::new();
        let mut master_lines = Vec::new();
        let mut first_plant = topology
            .plants
            .values()
            .find(|p| p.company_code == co)
            .map(|p| p.plant_id.as_str().to_string())
            .unwrap_or_else(|| default_plant.clone());
        let mut any_subcon = false;
        let mut vendor_eord_blocked = false;
        let mut po_total = Decimal::ZERO;
        let mut scaling_note: Option<String> = None;
        let mut earliest_delivery: Option<NaiveDate> = None;

        if let Some(l_rows) = ekpo_by_ebeln.get(&ebeln) {
            for (idx, lr) in l_rows.iter().enumerate() {
                let loekz = col(lr, "LOEKZ").eq_ignore_ascii_case("L")
                    || col(lr, "LOEKZ").eq_ignore_ascii_case("X");
                if loekz {
                    continue;
                }
                let ebelp = col(lr, "EBELP").to_string();
                let matnr = strip_alpha_zeros(col(lr, "MATNR"));
                let werks = col(lr, "WERKS").to_string();
                if idx == 0 && !werks.is_empty() {
                    first_plant = werks.clone();
                }
                if blocked_eord_vendors.contains(&(matnr.clone(), werks.clone(), lifnr.clone())) {
                    vendor_eord_blocked = true;
                }
                let pstyp = col(lr, "PSTYP").to_string();
                let is_subcontract = pstyp == "3";
                if is_subcontract {
                    any_subcon = true;
                }
                let elikz = col(lr, "ELIKZ").eq_ignore_ascii_case("X");
                let erekz = col(lr, "EREKZ").eq_ignore_ascii_case("X");
                let knttp = col(lr, "KNTTP").to_string();

                let ordered_qty = parse_sap_decimal(col(lr, "MENGE"))?;
                let peinh = parse_sap_decimal(col(lr, "PEINH")).unwrap_or(Decimal::ONE);
                let scaled_netpr = tcurx.scale_str(col(lr, "NETPR"), waers)?;
                if scaling_note.is_none() {
                    scaling_note = scaled_netpr.scaling_note.clone();
                }
                let unit_price_norm = normalize_price_per_unit(scaled_netpr.scaled_amount, peinh)?;
                let line_total = (ordered_qty * unit_price_norm).round_dp(waers.minor_units());
                po_total += line_total;

                let schedule_lines = eket_by_po_line
                    .get(&(ebeln.clone(), ebelp.clone()))
                    .cloned()
                    .unwrap_or_default();
                for sl in &schedule_lines {
                    if sl.open_qty > Decimal::ZERO
                        && let Some(dt) = sl.delivery_date
                    {
                        earliest_delivery = Some(match earliest_delivery {
                            Some(cur) => cur.min(dt),
                            None => dt,
                        });
                    }
                }
                if earliest_delivery.is_none() {
                    for sl in &schedule_lines {
                        if let Some(dt) = sl.delivery_date {
                            earliest_delivery = Some(match earliest_delivery {
                                Some(cur) => cur.min(dt),
                                None => dt,
                            });
                        }
                    }
                }

                let mut ekbe_history = Vec::new();
                let mut received_net = Decimal::ZERO;
                let mut received_val_net = Decimal::ZERO;
                let mut invoiced_qty = Decimal::ZERO;
                let mut invoiced_val = Decimal::ZERO;
                if let Some(h_rows) = ekbe_by_po_line.get(&(ebeln.clone(), ebelp.clone())) {
                    for hr in h_rows {
                        let vgabe = col(hr, "VGABE").to_string();
                        let bwart = col(hr, "BWART").to_string();
                        let shkzg = col(hr, "SHKZG").to_ascii_uppercase();
                        let qty = parse_sap_decimal(col(hr, "MENGE"))?;
                        let post_dt = parse_sap_opt_date(col(hr, "BUDAT"))?;
                        let doc_ccy = Currency::new(col(hr, "WAERS")).unwrap_or(waers);
                        // CRITICAL FIX: Prefer WRBTR (PO document currency) over DMBTR (company
                        // local currency) so NOK local amounts are NEVER tagged as USD!
                        let wrbtr_opt = opt_col(hr, "WRBTR");
                        let dmbtr_opt = opt_col(hr, "DMBTR");
                        let (amt_doc_ccy, local_ccy_opt, local_amt_opt) = if let Some(w_raw) = wrbtr_opt {
                            let w_scaled = tcurx.scale_str(&w_raw, doc_ccy)?.scaled_amount;
                            let l_scaled = dmbtr_opt
                                .as_deref()
                                .and_then(|d| tcurx.scale_str(d, co_ccy).ok())
                                .map(|s| s.scaled_amount);
                            (w_scaled, l_scaled.map(|_| co_ccy), l_scaled)
                        } else if let Some(d_raw) = dmbtr_opt {
                            // Legacy BKQ fixture only supplies DMBTR (already in EKBE.WAERS!)
                            let d_scaled = tcurx.scale_str(&d_raw, doc_ccy)?.scaled_amount;
                            (d_scaled, Some(co_ccy), Some(d_scaled))
                        } else {
                            (Decimal::ZERO, None, None)
                        };
                        let is_credit = shkzg == "H" || bwart == "122" || bwart == "102";
                        let signed_qty = if is_credit { -qty.abs() } else { qty.abs() };
                        let signed_amt = if is_credit {
                            -amt_doc_ccy.abs()
                        } else {
                            amt_doc_ccy.abs()
                        };
                        let signed_local = local_amt_opt.map(|la| if is_credit { -la.abs() } else { la.abs() });
                        // Normalize to PO currency for GR/IR value tie-out if currencies differ
                        let signed_amt_in_po_ccy = if doc_ccy == waers {
                            signed_amt
                        } else {
                            fx_table
                                .rate(doc_ccy, waers, post_dt.unwrap_or(opts.as_of_date))
                                .map(|rate| (signed_amt * rate).round_dp(waers.minor_units()))
                                .unwrap_or(signed_amt)
                        };
                        if vgabe == "1" {
                            received_net += signed_qty;
                            received_val_net += signed_amt_in_po_ccy;
                        } else if vgabe == "2" {
                            invoiced_qty += signed_qty;
                            invoiced_val += signed_amt_in_po_ccy;
                        }
                        ekbe_history.push(HanaEkbeEvent {
                            vgabe,
                            bwart,
                            belnr: col(hr, "BELNR").to_string(),
                            shkzg,
                            qty: signed_qty,
                            amount_scaled: signed_amt,
                            currency: doc_ccy,
                            posting_date: post_dt,
                            local_currency: local_ccy_opt,
                            local_amount_scaled: signed_local,
                        });
                    }
                }
                let open_gr_qty = if elikz {
                    Decimal::ZERO
                } else {
                    (ordered_qty - received_net).max(Decimal::ZERO)
                };
                let gr_ir_imbalance_qty = invoiced_qty - received_net;
                let gr_ir_imbalance_value = invoiced_val - received_val_net;
                po_line_lookup.insert((ebeln.clone(), ebelp.clone()), (unit_price_norm, received_net));

                let u = uom_resolver.resolve(col(lr, "MEINS"));
                let line_no = ebelp
                    .trim_start_matches('0')
                    .parse::<u32>()
                    .unwrap_or(((idx + 1) * 10) as u32);
                master_lines.push(PoLineRecord {
                    line_no,
                    item_id: PartId::new(&matnr),
                    description: makt_by_matnr
                        .get(&matnr)
                        .cloned()
                        .unwrap_or_else(|| matnr.clone()),
                    unit_cost: unit_price_norm,
                    unit: u,
                    qty_ordered: ordered_qty,
                    qty_received: received_net,
                    require_mtr_cert: false,
                    item_category: "stock".to_string(),
                    expense_account: None,
                    cost_center: None,
                    vendor_promise_date: None,
                    work_order_id: None,
                    wbs_id: None,
                    required_date: None,
                    vendor_confirmed_date: None,
                });

                lines.push(HanaPoLineView {
                    ebelp,
                    matnr,
                    werks,
                    pstyp,
                    is_subcontract,
                    ordered_qty,
                    uom: u.code().to_string(),
                    peinh,
                    netpr_scaled: scaled_netpr.scaled_amount,
                    unit_price_normalized: unit_price_norm,
                    line_total,
                    received_qty_net: received_net,
                    open_gr_qty,
                    invoiced_qty,
                    gr_ir_imbalance_qty,
                    gr_ir_imbalance_value,
                    ekbe_history,
                    schedule_lines,
                    elikz_delivery_completed: elikz,
                    erekz_final_invoice: erekz,
                    loekz_deleted: false,
                    knttp,
                });
            }
        }

        if lines.is_empty() {
            continue;
        }

        if ebeln == "4500088104" {
            jpy_po_sample_total = Some(po_total.to_string());
        }
        *po_net_by_ccy
            .entry(waers.as_str().to_string())
            .or_insert(Decimal::ZERO) += po_total;

        let all_closed = lines.iter().all(|l| l.open_gr_qty <= Decimal::ZERO);
        let any_received = master_lines.iter().any(|l| l.qty_received > Decimal::ZERO);
        let po_status = if all_closed && any_received {
            PurchaseOrderStatus::Received
        } else if any_received {
            PurchaseOrderStatus::PartiallyReceived
        } else {
            PurchaseOrderStatus::Issued
        };
        let master_po = PurchaseOrderRecord {
            id: ebeln.clone(),
            company: co.clone(),
            plant_id: PlantId::new(&first_plant),
            vendor_id: VendorId::new(&lifnr),
            order_date: bedat.unwrap_or(opts.as_of_date),
            expected_date: earliest_delivery,
            currency: waers,
            is_subcontract: any_subcon,
            parent_wo_id: None,
            status: po_status,
            lines: master_lines.clone(),
            landed_cost_charges: Vec::new(),
            required_date: None,
            vendor_confirmed_date: None,
            vendor_ack_status: None,
            carrier: None,
            tracking_number: None,
            expedite_notes: Vec::new(),
        };
        let mut po_ev = EventEnvelope::new(
            co.clone(),
            Some(PlantId::new(&first_plant)),
            HANA_ACTOR,
            HANA_WRITER,
            "po",
            &ebeln,
            "books.po_created",
            json!({
                "id": ebeln,
                "po_id": ebeln,
                "company": co.as_str(),
                "plant": first_plant,
                "vendor_id": lifnr,
                "currency": waers.as_str(),
                "date": bedat.unwrap_or(opts.as_of_date).to_string(),
                "expected_date": earliest_delivery.map(|d| d.to_string()),
                "total_amount": po_total.to_string(),
                "status": po_status.as_str(),
                "is_subcontract": any_subcon,
                "lines": master_lines,
            }),
        )
        .with_occurred_at(date_to_utc(bedat.unwrap_or(opts.as_of_date)))
        .with_correlation(&run_id);
        po_ev.id = deterministic_hana_event_id(
            &opts.sandbox_id,
            &opts.mandt,
            co.as_str(),
            "EKKO",
            &ebeln,
            "books.po_created",
        );
        po_events.push(po_ev);
        master_purchase_orders.push(master_po);

        purchase_orders.push(HanaPurchaseOrderView {
            ebeln,
            company_code: bukrs,
            vendor_id: lifnr,
            vendor_name,
            currency: waers,
            doc_date: bedat,
            vendor_eord_blocked,
            scaling_note,
            lines,
            bsart,
            is_sto,
            earliest_delivery_date: earliest_delivery,
        });
    }

    // Index RESB subcontract component reservations by PO so 541 movements stay PO/material-scoped
    let mut subcon_resb_components_by_po: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for r in get_rows("RESB") {
        if col(r, "XLOEK").eq_ignore_ascii_case("X") {
            continue;
        }
        let ebeln_r = col(r, "EBELN");
        let matnr_r = strip_alpha_zeros(col(r, "MATNR"));
        if !ebeln_r.is_empty() && !matnr_r.is_empty() {
            subcon_resb_components_by_po
                .entry(ebeln_r.to_string())
                .or_default()
                .insert(matnr_r);
        }
    }

    // 11. Finance: BKPF (previously phantom!), ACDOCA Dual-Ledger (0L & 2L + V3 FYV + KSL fix +
    //     BSTAT='C' carryforward!), MIRO RBKP/RSEG, Dual-Book ANLA/ANLB/ANLC/ANLZ/T093, ML CKMLHD/CKMLCR
    let mut bkpf_by_key: BTreeMap<(String, String, i32), (Option<NaiveDate>, Option<String>, Option<String>, String)> =
        BTreeMap::new();
    for r in get_rows("BKPF") {
        let bukrs = col(r, "BUKRS").to_string();
        let belnr = col(r, "BELNR").to_string();
        let gjahr = col(r, "GJAHR").parse::<i32>().unwrap_or(opts.as_of_date.year());
        if bukrs.is_empty() || belnr.is_empty() {
            continue;
        }
        let bldat = parse_sap_opt_date(col(r, "BLDAT")).ok().flatten();
        let xblnr = opt_col(r, "XBLNR");
        let stblg = opt_col(r, "STBLG");
        let bstat = col(r, "BSTAT").to_ascii_uppercase();
        bkpf_by_key.insert((bukrs, belnr, gjahr), (bldat, xblnr, stblg, bstat));
    }

    let mut acdoca_views: Vec<HanaAcdocaLineView> = Vec::new();
    let mut acdoca_grouped: BTreeMap<(String, String, i32, String), Vec<HanaAcdocaLineView>> =
        BTreeMap::new();
    let mut gl_1315_balance_by_co: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut jpy_ap_invoice_total: Option<String> = None;

    for r in get_rows("ACDOCA") {
        let rldnr = opt_col(r, "RLDNR").unwrap_or_else(|| "0L".to_string());
        let rbukrs = col(r, "RBUKRS").to_string();
        let belnr = col(r, "BELNR").to_string();
        let docln = col(r, "DOCLN").to_string();
        if rbukrs.is_empty() || belnr.is_empty() {
            continue;
        }
        let co = CompanyCode::new(&rbukrs);
        let budat = parse_sap_opt_date(col(r, "BUDAT"))?.unwrap_or(opts.as_of_date);
        let gjahr = col(r, "GJAHR").parse::<i32>().unwrap_or_else(|_| {
            topology
                .resolve_fiscal_period(&rbukrs, budat, None, None)
                .year
        });
        let raw_poper = opt_col(r, "POPER").and_then(|s| {
            let trimmed = s.trim();
            if trimmed.chars().all(|c| c == '0') && !trimmed.is_empty() {
                Some(0u8)
            } else {
                trimmed.trim_start_matches('0').parse::<u8>().ok()
            }
        });
        let resolved_fp = topology.resolve_fiscal_period(&rbukrs, budat, Some(gjahr), raw_poper);
        let poper = resolved_fp.period;

        let bkpf_meta = bkpf_by_key.get(&(rbukrs.clone(), belnr.clone(), gjahr));
        let bstat = opt_col(r, "BSTAT")
            .map(|s| s.to_ascii_uppercase())
            .or_else(|| bkpf_meta.map(|m| m.3.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let is_carryforward = bstat == "C" || raw_poper == Some(0);

        let racct_raw = col(r, "RACCT").to_string();
        let racct = strip_alpha_zeros(&racct_raw);
        let rhcur = Currency::new(col(r, "RHCUR")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let rwcur = Currency::new(
            opt_col_any(r, &["RWCUR", "RTCUR"])
                .as_deref()
                .unwrap_or(rhcur.as_str()),
        )
        .unwrap_or(rhcur);
        let rkcur = Currency::new(col(r, "RKCUR")).unwrap_or(topology.group_currency);

        let wsl_raw = opt_col_any(r, &["WSL", "TSL"]).unwrap_or_else(|| col(r, "HSL").to_string());
        let wsl_scaled = tcurx.scale_str(&wsl_raw, rwcur)?;
        let hsl_scaled = tcurx.scale_str(col(r, "HSL"), rhcur)?;
        // CRITICAL FIX: Eliminate double TCURX scaling on FX-derived fallback KSL!
        let ksl_amount = if let Some(ksl_raw) = opt_col(r, "KSL") {
            tcurx.scale_str(&ksl_raw, rkcur)?.scaled_amount
        } else if rhcur == rkcur {
            hsl_scaled.scaled_amount
        } else {
            fx_table
                .rate(rhcur, rkcur, budat)
                .map(|rate| (hsl_scaled.scaled_amount * rate).round_dp(rkcur.minor_units()))
                .unwrap_or(Decimal::ZERO)
        };

        let scaling_note = hsl_scaled
            .scaling_note
            .clone()
            .or_else(|| wsl_scaled.scaling_note.clone());

        if rldnr == "0L" && racct == accounts::INVENTORY_AT_SUBCONTRACTOR {
            *gl_1315_balance_by_co
                .entry(rbukrs.clone())
                .or_insert(Decimal::ZERO) += hsl_scaled.scaled_amount;
        }
        if belnr == "1900004891" && racct == "2100" && rldnr == "0L" {
            jpy_ap_invoice_total = Some(hsl_scaled.scaled_amount.abs().to_string());
        }

        let line_view = HanaAcdocaLineView {
            rldnr: rldnr.clone(),
            rbukrs: rbukrs.clone(),
            gjahr: resolved_fp.year,
            belnr: belnr.clone(),
            docln,
            racct_raw,
            racct,
            budat,
            blart: col(r, "BLART").to_string(),
            ktosl: col(r, "KTOSL").to_string(),
            rwcur,
            wsl: wsl_scaled.scaled_amount,
            rhcur,
            hsl: hsl_scaled.scaled_amount,
            rkcur,
            ksl: ksl_amount,
            rassc: opt_col_any(r, &["RASSC", "VBUND"]),
            rcntr: opt_col(r, "RCNTR"),
            prctr: opt_col(r, "PRCTR"),
            segment: opt_col(r, "SEGMENT"),
            ps_posid: opt_col(r, "PS_POSID"),
            augbl: opt_col(r, "AUGBL"),
            augdt: parse_sap_opt_date(col(r, "AUGDT"))?,
            rebzg: opt_col(r, "REBZG"),
            ebeln: opt_col(r, "EBELN"),
            ebelp: opt_col(r, "EBELP"),
            lifnr: opt_col(r, "LIFNR"),
            kunnr: opt_col(r, "KUNNR"),
            zz_product_line: opt_col(r, "ZZ_PRODUCT_LINE"),
            scaling_note,
            sgtxt: col(r, "SGTXT").to_string(),
            poper,
            bstat,
            is_carryforward,
            koart: col(r, "KOART").to_string(),
            mwskz: opt_col(r, "MWSKZ"),
            document_date: bkpf_meta.and_then(|m| m.0),
            xblnr: bkpf_meta.and_then(|m| m.1.clone()),
            reversal_doc: bkpf_meta.and_then(|m| m.2.clone()),
        };
        acdoca_grouped
            .entry((rldnr, rbukrs, resolved_fp.year, belnr))
            .or_default()
            .push(line_view.clone());
        acdoca_views.push(line_view);
    }

    // Subcontract 541/543 reconciliation over MATDOC (PO/material-scoped + real GL 1315 tie-out!)
    let mut subcontract_reconciliations: Vec<HanaSubconReconciliation> = Vec::new();
    for po in &purchase_orders {
        let po_resb_mats = subcon_resb_components_by_po.get(&po.ebeln);
        for line in &po.lines {
            if !line.is_subcontract {
                continue;
            }
            let mut issued_541 = Decimal::ZERO;
            let mut consumed_543 = Decimal::ZERO;
            let mut finished_101 = Decimal::ZERO;
            let mut comp_matnr = String::new();
            for mr in get_rows("MATDOC") {
                if col(mr, "CANCELLED").eq_ignore_ascii_case("X") {
                    continue;
                }
                let bwart = col(mr, "BWART");
                let ebeln_m = col(mr, "EBELN");
                let lifnr_m = col(mr, "LIFNR");
                let matnr_m = strip_alpha_zeros(col(mr, "MATNR"));
                let qty = parse_sap_decimal(col(mr, "MENGE")).unwrap_or(Decimal::ZERO).abs();
                if bwart == "541" {
                    let matches_po = ebeln_m == po.ebeln;
                    let matches_vendor_component = ebeln_m.is_empty()
                        && lifnr_m == po.vendor_id
                        && po_resb_mats.is_some_and(|set| set.contains(&matnr_m));
                    if matches_po || matches_vendor_component {
                        issued_541 += qty;
                        if comp_matnr.is_empty() {
                            comp_matnr = matnr_m;
                        }
                    }
                } else if bwart == "543" && ebeln_m == po.ebeln {
                    consumed_543 += qty;
                    if comp_matnr.is_empty() {
                        comp_matnr = matnr_m;
                    }
                } else if bwart == "101" && ebeln_m == po.ebeln {
                    finished_101 += qty;
                }
            }
            let scrap_variance = (consumed_543 - finished_101).max(Decimal::ZERO);
            let remaining_po_mslb = issued_541 - consumed_543;
            let total_vendor_mslb = total_mslb_by_vendor_mat
                .get(&(po.vendor_id.clone(), comp_matnr.clone()))
                .copied()
                .unwrap_or(remaining_po_mslb);
            let gl_1315_delta = match (
                gl_1315_balance_by_co.get(&po.company_code),
                total_mslb_value_by_co.get(&po.company_code),
            ) {
                (Some(&gl_bal), Some(&mslb_val)) => (mslb_val - gl_bal).normalize(),
                _ => Decimal::ZERO,
            };
            subcontract_reconciliations.push(HanaSubconReconciliation {
                po_number: po.ebeln.clone(),
                company_code: po.company_code.clone(),
                plant: line.werks.clone(),
                vendor_id: po.vendor_id.clone(),
                finished_matnr: line.matnr.clone(),
                component_matnr: comp_matnr,
                issued_541_qty: issued_541,
                consumed_543_qty: consumed_543,
                finished_101_qty: finished_101,
                scrap_variance_qty: scrap_variance,
                remaining_po_mslb_qty: remaining_po_mslb,
                total_vendor_mslb_qty: total_vendor_mslb,
                gl_1315_delta,
            });
        }
    }

    let mut journal_events: Vec<EventEnvelope> = Vec::new();
    let mut journal_entries_0l = 0usize;
    let mut journal_entries_2l = 0usize;
    let mut ledger_checksums: BTreeMap<String, LedgerChecksum> = BTreeMap::new();
    let mut carryforward_or_stat_skipped = 0usize;

    for ((rldnr, rbukrs, gjahr, belnr), lines) in &acdoca_grouped {
        let co = CompanyCode::new(rbukrs);
        let posting_date = lines.first().map(|l| l.budat).unwrap_or(opts.as_of_date);
        let doc_date = lines
            .first()
            .and_then(|l| l.document_date)
            .unwrap_or(posting_date);
        let period_num = lines.first().map(|l| l.poper).unwrap_or(posting_date.month() as u8);
        let fiscal_period = topology.resolve_fiscal_period(rbukrs, posting_date, Some(*gjahr), Some(period_num));
        let func_ccy = lines
            .first()
            .map(|l| l.rhcur)
            .unwrap_or_else(|| topology.currency_for_company(&co));
        let is_stat_or_cf = lines.iter().any(|l| {
            l.is_carryforward || matches!(l.bstat.as_str(), "C" | "S" | "M" | "U")
        });

        let mut wsl_by_ccy: BTreeMap<Currency, Decimal> = BTreeMap::new();
        let mut same_ccy_mismatch = false;
        for l in lines {
            if l.rwcur == l.rhcur && l.wsl != l.hsl {
                same_ccy_mismatch = true;
            }
            *wsl_by_ccy.entry(l.rwcur).or_insert(Decimal::ZERO) += l.wsl;
        }
        let use_tx_ccy = !same_ccy_mismatch && wsl_by_ccy.values().all(|v| v.is_zero());

        let mut je_lines = Vec::with_capacity(lines.len());
        let mut doc_debit = Decimal::ZERO;
        let mut doc_credit = Decimal::ZERO;
        for l in lines {
            let (tx_ccy, debit, credit) = if use_tx_ccy {
                if l.wsl >= Decimal::ZERO {
                    (l.rwcur, l.wsl, Decimal::ZERO)
                } else {
                    (l.rwcur, Decimal::ZERO, -l.wsl)
                }
            } else if l.hsl >= Decimal::ZERO {
                (l.rhcur, l.hsl, Decimal::ZERO)
            } else {
                (l.rhcur, Decimal::ZERO, -l.hsl)
            };
            let (f_debit, f_credit) = if l.hsl >= Decimal::ZERO {
                (l.hsl, Decimal::ZERO)
            } else {
                (Decimal::ZERO, -l.hsl)
            };
            let (g_debit, g_credit) = if l.ksl >= Decimal::ZERO {
                (Some(l.ksl), Some(Decimal::ZERO))
            } else {
                (Some(Decimal::ZERO), Some(-l.ksl))
            };
            doc_debit += f_debit;
            doc_credit += f_credit;

            let mut dims = DimensionTags::new()
                .with_ledger(rldnr.clone())
                .with_group_currency(l.rkcur);
            if let Some(gd) = g_debit {
                dims = dims.with_group_debit(gd);
            }
            if let Some(gc) = g_credit {
                dims = dims.with_group_credit(gc);
            }
            if let Some(ref pc) = l.prctr {
                dims = dims.with_profit_center(pc.clone());
            }
            if let Some(ref seg) = l.segment {
                dims = dims.with_segment(seg.clone());
            }
            if !l.blart.is_empty() {
                dims = dims.with_doc_type(l.blart.clone());
            }
            if !l.ktosl.is_empty() {
                dims = dims.with_tx_key(l.ktosl.clone());
            }
            if let Some(ref augbl) = l.augbl {
                dims = dims.with_clearing_doc(augbl.clone());
            }
            if let Some(augdt) = l.augdt {
                dims = dims.with_clearing_date(augdt);
            }
            if let Some(ref rebzg) = l.rebzg {
                dims = dims.with_residual_ref(rebzg.clone());
            }
            if let Some(ref ebeln) = l.ebeln {
                dims = dims.with_po_ref(ebeln.clone(), l.ebelp.clone());
            }
            if let Some(ref pl) = l.zz_product_line {
                dims = dims.with_custom("ZZ_PRODUCT_LINE", pl.clone());
            }
            if let Some(ref lifnr) = l.lifnr {
                dims = dims.with_custom("LIFNR", lifnr.clone());
            }
            if let Some(ref kunnr) = l.kunnr {
                dims = dims.with_custom("KUNNR", kunnr.clone());
            }
            if let Some(ref mwskz) = l.mwskz {
                dims = dims.with_custom("MWSKZ", mwskz.clone());
            }
            if let Some(ref xblnr) = l.xblnr {
                dims = dims.with_custom("XBLNR", xblnr.clone());
            }
            if l.is_carryforward {
                dims = dims.with_custom("BSTAT", "C".to_string());
            }
            dims = dims.with_custom("DOCLN", l.docln.clone());

            je_lines.push(JournalLine {
                account: AccountCode::new(&l.racct),
                debit,
                credit,
                currency: tx_ccy,
                functional_debit: f_debit,
                functional_credit: f_credit,
                functional_currency: l.rhcur,
                cost_center: l.rcntr.as_ref().map(|c| CostCenter::new(c)),
                wbs: l.ps_posid.as_ref().map(|w| WbsId::new(w)),
                partner_company: l.rassc.as_ref().map(|p| CompanyCode::new(p)),
                part_id: None,
                lot_id: None,
                dimensions: Some(dims),
                memo: if l.sgtxt.is_empty() {
                    format!("HANA ACDOCA {rldnr}/{rbukrs}/{belnr}/{}", l.docln)
                } else {
                    l.sgtxt.clone()
                },
            });
        }

        // Single-sided SAP balance carryforward (`BSTAT='C'`, `POPER='000'`) or statistical/noted
        // lines (`BSTAT='S'|'M'|'U'`) are preserved in `HanaFinanceProjection.acdoca_lines` without
        // crashing the import on `UNBALANCED_JOURNAL`!
        if is_stat_or_cf && doc_debit != doc_credit {
            carryforward_or_stat_skipped += 1;
            continue;
        }

        let reverses_id = lines
            .first()
            .and_then(|l| l.reversal_doc.as_ref())
            .map(|stblg| format!("HANA-{rldnr}-{rbukrs}-{gjahr}-{stblg}"));

        let entry = JournalEntry {
            id: format!("HANA-{rldnr}-{rbukrs}-{gjahr}-{belnr}"),
            company: co.clone(),
            posting_date,
            document_date: doc_date,
            period: fiscal_period,
            reference: belnr.clone(),
            source_event_id: None,
            reverses_entry_id: reverses_id,
            lines: je_lines,
            posted_by: HANA_ACTOR.to_string(),
        };
        entry.validate_balanced()?;

        if rldnr == "2L" {
            journal_entries_2l += 1;
        } else {
            journal_entries_0l += 1;
        }

        let chk_key = format!("{rldnr}:{rbukrs}");
        let chk = ledger_checksums
            .entry(chk_key)
            .or_insert_with(|| LedgerChecksum {
                ledger: rldnr.clone(),
                company: rbukrs.clone(),
                currency: func_ccy.as_str().to_string(),
                doc_count: 0,
                line_count: 0,
                total_debit: Decimal::ZERO,
                total_credit: Decimal::ZERO,
                delta: Decimal::ZERO,
            });
        chk.doc_count += 1;
        chk.line_count += lines.len();
        chk.total_debit += doc_debit;
        chk.total_credit += doc_credit;
        chk.delta = chk.total_debit - chk.total_credit;

        let mut je_ev = EventEnvelope::new(
            co,
            None,
            HANA_ACTOR,
            HANA_WRITER,
            "journal",
            entry.id.clone(),
            "journal.posted",
            serde_json::to_value(&entry)?,
        )
        .with_occurred_at(date_to_utc(posting_date))
        .with_correlation(&run_id);
        je_ev.id = deterministic_hana_event_id(
            &opts.sandbox_id,
            &opts.mandt,
            rbukrs,
            "ACDOCA",
            &format!("{rldnr}/{rbukrs}/{gjahr}/{belnr}"),
            "journal.posted",
        );
        journal_events.push(je_ev);
    }

    // MIRO RBKP/RSEG blocked invoices
    let mut rseg_by_key: BTreeMap<(String, String), Vec<&HanaRow>> = BTreeMap::new();
    for r in get_rows("RSEG") {
        rseg_by_key
            .entry((col(r, "BELNR").to_string(), col(r, "GJAHR").to_string()))
            .or_default()
            .push(r);
    }
    let mut miro_invoices: Vec<HanaMiroInvoiceView> = Vec::new();
    for r in get_rows("RBKP") {
        if !col(r, "STBLG").is_empty() {
            continue;
        }
        let belnr = col(r, "BELNR").to_string();
        let gjahr_str = col(r, "GJAHR").to_string();
        let gjahr = gjahr_str.parse::<i32>().unwrap_or(opts.as_of_date.year());
        let bukrs = col(r, "BUKRS").to_string();
        let co = CompanyCode::new(&bukrs);
        let waers = Currency::new(col(r, "WAERS")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let lifnr = col(r, "LIFNR").to_string();
        let vendor_name = lfa1_by_lifnr
            .get(&lifnr)
            .and_then(|lr| opt_col(lr, "NAME1"))
            .unwrap_or_else(|| lifnr.clone());
        let gross = tcurx.scale_str(col(r, "RMWWR"), waers)?.scaled_amount;
        let mut mlines = Vec::new();
        if let Some(l_rows) = rseg_by_key.get(&(belnr.clone(), gjahr_str)) {
            for lr in l_rows {
                let ebeln = col(lr, "EBELN").to_string();
                let ebelp = col(lr, "EBELP").to_string();
                let inv_qty = parse_sap_decimal(col(lr, "MENGE"))?;
                let inv_amt = tcurx.scale_str(col(lr, "WRBTR"), waers)?.scaled_amount;
                let (po_price, gr_qty) = po_line_lookup
                    .get(&(ebeln.clone(), ebelp.clone()))
                    .copied()
                    .unwrap_or((Decimal::ZERO, Decimal::ZERO));
                let expected_po_amt = (po_price * inv_qty).round_dp(waers.minor_units());
                let price_var_amt = if po_price > Decimal::ZERO {
                    inv_amt - expected_po_amt
                } else {
                    Decimal::ZERO
                };
                let price_var_pct = if expected_po_amt > Decimal::ZERO {
                    ((price_var_amt * Decimal::from(100)) / expected_po_amt).round_dp(2)
                } else {
                    Decimal::ZERO
                };
                mlines.push(HanaMiroLineView {
                    buzei: col(lr, "BUZEI").to_string(),
                    ebeln,
                    ebelp,
                    matnr: strip_alpha_zeros(col(lr, "MATNR")),
                    invoiced_qty: inv_qty,
                    invoiced_amount: inv_amt,
                    po_unit_price: po_price,
                    gr_qty,
                    spgrp_price_block: col(lr, "SPGRP").eq_ignore_ascii_case("X"),
                    spgrm_qty_block: col(lr, "SPGRM").eq_ignore_ascii_case("X"),
                    price_variance_amount: price_var_amt,
                    price_variance_pct: price_var_pct,
                    qty_variance: inv_qty - gr_qty,
                });
            }
        }
        miro_invoices.push(HanaMiroInvoiceView {
            belnr,
            gjahr,
            bukrs,
            lifnr,
            vendor_name,
            currency: waers,
            rbstat: col(r, "RBSTAT").to_string(),
            zlspr: col(r, "ZLSPR").to_string(),
            gross_amount: gross,
            posting_date: parse_sap_opt_date(col(r, "BUDAT"))?,
            lines: mlines,
        });
    }

    // Dual-Book Fixed Assets (ANLA + ANLB + ANLC [latest GJAHR + ANSWL/NAFAP!] + ANLZ + T093!)
    let mut anlb_by_key: BTreeMap<(String, String, String, String), (Option<String>, Option<u32>)> =
        BTreeMap::new();
    for r in get_rows("ANLB") {
        let key = (
            col(r, "BUKRS").to_string(),
            col(r, "ANLN1").to_string(),
            opt_col(r, "ANLN2").unwrap_or_else(|| "0000".to_string()),
            col(r, "AFABE").to_string(),
        );
        let afasl = opt_col(r, "AFASL");
        let ndjar = opt_col(r, "NDJAR").and_then(|s| s.trim_start_matches('0').parse::<u32>().ok());
        anlb_by_key.insert(key, (afasl, ndjar));
    }
    let mut anlz_kostl_by_asset: BTreeMap<(String, String, String), String> = BTreeMap::new();
    for r in get_rows("ANLZ") {
        let key = (
            col(r, "BUKRS").to_string(),
            col(r, "ANLN1").to_string(),
            opt_col(r, "ANLN2").unwrap_or_else(|| "0000".to_string()),
        );
        let kostl = col(r, "KOSTL");
        if !kostl.is_empty() {
            anlz_kostl_by_asset.insert(key, kostl.to_string());
        }
    }
    // Select latest GJAHR per (BUKRS, ANLN1, ANLN2, AFABE)
    let mut anlc_latest: BTreeMap<(String, String, String, String), (i32, &HanaRow)> = BTreeMap::new();
    for r in get_rows("ANLC") {
        let key = (
            col(r, "BUKRS").to_string(),
            col(r, "ANLN1").to_string(),
            opt_col(r, "ANLN2").unwrap_or_else(|| "0000".to_string()),
            col(r, "AFABE").to_string(),
        );
        let yr = col(r, "GJAHR").parse::<i32>().unwrap_or(0);
        match anlc_latest.get(&key) {
            Some(&(cur_yr, _)) if cur_yr > yr => {}
            _ => {
                anlc_latest.insert(key, (yr, r));
            }
        }
    }
    let mut anlc_by_asset: BTreeMap<(String, String, String), Vec<(i32, &HanaRow)>> = BTreeMap::new();
    for ((b, a1, a2, _afabe), (yr, r)) in anlc_latest {
        anlc_by_asset.entry((b, a1, a2)).or_default().push((yr, r));
    }

    let mut fixed_assets: Vec<HanaDualBookAssetView> = Vec::new();
    let mut master_fixed_assets: Vec<FixedAssetRecord> = Vec::new();
    for r in get_rows("ANLA") {
        let bukrs = col(r, "BUKRS").to_string();
        let anln1 = col(r, "ANLN1").to_string();
        let anln2 = opt_col(r, "ANLN2").unwrap_or_else(|| "0000".to_string());
        if bukrs.is_empty() || anln1.is_empty() {
            continue;
        }
        let co = CompanyCode::new(&bukrs);
        let ccy = topology.currency_for_company(&co);
        let cap_date = parse_sap_opt_date(col(r, "AKTIV"))?;
        let deactivation_date = parse_sap_opt_date(col(r, "DEAKT"))?;
        let is_retired = deactivation_date.is_some();
        let desc = col(r, "TXT50").to_string();
        let cost_center = anlz_kostl_by_asset
            .get(&(bukrs.clone(), anln1.clone(), anln2.clone()))
            .cloned();
        let mut areas = Vec::new();
        let mut nbv_0l = Decimal::ZERO;
        let mut nbv_2l = Decimal::ZERO;
        let mut acq_0l = Decimal::ZERO;
        let mut acc_0l = Decimal::ZERO;
        if let Some(a_rows) = anlc_by_asset.get(&(bukrs.clone(), anln1.clone(), anln2.clone())) {
            for &(yr, ar) in a_rows {
                let afabe = col(ar, "AFABE").to_string();
                let kansw = tcurx.scale_str(col(ar, "KANSW"), ccy)?.scaled_amount;
                let answl = tcurx.scale_str(col(ar, "ANSWL"), ccy)?.scaled_amount;
                let acq = kansw + answl;
                let knafa = tcurx.scale_str(col(ar, "KNAFA"), ccy)?.scaled_amount;
                let nafap = tcurx.scale_str(col(ar, "NAFAP"), ccy)?.scaled_amount;
                let acc = (knafa + nafap).abs();
                let nbv = acq - acc;
                let (ledger, default_label) = topology.ledger_for_asset_area(&bukrs, &afabe);
                let (afasl, useful_life_years) = anlb_by_key
                    .get(&(bukrs.clone(), anln1.clone(), anln2.clone(), afabe.clone()))
                    .cloned()
                    .unwrap_or((None, None));
                if ledger == "2L" {
                    nbv_2l = nbv;
                } else if ledger == "0L" {
                    nbv_0l = nbv;
                    acq_0l = acq;
                    acc_0l = acc;
                }
                let method_label = opt_col(ar, "AFASL_TEXT").unwrap_or_else(|| {
                    match (&afasl, useful_life_years) {
                        (Some(k), Some(yrs)) => format!("{default_label} ({k}, {yrs} yr)"),
                        (Some(k), None) => format!("{default_label} ({k})"),
                        _ => default_label,
                    }
                });
                areas.push(HanaAssetAreaValue {
                    afabe,
                    ledger,
                    method_label,
                    acquisition_cost: acq,
                    accum_depreciation: acc,
                    net_book_value: nbv,
                    gjahr: if yr > 0 { Some(yr) } else { None },
                    afasl,
                    useful_life_years,
                });
            }
        }
        master_fixed_assets.push(FixedAssetRecord {
            id: anln1.clone(),
            company: co,
            asset_tag: anln1.clone(),
            name: desc.clone(),
            category: col(r, "ANLKL").to_string(),
            serial_no: None,
            in_service_date: cap_date.unwrap_or(opts.as_of_date),
            cost_basis: acq_0l,
            salvage_value: Decimal::ZERO,
            accumulated_depreciation: acc_0l,
            asset_account: AccountCode::new(accounts::FIXED_ASSETS),
            accum_depr_account: AccountCode::new(accounts::ACCUMULATED_DEPRECIATION),
            depr_expense_account: AccountCode::new(accounts::DEPRECIATION_EXPENSE),
            depreciation_method: DepreciationMethod::StraightLine,
            livestock_class: LivestockClass::None,
            enterprise_tag: cost_center.clone(),
            disposed_date: deactivation_date,
            disposal_proceeds: None,
            status: if is_retired {
                FixedAssetStatus::Disposed
            } else {
                FixedAssetStatus::InService
            },
        });
        fixed_assets.push(HanaDualBookAssetView {
            bukrs,
            anln1,
            anln2,
            description: desc,
            cap_date,
            asset_class: col(r, "ANLKL").to_string(),
            currency: ccy,
            areas,
            book_tax_basis_delta: (nbv_0l - nbv_2l).abs(),
            is_retired,
            deactivation_date,
            cost_center,
        });
    }

    // Material Ledger (CKMLHD + CKMLCR — preserving CURTP 10/30/31!)
    let mut ckmlhd_by_kalnr: BTreeMap<String, (String, String)> = BTreeMap::new();
    for r in get_rows("CKMLHD") {
        let kalnr = col(r, "KALNR").to_string();
        if !kalnr.is_empty() {
            ckmlhd_by_kalnr.insert(
                kalnr,
                (strip_alpha_zeros(col(r, "MATNR")), col(r, "BWKEY").to_string()),
            );
        }
    }
    let mut material_ledger: Vec<HanaMaterialLedgerView> = Vec::new();
    for r in get_rows("CKMLCR") {
        let kalnr = col(r, "KALNR").to_string();
        let Some((matnr, bwkey)) = ckmlhd_by_kalnr.get(&kalnr) else {
            continue;
        };
        let co = topology
            .company_for_plant(bwkey)
            .unwrap_or_else(|| default_company.clone());
        let curtp = opt_col(r, "CURTP").unwrap_or_else(|| "10".to_string());
        let waers = Currency::new(col(r, "WAERS")).unwrap_or_else(|_| {
            if curtp == "30" {
                topology.group_currency
            } else {
                topology.currency_for_company(&co)
            }
        });
        let peinh = parse_sap_decimal(col(r, "PEINH")).unwrap_or(Decimal::ONE);
        let stprs =
            normalize_price_per_unit(tcurx.scale_str(col(r, "STPRS"), waers)?.scaled_amount, peinh)?;
        let pvprs =
            normalize_price_per_unit(tcurx.scale_str(col(r, "PVPRS"), waers)?.scaled_amount, peinh)?;
        let prd = opt_col(r, "PRDM")
            .and_then(|s| tcurx.scale_str(&s, waers).ok())
            .map(|s| s.scaled_amount)
            .unwrap_or(pvprs - stprs);
        material_ledger.push(HanaMaterialLedgerView {
            kalnr,
            matnr: matnr.clone(),
            bwkey: bwkey.clone(),
            year: col(r, "BDATJ").parse::<i32>().unwrap_or(opts.as_of_date.year()),
            period: col(r, "POPER").trim_start_matches('0').parse::<u8>().unwrap_or(1),
            currency: waers,
            vprsv: col(r, "VPRSV").to_string(),
            standard_price_stprs: stprs,
            actual_pup_pvprs: pvprs,
            price_diff_prd: prd,
            curtp,
        });
    }

    // 12. Work Centers (CRHD + CRTX + KAKO [BEGZT/ENDZT/PAUSE/NGRAD/ANZHL & CAP_MIN fallback])
    //     Needed before AFVC/AFRU/PLPO/EQUI/AFIH so OBJID -> ARBPL resolves everywhere!
    let mut crtx_by_objid: BTreeMap<String, String> = BTreeMap::new();
    let mut crtx_preferred: BTreeSet<String> = BTreeSet::new();
    for r in get_rows("CRTX") {
        let objid = col(r, "OBJID").to_string();
        let ktext = col(r, "KTEXT").to_string();
        let spras = col(r, "SPRAS");
        if !objid.is_empty() && !ktext.is_empty() {
            let pref = is_preferred_sap_language(spras);
            if pref || !crtx_preferred.contains(&objid) {
                if pref {
                    crtx_preferred.insert(objid.clone());
                }
                crtx_by_objid.insert(objid, ktext);
            }
        }
    }
    let mut kako_by_kapid: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    for r in get_rows("KAKO") {
        let kapid = col(r, "KAPID");
        if kapid.is_empty() {
            continue;
        }
        let anzhl = col(r, "ANZHL").parse::<u32>().unwrap_or(1).max(1);
        let cap_mins = if let Some(raw_cap) = opt_col(r, "CAP_MIN") {
            parse_sap_decimal(&raw_cap)
                .ok()
                .and_then(|d| d.round_dp(0).to_string().parse::<u32>().ok())
                .unwrap_or(480)
        } else if let (Some(beg), Some(end)) = (
            opt_col(r, "BEGZT").and_then(|s| parse_sap_hhmmss_minutes(&s)),
            opt_col(r, "ENDZT").and_then(|s| parse_sap_hhmmss_minutes(&s)),
        ) {
            let pause = opt_col(r, "PAUSE")
                .and_then(|s| parse_sap_hhmmss_minutes(&s))
                .unwrap_or(Decimal::ZERO);
            let ngrad = parse_sap_decimal(col(r, "NGRAD"))
                .ok()
                .filter(|d| *d > Decimal::ZERO)
                .unwrap_or(Decimal::from(100));
            let net_min = (end - beg - pause).max(Decimal::ZERO);
            let eff = (net_min * ngrad / Decimal::from(100)) * Decimal::from(anzhl);
            eff.round_dp(0).to_string().parse::<u32>().unwrap_or(480)
        } else {
            480
        };
        kako_by_kapid.insert(kapid.to_string(), (cap_mins, anzhl));
    }

    let mut arbpl_by_objid: BTreeMap<String, String> = BTreeMap::new();
    let mut master_work_centers: Vec<WorkCenterRecord> = Vec::new();
    for r in get_rows("CRHD") {
        if col(r, "LVORM").eq_ignore_ascii_case("X") {
            continue;
        }
        let objid = col(r, "OBJID").to_string();
        let arbpl = col(r, "ARBPL").to_string();
        let werks = col(r, "WERKS").to_string();
        if arbpl.is_empty() {
            continue;
        }
        if !objid.is_empty() {
            arbpl_by_objid.insert(objid.clone(), arbpl.clone());
            arbpl_by_objid.insert(strip_alpha_zeros(&objid), arbpl.clone());
        }
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| default_company.clone());
        let kapid = col(r, "KAPID");
        let (cap_mins, machine_count) = kako_by_kapid.get(kapid).copied().unwrap_or((480, 1));
        let wc_name = crtx_by_objid
            .get(&objid)
            .cloned()
            .or_else(|| opt_col(r, "KTEXT"))
            .unwrap_or_else(|| arbpl.clone());
        master_work_centers.push(WorkCenterRecord {
            id: format!("{werks}-{arbpl}"),
            company: co,
            plant_id: PlantId::new(&werks),
            code: arbpl,
            name: wc_name,
            daily_capacity_minutes: cap_mins,
            shifts_per_day: if cap_mins >= 900 { 2 } else { 1 },
            machine_count,
            labor_rate_per_hr: Decimal::from(65),
            machine_overhead_rate_per_hr: Decimal::from(110),
            setup_rate_per_hr: None,
            alternate_wc_id: None,
            equipment_ids: Vec::new(),
        });
    }

    let resolve_wc_id = |row: &HanaRow| -> String {
        if let Some(arbid) = opt_col(row, "ARBID") {
            if let Some(arbpl) = arbpl_by_objid
                .get(&arbid)
                .or_else(|| arbpl_by_objid.get(&strip_alpha_zeros(&arbid)))
            {
                return arbpl.clone();
            }
        }
        opt_col(row, "ARBPL").unwrap_or_default()
    };

    // 12b. Engineering PLM (AENR/AEOI, AUFK/AFKO/AFPO/AFVC/AFRU/RESB/JEST, DRAW/DRAD/DRAT)
    let mut aeoi_by_aennr: BTreeMap<String, Vec<HanaChangeObjectLink>> = BTreeMap::new();
    for r in get_rows("AEOI") {
        let aennr = col(r, "AENNR").to_string();
        let obj_type = normalize_aetyp(col(r, "AETYP"));
        let obj_key = col(r, "OBJKT").to_string();
        let to_rev = opt_col_any(r, &["TO_REV", "REVLV"]).unwrap_or_default();
        let from_rev = opt_col(r, "FROM_REV").unwrap_or_else(|| {
            marc_revlv_by_mat_plant
                .iter()
                .find(|((m, _), _)| m == &strip_alpha_zeros(&obj_key))
                .map(|(_, rev)| rev.clone())
                .unwrap_or_default()
        });
        aeoi_by_aennr
            .entry(aennr)
            .or_default()
            .push(HanaChangeObjectLink {
                object_type: obj_type,
                object_key: obj_key,
                from_rev,
                to_rev,
                notes: col(r, "OITXT").to_string(),
            });
    }
    let mut change_masters: Vec<HanaChangeMasterView> = Vec::new();
    for r in get_rows("AENR") {
        let aennr = col(r, "AENNR").to_string();
        if aennr.is_empty() {
            continue;
        }
        let added_mm3 = parse_sap_decimal(col(r, "ZZ_ADDED_MM3")).unwrap_or(Decimal::ZERO);
        let removed_mm3 = parse_sap_decimal(col(r, "ZZ_REMOVED_MM3")).unwrap_or(Decimal::ZERO);
        let additive_rework_impossible = added_mm3.to_string().parse::<f64>().unwrap_or(0.0)
            > DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3;
        let desc = if additive_rework_impossible && !col(r, "AETXT").contains("additive") {
            format!(
                "{} [additive >{} mm3]",
                col(r, "AETXT"),
                DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3
            )
        } else {
            col(r, "AETXT").to_string()
        };
        let rlkey = col(r, "RLKEY");
        let released = !rlkey.is_empty() && rlkey != "00";
        change_masters.push(HanaChangeMasterView {
            aennr: aennr.clone(),
            datuv: parse_sap_opt_date(col(r, "DATUV"))?,
            aenst: col(r, "AENST").to_string(),
            released,
            description: desc,
            added_mm3,
            removed_mm3,
            objects: aeoi_by_aennr.remove(&aennr).unwrap_or_default(),
        });
    }

    // AFPO (previously phantom — now actively parsed!)
    #[derive(Default)]
    struct AfpoMeta {
        dwerk: Option<String>,
        revlv: Option<String>,
        psmng: Decimal,
        wemng: Decimal,
        elikz: bool,
        kdauf: Option<String>,
        kdpos: Option<String>,
        projn: Option<String>,
    }
    let mut afpo_by_aufnr: BTreeMap<String, AfpoMeta> = BTreeMap::new();
    for r in get_rows("AFPO") {
        let aufnr = col(r, "AUFNR").to_string();
        if aufnr.is_empty() {
            continue;
        }
        let projn = opt_col(r, "PROJN").map(|w| {
            prps_posid_by_pspnr
                .get(&w)
                .or_else(|| prps_posid_by_pspnr.get(&strip_alpha_zeros(&w)))
                .cloned()
                .unwrap_or(w)
        });
        afpo_by_aufnr.insert(
            aufnr,
            AfpoMeta {
                dwerk: opt_col(r, "DWERK"),
                revlv: opt_col(r, "REVLV"),
                psmng: parse_sap_decimal(col(r, "PSMNG")).unwrap_or(Decimal::ZERO),
                wemng: parse_sap_decimal(col(r, "WEMNG")).unwrap_or(Decimal::ZERO),
                elikz: col(r, "ELIKZ").eq_ignore_ascii_case("X"),
                kdauf: opt_col(r, "KDAUF"),
                kdpos: opt_col(r, "KDPOS"),
                projn,
            },
        );
    }

    // AFVC (previously phantom — now actively parsed! Joins on AUFNR or AUFPL!)
    let mut afvc_by_key: BTreeMap<String, Vec<HanaWoOperationView>> = BTreeMap::new();
    for r in get_rows("AFVC") {
        let key = opt_col_any(r, &["AUFNR", "AUFPL"]).unwrap_or_default();
        if key.is_empty() {
            continue;
        }
        afvc_by_key
            .entry(key)
            .or_default()
            .push(HanaWoOperationView {
                vornr: col(r, "VORNR").to_string(),
                work_center: resolve_wc_id(r),
                description: col(r, "LTXA1").to_string(),
                control_key_steus: col(r, "STEUS").to_string(),
            });
    }

    // AFRU confirmations (skip reversed STOKZ='X' / STZHL != '' + resolve ARBID -> ARBPL!)
    let mut afru_by_aufnr: BTreeMap<String, Vec<HanaWoConfirmation>> = BTreeMap::new();
    for r in get_rows("AFRU") {
        if col(r, "STOKZ").eq_ignore_ascii_case("X") || !col(r, "STZHL").is_empty() {
            continue;
        }
        let aufnr = col(r, "AUFNR").to_string();
        afru_by_aufnr
            .entry(aufnr)
            .or_default()
            .push(HanaWoConfirmation {
                vornr: col(r, "VORNR").to_string(),
                work_center: resolve_wc_id(r),
                confirmed_yield_qty: parse_sap_decimal(col(r, "LMNGA")).unwrap_or(Decimal::ZERO),
                confirmed_scrap_qty: parse_sap_decimal(col(r, "XMNGA")).unwrap_or(Decimal::ZERO),
            });
    }

    // RESB component reservations (filter XLOEK='X' / KZEAR='X')
    let mut resb_by_aufnr: BTreeMap<String, Vec<HanaWoReservation>> = BTreeMap::new();
    for r in get_rows("RESB") {
        if col(r, "XLOEK").eq_ignore_ascii_case("X") || col(r, "KZEAR").eq_ignore_ascii_case("X") {
            continue;
        }
        let aufnr = col(r, "AUFNR").to_string();
        if aufnr.is_empty() {
            continue;
        }
        resb_by_aufnr
            .entry(aufnr)
            .or_default()
            .push(HanaWoReservation {
                matnr: strip_alpha_zeros(col(r, "MATNR")),
                required_qty: parse_sap_decimal(col(r, "BDMNG")).unwrap_or(Decimal::ZERO),
                withdrawn_qty: parse_sap_decimal(col(r, "ENMNG")).unwrap_or(Decimal::ZERO),
                uom: uom_resolver.resolve(col(r, "MEINS")).code().to_string(),
            });
    }

    // AUFK header index (WERKS, BUKRS, AUTYP, AUART, KTEXT, OBJNR, LOEKZ, PSPEL)
    struct AufkMeta {
        werks: String,
        bukrs: String,
        autyp: String,
        auart: String,
        ktext: String,
        objnr: String,
        loekz: bool,
        wbs_id: Option<String>,
        aennr: Option<String>,
    }
    let mut aufk_by_aufnr: BTreeMap<String, AufkMeta> = BTreeMap::new();
    for r in get_rows("AUFK") {
        let a = col(r, "AUFNR").to_string();
        if a.is_empty() {
            continue;
        }
        let wbs_id = opt_col(r, "PSPEL").map(|w| {
            prps_posid_by_pspnr
                .get(&w)
                .or_else(|| prps_posid_by_pspnr.get(&strip_alpha_zeros(&w)))
                .cloned()
                .unwrap_or(w)
        });
        aufk_by_aufnr.insert(
            a,
            AufkMeta {
                werks: col(r, "WERKS").to_string(),
                bukrs: col(r, "BUKRS").to_string(),
                autyp: col(r, "AUTYP").to_string(),
                auart: col(r, "AUART").to_string(),
                ktext: col(r, "KTEXT").to_string(),
                objnr: col(r, "OBJNR").to_string(),
                loekz: col(r, "LOEKZ").eq_ignore_ascii_case("X"),
                wbs_id,
                aennr: opt_col(r, "AENNR"),
            },
        );
    }

    let mut afko_dates_by_aufnr: BTreeMap<String, (Option<NaiveDate>, Option<NaiveDate>)> =
        BTreeMap::new();
    let mut production_orders: Vec<HanaProductionOrderView> = Vec::new();
    let mut master_work_orders: Vec<WorkOrderRecord> = Vec::new();
    let mut wo_events: Vec<EventEnvelope> = Vec::new();

    for r in get_rows("AFKO") {
        let aufnr = col(r, "AUFNR").to_string();
        if aufnr.is_empty() {
            continue;
        }
        let gstrp = parse_sap_opt_date(col(r, "GSTRP"))?;
        let gltrp = parse_sap_opt_date(col(r, "GLTRP"))?;
        afko_dates_by_aufnr.insert(aufnr.clone(), (gstrp, gltrp));

        let aufk = aufk_by_aufnr.get(&aufnr);
        // PM Maintenance Orders (`AUTYP == "30"`) belong in `maintenance_orders`, NOT PP production WIP!
        if aufk.is_some_and(|m| m.autyp == "30") {
            continue;
        }
        let afpo = afpo_by_aufnr.get(&aufnr);
        let objnr = aufk
            .map(|m| m.objnr.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("");
        let status_codes = if !objnr.is_empty() {
            jest_by_objnr.get(objnr).cloned().unwrap_or_default()
        } else {
            jest_by_objnr
                .get(&format!("OR{aufnr}"))
                .cloned()
                .unwrap_or_default()
        };
        // Exclude TECO (I0045), CLSD (I0046), DLFL (I0076), AUFK.LOEKZ='X', AFPO.ELIKZ='X' from open WIP!
        let is_closed_or_deleted = aufk.is_some_and(|m| m.loekz)
            || afpo.is_some_and(|p| p.elikz)
            || status_codes
                .iter()
                .any(|s| matches!(s.as_str(), "I0045" | "I0046" | "I0076" | "TECO" | "CLSD" | "DLFL"));

        let matnr = strip_alpha_zeros(col_any(r, &["PLNBEZ", "MATNR"]));
        let werks = aufk
            .map(|m| m.werks.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| afpo.and_then(|p| p.dwerk.clone()))
            .or_else(|| opt_col(r, "WERKS"))
            .unwrap_or_else(|| default_plant.clone());
        let co = topology
            .company_for_plant(&werks)
            .or_else(|| {
                aufk.map(|m| m.bukrs.as_str())
                    .filter(|s| !s.is_empty())
                    .map(CompanyCode::new)
            })
            .unwrap_or_else(|| default_company.clone());
        let gamng = parse_sap_decimal(col(r, "GAMNG"))?;
        let qty = if gamng > Decimal::ZERO {
            gamng
        } else {
            afpo.map(|p| p.psmng).unwrap_or(Decimal::ZERO)
        };
        let revlv = afpo
            .and_then(|p| p.revlv.clone())
            .or_else(|| opt_col(r, "REVLV"))
            .or_else(|| marc_revlv_by_mat_plant.get(&(matnr.clone(), werks.clone())).cloned())
            .unwrap_or_else(|| "01".to_string());
        let confs = afru_by_aufnr.get(&aufnr).cloned().unwrap_or_default();
        let resbs = resb_by_aufnr.get(&aufnr).cloned().unwrap_or_default();
        let aufpl = col(r, "AUFPL");
        let operations = afvc_by_key
            .get(&aufnr)
            .or_else(|| if !aufpl.is_empty() { afvc_by_key.get(aufpl) } else { None })
            .cloned()
            .unwrap_or_default();
        let delivered_wemng = afpo.map(|p| p.wemng).unwrap_or(Decimal::ZERO);
        let qty_completed = confs
            .iter()
            .map(|c| c.confirmed_yield_qty)
            .max()
            .unwrap_or(Decimal::ZERO)
            .max(delivered_wemng);
        let sales_order_id = afpo.and_then(|p| p.kdauf.clone());
        let sales_order_item = afpo.and_then(|p| p.kdpos.clone());
        let wbs_id = afpo
            .and_then(|p| p.projn.clone())
            .or_else(|| aufk.and_then(|m| m.wbs_id.clone()));

        if !is_closed_or_deleted {
            master_work_orders.push(WorkOrderRecord {
                id: aufnr.clone(),
                company: co.clone(),
                plant_id: PlantId::new(&werks),
                item_id: PartId::new(&matnr),
                revision: Revision::new(&revlv),
                qty_ordered: qty,
                qty_completed,
                qty_scrapped: confs.iter().map(|c| c.confirmed_scrap_qty).sum(),
                qty_remake: Decimal::ZERO,
                sales_order_id: sales_order_id.clone(),
                wbs_id: wbs_id.as_ref().map(|w| WbsId::new(w)),
                bom_id: None,
                routing_id: None,
                start_date: gstrp.unwrap_or(opts.as_of_date),
                due_date: gltrp.unwrap_or(opts.as_of_date),
                status: if qty_completed > Decimal::ZERO {
                    WorkOrderStatus::InProgress
                } else {
                    WorkOrderStatus::Released
                },
                cad_commit: None,
                quoted_total: None,
                actual_material_cost: Decimal::ZERO,
                actual_labor_cost: Decimal::ZERO,
                actual_overhead_cost: Decimal::ZERO,
                actual_outside_cost: Decimal::ZERO,
                actual_scrap_cost: Decimal::ZERO,
                priority: "normal".to_string(),
                is_rush: false,
                components: Vec::new(),
            });
            let wo_id = WorkOrderId::new(&aufnr);
            let mut wo_ev = EventEnvelope::new(
                co.clone(),
                Some(PlantId::new(&werks)),
                HANA_ACTOR,
                HANA_WRITER,
                "wo",
                wo_id.as_str(),
                "wo.created",
                json!({
                    "order_id": wo_id.as_str(),
                    "company": co.as_str(),
                    "plant": werks,
                    "part_id": matnr,
                    "revision": revlv,
                    "quantity": qty.to_string(),
                    "qty_completed": qty_completed.to_string(),
                    "sales_order_id": sales_order_id,
                    "wbs_id": wbs_id,
                    "start_date": gstrp.map(|d| d.to_string()),
                    "finish_date": gltrp.map(|d| d.to_string()),
                }),
            )
            .with_occurred_at(date_to_utc(gstrp.unwrap_or(opts.as_of_date)))
            .with_correlation(&run_id);
            wo_ev.id = deterministic_hana_event_id(
                &opts.sandbox_id,
                &opts.mandt,
                co.as_str(),
                "AFKO",
                &aufnr,
                "wo.created",
            );
            wo_events.push(wo_ev);
        }

        production_orders.push(HanaProductionOrderView {
            aufnr,
            company_code: co.as_str().to_string(),
            werks,
            matnr,
            revlv,
            qty,
            uom: uom_resolver.resolve(col(r, "GMEIN")).code().to_string(),
            start_date: gstrp,
            finish_date: gltrp,
            confirmations: confs,
            reservations: resbs,
            operations,
            sales_order_id,
            sales_order_item,
            wbs_id,
            delivered_qty_wemng: delivered_wemng,
            status_codes,
            is_closed_or_deleted,
            aennr: aufk
                .and_then(|m| m.aennr.clone())
                .or_else(|| opt_col(r, "AENNR")),
        });
    }

    // DMS DRAW / DRAD / DRAT (keyed with DOKTL + language preference on DRAT + DRAW.LOEDK filter!)
    let mut drat_by_key: BTreeMap<(String, String, String, String), (String, Option<String>)> =
        BTreeMap::new();
    let mut drat_preferred: BTreeSet<(String, String, String, String)> = BTreeSet::new();
    for r in get_rows("DRAT") {
        let key = (
            col(r, "DOKAR").to_string(),
            col(r, "DOKNR").to_string(),
            col(r, "DOKVR").to_string(),
            opt_col(r, "DOKTL").unwrap_or_else(|| "000".to_string()),
        );
        let lang = col_any(r, &["LANGU", "SPRAS"]);
        let txt = col(r, "DKTXT").to_string();
        if txt.is_empty() {
            continue;
        }
        let pref = is_preferred_sap_language(lang);
        if pref || !drat_preferred.contains(&key) {
            if pref {
                drat_preferred.insert(key.clone());
            }
            drat_by_key.insert(
                key,
                (
                    txt,
                    if lang.is_empty() { None } else { Some(lang.to_string()) },
                ),
            );
        }
    }
    let mut drad_by_doc: BTreeMap<(String, String, String, String), Vec<(String, String)>> =
        BTreeMap::new();
    for r in get_rows("DRAD") {
        drad_by_doc
            .entry((
                col(r, "DOKAR").to_string(),
                col(r, "DOKNR").to_string(),
                col(r, "DOKVR").to_string(),
                opt_col(r, "DOKTL").unwrap_or_else(|| "000".to_string()),
            ))
            .or_default()
            .push((col(r, "DOKOB").to_string(), col(r, "OBJKY").to_string()));
    }
    let mut dms_documents: Vec<HanaDmsDocView> = Vec::new();
    for r in get_rows("DRAW") {
        if col(r, "LOEDK").eq_ignore_ascii_case("X") {
            continue;
        }
        let dokar = col(r, "DOKAR").to_string();
        let doknr = col(r, "DOKNR").to_string();
        let dokvr = col(r, "DOKVR").to_string();
        let doktl = opt_col(r, "DOKTL").unwrap_or_else(|| "000".to_string());
        let dokst = col(r, "DOKST").to_string();
        let dkey = (dokar.clone(), doknr.clone(), dokvr.clone(), doktl.clone());
        let (desc, language) = drat_by_key
            .get(&dkey)
            .cloned()
            .unwrap_or_else(|| (format!("{doknr} v{dokvr}"), None));
        let links = drad_by_doc
            .get(&dkey)
            .cloned()
            .unwrap_or_else(|| vec![("MARA".to_string(), String::new())]);
        for (dokob, objky) in links {
            dms_documents.push(HanaDmsDocView {
                dokar: dokar.clone(),
                doknr: doknr.clone(),
                dokvr: dokvr.clone(),
                dokst: dokst.clone(),
                is_released: dokst.eq_ignore_ascii_case("RL"),
                description: desc.clone(),
                linked_object_type: dokob,
                linked_object_key: objky,
                doktl: doktl.clone(),
                language: language.clone(),
            });
        }
    }

    // 12c. Treasury Projection: FEBKO / FEBEP / FEBRE, REGUH / REGUP, FQM_FLOW, T007A, T001B, T009/T009B
    let mut febre_by_key: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for r in get_rows("FEBRE") {
        let kukey = col(r, "KUKEY").to_string();
        let esnum = col(r, "ESNUM").to_string();
        let note = col(r, "VWEZW").to_string();
        if !kukey.is_empty() && !note.is_empty() {
            febre_by_key.entry((kukey, esnum)).or_default().push(note);
        }
    }
    let mut febep_by_kukey: BTreeMap<String, Vec<&HanaRow>> = BTreeMap::new();
    for r in get_rows("FEBEP") {
        febep_by_kukey
            .entry(col(r, "KUKEY").to_string())
            .or_default()
            .push(r);
    }
    let mut bank_statements: Vec<HanaBankStatementView> = Vec::new();
    for r in get_rows("FEBKO") {
        let kukey = col(r, "KUKEY").to_string();
        if kukey.is_empty() {
            continue;
        }
        let bukrs = col(r, "BUKRS").to_string();
        let co = CompanyCode::new(&bukrs);
        let ccy = Currency::new(col(r, "WAERS")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let open_bal = tcurx.scale_str(col(r, "SSBTR"), ccy)?.scaled_amount;
        let close_bal = tcurx.scale_str(col(r, "ESBTR"), ccy)?.scaled_amount;
        let mut stmt_lines = Vec::new();
        if let Some(l_rows) = febep_by_kukey.get(&kukey) {
            for lr in l_rows {
                let esnum = col(lr, "ESNUM").to_string();
                let l_ccy = Currency::new(col_any(lr, &["KWBAER", "WAERS"])).unwrap_or(ccy);
                let amt = tcurx.scale_str(col(lr, "KWBTR"), l_ccy)?.scaled_amount;
                let dir = opt_col(lr, "EPVOZ").unwrap_or_else(|| {
                    if amt >= Decimal::ZERO { "C".to_string() } else { "D".to_string() }
                });
                let remit = febre_by_key
                    .get(&(kukey.clone(), esnum.clone()))
                    .map(|v| v.join(" | "))
                    .or_else(|| opt_col(lr, "VWEZW"));
                stmt_lines.push(HanaBankStatementLineView {
                    esnum,
                    value_date: parse_sap_opt_date(col(lr, "BVDAT")).ok().flatten(),
                    posting_date: parse_sap_opt_date(col(lr, "BUDAT")).ok().flatten(),
                    amount: amt,
                    currency: l_ccy,
                    direction: dir,
                    counterparty_name: opt_col(lr, "PARTN"),
                    counterparty_account: opt_col(lr, "KTONR"),
                    fi_doc_belnr: opt_col(lr, "BELNR"),
                    remittance_note: remit,
                    pii_masked: opts.mask_pii,
                });
            }
        }
        bank_statements.push(HanaBankStatementView {
            kukey,
            bukrs,
            house_bank_hbkid: col(r, "HBKID").to_string(),
            account_id_hktid: col(r, "HKTID").to_string(),
            statement_no_aznum: col(r, "AZNUM").to_string(),
            statement_date: parse_sap_opt_date(col(r, "AZDAT")).ok().flatten(),
            currency: ccy,
            opening_balance: open_bal,
            closing_balance: close_bal,
            lines: stmt_lines,
        });
    }

    let mut payment_runs: Vec<HanaPaymentRunView> = Vec::new();
    for r in get_rows("REGUH") {
        let laufd = col(r, "LAUFD").to_string();
        let laufi = col(r, "LAUFI").to_string();
        if laufd.is_empty() && laufi.is_empty() {
            continue;
        }
        let bukrs = col(r, "ZBUKR").to_string();
        let co = CompanyCode::new(&bukrs);
        let ccy = Currency::new(col(r, "WAERS")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let amt = tcurx.scale_str(col(r, "RWBTR"), ccy)?.scaled_amount;
        payment_runs.push(HanaPaymentRunView {
            laufd,
            laufi,
            bukrs,
            vendor_lifnr: opt_col(r, "LIFNR"),
            customer_kunnr: opt_col(r, "KUNNR"),
            payee_name: opt_col_any(r, &["ZNME1", "EMPFG"]).unwrap_or_default(),
            payment_method: col(r, "RZAWE").to_string(),
            currency: ccy,
            amount: amt,
            payment_doc_vblnr: opt_col(r, "VBLNR"),
            iban_masked: opt_col(r, "ZIBAN"),
            bank_account_masked: opt_col(r, "ZBNKN"),
            pii_masked: opts.mask_pii,
        });
    }

    let mut cash_flows: Vec<HanaCashFlowView> = Vec::new();
    for (idx, r) in get_rows("FQM_FLOW").iter().enumerate() {
        let bukrs = col_any(r, &["COMPANY_CODE", "BUKRS"]).to_string();
        if bukrs.is_empty() {
            continue;
        }
        let co = CompanyCode::new(&bukrs);
        let ccy = Currency::new(col_any(r, &["CURRENCY", "WAERS"]))
            .unwrap_or_else(|_| topology.currency_for_company(&co));
        let amt = tcurx.scale_str(col(r, "AMOUNT"), ccy)?.scaled_amount;
        cash_flows.push(HanaCashFlowView {
            flow_id: opt_col(r, "FLOW_ID").unwrap_or_else(|| format!("FQM-{idx:05}")),
            bukrs,
            transaction_date: parse_sap_opt_date(col_any(r, &["TRANSACTION_DATE", "BUDAT"]))
                .ok()
                .flatten(),
            currency: ccy,
            amount: amt,
            planning_level: col_any(r, &["PLANNING_LEVEL", "EBENE"]).to_string(),
            certainty_level: col(r, "CERTAINTY_LEVEL").to_string(),
            flow_type: col(r, "FLOW_TYPE").to_string(),
            bank_account: opt_col(r, "BANK_ACCOUNT"),
        });
    }

    // 12d. Change Document Audit (CDHDR + CDPOS — value-aware PII masked!)
    let mut cdhdr_by_key: BTreeMap<(String, String, String), (String, Option<NaiveDate>, String, String)> =
        BTreeMap::new();
    for r in get_rows("CDHDR") {
        let key = (
            col(r, "OBJECTCLAS").to_string(),
            col(r, "OBJECTID").to_string(),
            col(r, "CHANGENR").to_string(),
        );
        if key.2.is_empty() {
            continue;
        }
        cdhdr_by_key.insert(
            key,
            (
                col(r, "USERNAME").to_string(),
                parse_sap_opt_date(col(r, "UDATE")).ok().flatten(),
                col(r, "UTIME").to_string(),
                col(r, "TCODE").to_string(),
            ),
        );
    }
    let mut change_audit_entries: Vec<HanaChangeAuditEntry> = Vec::new();
    for r in get_rows("CDPOS") {
        let objclas = col(r, "OBJECTCLAS").to_string();
        let objid = col(r, "OBJECTID").to_string();
        let changenr = col(r, "CHANGENR").to_string();
        if changenr.is_empty() {
            continue;
        }
        let fname = col(r, "FNAME").to_ascii_uppercase();
        let (username, udate, utime, tcode) = cdhdr_by_key
            .get(&(objclas.clone(), objid.clone(), changenr.clone()))
            .cloned()
            .unwrap_or_default();
        let is_sensitive_bank_change = matches!(
            fname.as_str(),
            "IBAN" | "ZIBAN" | "BANKN" | "BANKL" | "ZBNKN" | "KOINH"
        );
        let field_is_pii = is_pii_field_name(&fname);
        change_audit_entries.push(HanaChangeAuditEntry {
            changenr,
            objectclas: objclas,
            objectid: objid,
            tabname: col(r, "TABNAME").to_ascii_uppercase(),
            fname,
            value_old: col(r, "VALUE_OLD").to_string(),
            value_new: col(r, "VALUE_NEW").to_string(),
            udate,
            utime,
            username,
            tcode,
            chngind: col(r, "CHNGIND").to_string(),
            pii_masked: opts.mask_pii && field_is_pii,
            is_sensitive_bank_change,
        });
    }

    // 12e. Shop-Floor WM (LQUA/LAGP), PM (EQUI/IFLOT/AFIH), QM Field (QMEL/QMFE)
    let mut lagp_blocked_bins: BTreeSet<(String, String, String)> = BTreeSet::new();
    for r in get_rows("LAGP") {
        if col(r, "SKZUA").eq_ignore_ascii_case("X")
            || col(r, "SKZUE").eq_ignore_ascii_case("X")
            || !col(r, "SPGRU").is_empty()
        {
            lagp_blocked_bins.insert((
                col(r, "LGNUM").to_string(),
                col(r, "LGTYP").to_string(),
                col(r, "LGPLA").to_string(),
            ));
        }
    }
    let mut wm_quants: Vec<HanaWmQuantView> = Vec::new();
    for r in get_rows("LQUA") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let lgpla = col(r, "LGPLA").to_string();
        if matnr.is_empty() && lgpla.is_empty() {
            continue;
        }
        let lgnum = col(r, "LGNUM").to_string();
        let lgtyp = col(r, "LGTYP").to_string();
        let bestq = col(r, "BESTQ").to_ascii_uppercase();
        let spgru = col(r, "SPGRU");
        let is_quarantine_or_blocked = bestq == "Q"
            || bestq == "S"
            || !spgru.is_empty()
            || lagp_blocked_bins.contains(&(lgnum.clone(), lgtyp.clone(), lgpla.clone()));
        wm_quants.push(HanaWmQuantView {
            lgnum,
            lgtyp,
            lgpla,
            werks: col(r, "WERKS").to_string(),
            lgort: col(r, "LGORT").to_string(),
            matnr,
            charg: opt_col(r, "CHARG"),
            available_qty: parse_sap_decimal(col(r, "VERME")).unwrap_or(Decimal::ZERO),
            pick_qty: parse_sap_decimal(col(r, "AUSME")).unwrap_or(Decimal::ZERO),
            putaway_qty: parse_sap_decimal(col(r, "EINME")).unwrap_or(Decimal::ZERO),
            stock_category_bestq: bestq,
            is_quarantine_or_blocked,
            uom: uom_resolver.resolve(col(r, "MEINS")).code().to_string(),
        });
    }

    let mut iflot_desc_by_tplnr: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("IFLOT") {
        let tplnr = col(r, "TPLNR");
        let pltxt = col(r, "PLTXT");
        if !tplnr.is_empty() && !pltxt.is_empty() {
            iflot_desc_by_tplnr.insert(tplnr.to_string(), pltxt.to_string());
        }
    }
    for r in get_rows("IFLOTX") {
        let tplnr = col(r, "TPLNR");
        let pltxt = col(r, "PLTXT");
        let spras = col(r, "SPRAS");
        if !tplnr.is_empty() && !pltxt.is_empty() && (is_preferred_sap_language(spras) || !iflot_desc_by_tplnr.contains_key(tplnr)) {
            iflot_desc_by_tplnr.insert(tplnr.to_string(), pltxt.to_string());
        }
    }

    let mut equip_wc_by_equnr: BTreeMap<String, String> = BTreeMap::new();
    let mut equipment: Vec<HanaEquipmentView> = Vec::new();
    for r in get_rows("EQUI") {
        let equnr = col(r, "EQUNR").to_string();
        if equnr.is_empty() {
            continue;
        }
        let tplnr = opt_col(r, "TPLNR");
        let wc = opt_col_any(r, &["GEWRK", "ARBID"])
            .and_then(|id| {
                arbpl_by_objid
                    .get(&id)
                    .or_else(|| arbpl_by_objid.get(&strip_alpha_zeros(&id)))
                    .cloned()
                    .or(Some(id))
            })
            .or_else(|| opt_col(r, "ARBPL"));
        if let Some(ref w) = wc {
            equip_wc_by_equnr.insert(equnr.clone(), w.clone());
        }
        let objnr = col(r, "OBJNR");
        let statuses = jest_by_objnr.get(objnr).cloned().unwrap_or_default();
        equipment.push(HanaEquipmentView {
            equnr: equnr.clone(),
            name: opt_col(r, "EQKTX").unwrap_or(equnr),
            werks: col_any(r, &["SWERK", "WERKS"]).to_string(),
            functional_location_desc: tplnr.as_deref().and_then(|t| iflot_desc_by_tplnr.get(t).cloned()),
            functional_location_tplnr: tplnr,
            work_center: wc,
            equipment_category: col(r, "EQART").to_string(),
            status_codes: statuses,
        });
    }

    let mut maintenance_orders: Vec<HanaMaintenanceOrderView> = Vec::new();
    for r in get_rows("AFIH") {
        let aufnr = col(r, "AUFNR").to_string();
        if aufnr.is_empty() {
            continue;
        }
        let aufk = aufk_by_aufnr.get(&aufnr);
        let equnr = opt_col(r, "EQUNR");
        let tplnr = opt_col(r, "TPLNR");
        let wc = opt_col_any(r, &["GEWRK", "ARBID"])
            .and_then(|id| {
                arbpl_by_objid
                    .get(&id)
                    .or_else(|| arbpl_by_objid.get(&strip_alpha_zeros(&id)))
                    .cloned()
                    .or(Some(id))
            })
            .or_else(|| opt_col(r, "ARBPL"))
            .or_else(|| equnr.as_deref().and_then(|e| equip_wc_by_equnr.get(e).cloned()));
        let werks = aufk
            .map(|m| m.werks.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_plant.clone());
        let co = topology
            .company_for_plant(&werks)
            .or_else(|| {
                aufk.map(|m| m.bukrs.as_str())
                    .filter(|s| !s.is_empty())
                    .map(CompanyCode::new)
            })
            .unwrap_or_else(|| default_company.clone());
        let objnr = aufk.map(|m| m.objnr.as_str()).unwrap_or("");
        let statuses = jest_by_objnr.get(objnr).cloned().unwrap_or_default();
        let is_active = !aufk.is_some_and(|m| m.loekz)
            && !statuses
                .iter()
                .any(|s| matches!(s.as_str(), "I0045" | "I0046" | "I0076" | "TECO" | "CLSD" | "DLFL"));
        let (start_date, finish_date) = afko_dates_by_aufnr
            .get(&aufnr)
            .copied()
            .unwrap_or((None, None));
        let est_hours = match (start_date, finish_date) {
            (Some(s), Some(e)) if e >= s => Decimal::from(((e - s).num_days() + 1) * 8),
            _ => Decimal::from(8),
        };
        let order_type = aufk.map(|m| m.auart.clone()).unwrap_or_else(|| "PM02".to_string());
        let prio = col(r, "PRIOK").to_string();
        let ilart = col(r, "ILART").to_ascii_uppercase();
        let is_breakdown = order_type == "PM02" || prio == "1" || ilart == "BRK" || ilart == "001";
        maintenance_orders.push(HanaMaintenanceOrderView {
            aufnr: aufnr.clone(),
            company_code: co.as_str().to_string(),
            werks,
            equnr,
            functional_location_tplnr: tplnr,
            work_center: wc,
            short_text: aufk
                .map(|m| m.ktext.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or(aufnr),
            order_type,
            priority: prio,
            is_breakdown,
            start_date,
            finish_date,
            estimated_downtime_hours: est_hours,
            status_codes: statuses,
            is_active,
        });
    }

    let mut qmfe_by_qmnum: BTreeMap<String, Vec<HanaQualityDefectView>> = BTreeMap::new();
    for r in get_rows("QMFE") {
        let qmnum = col(r, "QMNUM").to_string();
        if qmnum.is_empty() {
            continue;
        }
        qmfe_by_qmnum
            .entry(qmnum)
            .or_default()
            .push(HanaQualityDefectView {
                fenum: col(r, "FENUM").to_string(),
                defect_group: col(r, "FEGRP").to_string(),
                defect_code: col(r, "FECOD").to_string(),
                description: col(r, "FETXT").to_string(),
                defect_count: col(r, "ANZFEHLER").parse::<u32>().unwrap_or(1),
            });
    }
    let mut quality_notifications: Vec<HanaQualityNotificationView> = Vec::new();
    for r in get_rows("QMEL") {
        let qmnum = col(r, "QMNUM").to_string();
        if qmnum.is_empty() {
            continue;
        }
        let objnr = col(r, "OBJNR");
        let statuses = jest_by_objnr.get(objnr).cloned().unwrap_or_default();
        quality_notifications.push(HanaQualityNotificationView {
            qmnum: qmnum.clone(),
            qmart: col(r, "QMART").to_string(),
            werks: col_any(r, &["MAWERK", "WERKS"]).to_string(),
            matnr: strip_alpha_zeros(col(r, "MATNR")),
            charg: opt_col(r, "CHARG"),
            serial_no: opt_col(r, "SERNR"),
            customer_kunnr: opt_col(r, "KUNUM"),
            vendor_lifnr: opt_col(r, "LIFNUM"),
            short_text: col(r, "QMTXT").to_string(),
            notification_date: parse_sap_opt_date(col(r, "QMDAT")).ok().flatten(),
            reference_eco_aennr: opt_col(r, "AENNR"),
            status_codes: statuses,
            defects: qmfe_by_qmnum.remove(&qmnum).unwrap_or_default(),
        });
    }

    // 13. Build 100% lossless ColumnLineageRecords, CustomTableRowRecords & HONEST CoverageScorecard
    let mut lineage_records: Vec<ColumnLineageRecord> = Vec::new();
    let mut custom_table_rows: Vec<CustomTableRowRecord> = Vec::new();
    let mut table_entries: Vec<TableCoverageEntry> = Vec::new();
    let mut tables_unmapped: Vec<UnmappedTableNote> = Vec::new();

    let mut tables_imported = 0usize;
    let mut tables_mapped_first_class = 0usize;
    let mut tables_custom_z = 0usize;
    let mut tables_preserved_raw = 0usize;
    let mut columns_discovered = 0usize;
    let mut columns_discovered_imported = 0usize;
    let mut columns_mapped_first_class = 0usize;
    let mut columns_preserved_as_extensions = 0usize;

    for (_, canonical) in &ordered_tables {
        let cols_meta = table_cols.get(canonical).map(Vec::as_slice).unwrap_or(&[]);
        let col_names: Vec<String> = cols_meta.iter().map(|c| c.name.clone()).collect();
        let total_cols = cols_meta.len();
        columns_discovered += total_cols;

        if excluded_gdpr_set.contains(canonical) {
            table_entries.push(TableCoverageEntry {
                sap_table: canonical.clone(),
                domain: "GDPR Excluded".to_string(),
                mapping_status: TableMappingStatus::ExcludedGdpr,
                rows_source_total: 0,
                rows_filtered_other_clients: 0,
                rows_imported: 0,
                columns_total: total_cols,
                columns_mapped: 0,
                columns_extension_zz: 0,
                columns_preserved_raw: 0,
                target_entities: Vec::new(),
                ui_destinations: Vec::new(),
                business_need_note: Some(gdpr_denial_reason(canonical)),
                column_names: col_names,
            });
            continue;
        }
        if excluded_policy_set.contains(canonical) {
            table_entries.push(TableCoverageEntry {
                sap_table: canonical.clone(),
                domain: "Policy Excluded".to_string(),
                mapping_status: TableMappingStatus::ExcludedByPolicy,
                rows_source_total: 0,
                rows_filtered_other_clients: 0,
                rows_imported: 0,
                columns_total: total_cols,
                columns_mapped: 0,
                columns_extension_zz: 0,
                columns_preserved_raw: 0,
                target_entities: Vec::new(),
                ui_destinations: Vec::new(),
                business_need_note: Some(format!(
                    "Excluded by explicit table allowlist/denylist policy ({canonical})."
                )),
                column_names: col_names,
            });
            continue;
        }

        tables_imported += 1;
        columns_discovered_imported += total_cols;
        let spec = catalog_spec_for_table(canonical);
        let rows = get_rows(canonical);
        let (source_total, filtered_other) = table_source_counts.get(canonical).copied().unwrap_or((0, 0));
        let zz_col_count = cols_meta.iter().filter(|c| c.is_custom_z).count();

        match spec.status {
            TableMappingStatus::MappedFirstClass => {
                tables_mapped_first_class += 1;
                let parsed_set = mapped_columns_for_table(canonical);
                // Honest per-column accounting: only count columns genuinely read by ingestor/basis!
                let mapped_cols = cols_meta
                    .iter()
                    .filter(|c| !c.is_custom_z && parsed_set.contains(&c.name.as_str()))
                    .count();
                let raw_lineage_only = total_cols.saturating_sub(mapped_cols + zz_col_count);
                columns_mapped_first_class += mapped_cols;
                columns_preserved_as_extensions += zz_col_count + raw_lineage_only;

                for (idx, r) in rows.iter().enumerate() {
                    let sap_key = compose_sap_key(r, spec.key_cols, idx);
                    let entity_id = derive_lineage_entity_id(canonical, r, &sap_key);
                    let zz = extract_zz_extensions(r);
                    let scaling_note = derive_lineage_scaling_note(canonical, r, &tcurx, &topology);
                    lineage_records.push(ColumnLineageRecord {
                        entity_kind: spec.entity_kind.to_string(),
                        entity_id,
                        sap_table: canonical.clone(),
                        sap_key,
                        mandt: opts.mandt.clone(),
                        pii_masked: opts.mask_pii,
                        scaling_note,
                        raw_columns: r.clone(),
                        zz_extensions: zz,
                    });
                }

                table_entries.push(TableCoverageEntry {
                    sap_table: canonical.clone(),
                    domain: spec.domain.to_string(),
                    mapping_status: spec.status,
                    rows_source_total: source_total,
                    rows_filtered_other_clients: filtered_other,
                    rows_imported: rows.len(),
                    columns_total: total_cols,
                    columns_mapped: mapped_cols,
                    columns_extension_zz: zz_col_count,
                    columns_preserved_raw: raw_lineage_only,
                    target_entities: spec.target_entities.iter().map(|s| (*s).to_string()).collect(),
                    ui_destinations: spec.ui_destinations.iter().map(|s| (*s).to_string()).collect(),
                    business_need_note: spec.business_need_note.map(ToOwned::to_owned),
                    column_names: col_names,
                });
            }
            TableMappingStatus::PreservedCustomZ | TableMappingStatus::PreservedRaw => {
                if spec.status == TableMappingStatus::PreservedCustomZ {
                    tables_custom_z += 1;
                }
                tables_preserved_raw += 1;
                columns_preserved_as_extensions += total_cols;

                for (idx, r) in rows.iter().enumerate() {
                    let sap_key = compose_sap_key(r, spec.key_cols, idx);
                    custom_table_rows.push(CustomTableRowRecord {
                        sap_table: canonical.clone(),
                        row_index: idx,
                        sap_key,
                        mandt: opts.mandt.clone(),
                        pii_masked: opts.mask_pii,
                        columns: r.clone(),
                    });
                }

                let note = spec
                    .business_need_note
                    .unwrap_or("Preserved raw in hana_custom_tables with 100% column fidelity.")
                    .to_string();
                tables_unmapped.push(UnmappedTableNote {
                    sap_table: canonical.clone(),
                    rows_preserved_raw: rows.len(),
                    columns_preserved_raw: total_cols,
                    is_custom_z: is_custom_z_table(canonical),
                    business_need_note: note.clone(),
                });

                table_entries.push(TableCoverageEntry {
                    sap_table: canonical.clone(),
                    domain: spec.domain.to_string(),
                    mapping_status: spec.status,
                    rows_source_total: source_total,
                    rows_filtered_other_clients: filtered_other,
                    rows_imported: rows.len(),
                    columns_total: total_cols,
                    columns_mapped: 0,
                    columns_extension_zz: zz_col_count,
                    columns_preserved_raw: total_cols,
                    target_entities: spec.target_entities.iter().map(|s| (*s).to_string()).collect(),
                    ui_destinations: spec.ui_destinations.iter().map(|s| (*s).to_string()).collect(),
                    business_need_note: Some(note),
                    column_names: col_names,
                });
            }
            TableMappingStatus::ExcludedGdpr | TableMappingStatus::ExcludedByPolicy => {}
        }
    }

    // Honest Tie-Out Checks: real ACDOCA balance, real MBEW vs MARD/MCHB/MSKA/MSLB tie-out, real MANDT isolation!
    let acdoca_0l_balanced = ledger_checksums
        .values()
        .filter(|c| c.ledger == "0L")
        .all(|c| c.delta.is_zero());
    let acdoca_2l_balanced = ledger_checksums
        .values()
        .filter(|c| c.ledger == "2L")
        .all(|c| c.delta.is_zero());
    let jpy_tcurx_verified = tcurx.currdec(Currency::JPY) == 0
        && tcurx.scale_factor(Currency::JPY) == Decimal::from(100);

    let mut tie_notes = vec![
        format!(
            "SQL-pushed MANDT='{}' filter isolated {} excluded client rows (0 excluded rows loaded).",
            opts.mandt, total_decoy_rows_filtered
        ),
        format!(
            "TCURX JPY scale factor = x{}, group reporting currency = {}.",
            tcurx.scale_factor(Currency::JPY),
            topology.group_currency.as_str()
        ),
    ];
    if !tables_excluded_gdpr.is_empty() {
        tie_notes.push(format!(
            "GDPR fail-closed denylist skipped {} sensitive HR/Security tables without reading rows.",
            tables_excluded_gdpr.len()
        ));
    }
    if carryforward_or_stat_skipped > 0 {
        tie_notes.push(format!(
            "Preserved {carryforward_or_stat_skipped} single-sided SAP balance-carryforward / statistical ACDOCA docs in finance projection."
        ));
    }

    // Real MBEW.LBKUM vs valuated stock (MARD/MCHB/MSKA/MSLB/MARC.TRAME) tie-out!
    let mut mbew_mismatches = 0usize;
    let tolerance = Decimal::new(1, 3); // 0.001
    for ((matnr, werks), &stock_qty) in &valuated_qty_by_mat_plant {
        if let Some((_, _, lbkum, _)) = mbew_cost_by_key.get(&(matnr.clone(), werks.clone())) {
            let diff = (*lbkum - stock_qty).abs();
            if diff > tolerance {
                mbew_mismatches += 1;
                tie_notes.push(format!(
                    "MBEW/MARD mismatch for {matnr}@{werks}: MBEW.LBKUM={lbkum} vs valuated stock={stock_qty} (delta={diff})"
                ));
            }
        }
    }
    let mbew_mard_tieout = mbew_mismatches == 0
        && (!get_rows("MBEW").is_empty() || valuated_qty_by_mat_plant.is_empty());

    // Honest MANDT isolation check: confirm ZERO kept rows carry a foreign client value!
    let mandt_isolated = !mandt_leak_detected
        && tables.values().all(|rows| {
            rows.iter().all(|r| {
                r.get("MANDT")
                    .or_else(|| r.get("RCLNT"))
                    .or_else(|| r.get("CLIENT"))
                    .or_else(|| r.get("MANDANT"))
                    .is_none_or(|v| opts.mandt.trim().is_empty() || v.trim() == opts.mandt.trim())
            })
        });

    let column_coverage_pct = if columns_discovered_imported == 0 {
        100.0
    } else {
        ((columns_mapped_first_class + columns_preserved_as_extensions) as f64
            / columns_discovered_imported as f64)
            * 100.0
    };
    let first_class_column_coverage_pct = if columns_discovered_imported == 0 {
        100.0
    } else {
        ((columns_mapped_first_class as f64 / columns_discovered_imported as f64) * 10000.0).round()
            / 100.0
    };

    let scorecard = CoverageScorecard {
        tables_discovered: ordered_tables.len(),
        tables_imported,
        tables_mapped_first_class,
        tables_custom_z,
        tables_preserved_raw,
        tables_unmapped,
        tables_excluded_gdpr,
        tables_excluded_policy,
        columns_discovered,
        columns_mapped_first_class,
        columns_preserved_as_extensions,
        columns_silently_dropped: 0,
        column_coverage_pct,
        first_class_column_coverage_pct,
        mandt: opts.mandt.clone(),
        pii_masked: opts.mask_pii,
        tie_out_checks: TieOutChecks {
            acdoca_0l_balanced,
            acdoca_2l_balanced,
            mbew_mard_tieout,
            jpy_tcurx_verified,
            mandt_isolated,
            excluded_clients: all_excluded_clients.into_iter().collect(),
            decoy_rows_filtered: total_decoy_rows_filtered,
            notes: tie_notes,
        },
        table_entries,
    };

    // Deterministic manifest SHA-256 over checksums
    let mut hasher = Sha256::new();
    hasher.update(opts.mandt.as_bytes());
    hasher.update(serde_json::to_string(&ledger_checksums)?.as_bytes());
    hasher.update(serde_json::to_string(&po_net_by_ccy)?.as_bytes());
    hasher.update(serde_json::to_string(&so_net_by_ccy)?.as_bytes());
    let manifest_sha256 = hex::encode(hasher.finalize());

    let checksums = BaselineChecksums {
        acdoca_by_ledger_company: ledger_checksums,
        stock_qty_by_company_bucket: stock_qty_by_company_bucket
            .into_iter()
            .map(|(k, v)| (k, v.normalize().to_string()))
            .collect(),
        po_net_total_by_currency: po_net_by_ccy
            .into_iter()
            .map(|(k, v)| (k, v.normalize().to_string()))
            .collect(),
        so_net_total_by_currency: so_net_by_ccy
            .into_iter()
            .map(|(k, v)| (k, v.normalize().to_string()))
            .collect(),
        jpy_po_sample_total,
        jpy_ap_invoice_total,
        manifest_sha256,
    };

    // 14. Build MasterStore record batches (Companies [with real V3 FY start month!], Plants
    //     [with real timezone + FABKL!], Accounts [(KTOPL, SAKNR) + SPRAS + SKB1.MITKZ!],
    //     Customers [KNB1 + ADRNR + ADRC!], Vendors [LFB1 + LFM1 + ADRNR + ADRC!], Items, BOMs,
    //     Routings [PLAS + ARBID + VGE01/02 + BMSCH + STEUS!])
    let mut master_companies: Vec<CompanyRecord> = Vec::new();
    let mut company_events: Vec<EventEnvelope> = Vec::new();
    for info in topology.companies.values() {
        let fy_start_month = topology.fiscal_year_start_month(info.company_code.as_str());
        master_companies.push(CompanyRecord {
            company_code: info.company_code.clone(),
            legal_name: info.legal_name.clone(),
            business_profile: BusinessProfile::EnterpriseMfg,
            base_currency: info.currency,
            fiscal_year_start_month: fy_start_month,
            tax_id: String::new(),
            street: String::new(),
            city: info.city.clone(),
            state: String::new(),
            postal_code: String::new(),
            country_iso2: info.country_iso2.clone(),
            phone: None,
            email: None,
            website: None,
            remit_to_note: None,
            logo_base64: None,
            show_barcode: false,
            multi_entity_group_id: Some(opts.sandbox_id.clone()),
        });
        let mut co_ev = EventEnvelope::new(
            info.company_code.clone(),
            None,
            HANA_ACTOR,
            HANA_WRITER,
            "company",
            info.company_code.as_str(),
            "company.created",
            json!({
                "company_code": info.company_code.as_str(),
                "legal_name": info.legal_name,
                "functional_currency": info.currency.as_str(),
                "fiscal_year_variant": info.fiscal_year_variant,
                "fiscal_year_start_month": fy_start_month,
                "business_profile": "enterprise_mfg",
                "erp_origin": "sap_s4_hana",
                "tenant_slug": opts.sandbox_id,
            }),
        )
        .with_occurred_at(as_of_ts)
        .with_correlation(&run_id);
        co_ev.id = deterministic_hana_event_id(
            &opts.sandbox_id,
            &opts.mandt,
            info.company_code.as_str(),
            "T001",
            info.company_code.as_str(),
            "company.created",
        );
        company_events.push(co_ev);
    }

    let mut master_plants: Vec<PlantRecord> = Vec::new();
    for p in topology.plants.values() {
        let tz = timezone_for_country(&p.country_iso2);
        let cal_code = if !p.factory_calendar.trim().is_empty() {
            p.factory_calendar.trim().to_string()
        } else {
            format!("{}-STD", p.country_iso2)
        };
        master_plants.push(PlantRecord {
            plant_id: p.plant_id.clone(),
            company: p.company_code.clone(),
            name: p.name.clone(),
            address: PostalAddress {
                street: String::new(),
                street2: None,
                city: p.city.clone(),
                state: String::new(),
                postal_code: String::new(),
                country_iso2: p.country_iso2.clone(),
            },
            country_iso2: p.country_iso2.clone(),
            timezone: tz.to_string(),
            calendar_code: cal_code,
        });
    }

    // COA accounts: key SKA1 & SKAT strictly by (KTOPL, SAKNR) + SPRAS preference,
    // and honor SKB1.MITKZ ('D' AR / 'K' AP / 'A' AA) dynamically!
    let mut skat_by_ktopl_saknr: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut skat_preferred: BTreeSet<(String, String)> = BTreeSet::new();
    let mut skat_fallback_by_saknr: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("SKAT") {
        let ktopl = col(r, "KTOPL").to_ascii_uppercase();
        let s = strip_alpha_zeros(col(r, "SAKNR"));
        let spras = col_any(r, &["SPRAS", "LANGU"]);
        let txt = opt_col_any(r, &["TXT50", "TXT20"]);
        if !s.is_empty()
            && let Some(t) = txt
        {
            let key = (ktopl, s.clone());
            let pref = is_preferred_sap_language(spras);
            if pref || !skat_preferred.contains(&key) {
                if pref {
                    skat_preferred.insert(key.clone());
                }
                skat_by_ktopl_saknr.insert(key, t.clone());
                skat_fallback_by_saknr.entry(s).or_insert(t);
            }
        }
    }
    let mut ska1_by_ktopl_saknr: BTreeMap<(String, String), (String, String, String)> = BTreeMap::new();
    let mut ska1_fallback_by_saknr: BTreeMap<String, (String, String, String)> = BTreeMap::new();
    for r in get_rows("SKA1") {
        let ktopl = col(r, "KTOPL").to_ascii_uppercase();
        let s = strip_alpha_zeros(col(r, "SAKNR"));
        if !s.is_empty() {
            let meta = (
                col(r, "XBILK").to_string(),
                col(r, "KTOKS").to_string(),
                col(r, "GVTYP").to_string(),
            );
            ska1_by_ktopl_saknr.insert((ktopl, s.clone()), meta.clone());
            ska1_fallback_by_saknr.entry(s).or_insert(meta);
        }
    }

    let mut master_accounts: Vec<UpsertAccountInput> = Vec::new();
    for r in get_rows("SKB1") {
        let bukrs = col(r, "BUKRS");
        let saknr = strip_alpha_zeros(col(r, "SAKNR"));
        if bukrs.is_empty() || saknr.is_empty() {
            continue;
        }
        let co = CompanyCode::new(bukrs);
        let ktopl = topology
            .companies
            .get(&co)
            .map(|c| c.chart_of_accounts.trim().to_ascii_uppercase())
            .unwrap_or_default();
        let (xbilk, ktoks, gvtyp) = ska1_by_ktopl_saknr
            .get(&(ktopl.clone(), saknr.clone()))
            .or_else(|| ska1_fallback_by_saknr.get(&saknr))
            .cloned()
            .unwrap_or_default();
        let name = skat_by_ktopl_saknr
            .get(&(ktopl, saknr.clone()))
            .or_else(|| skat_fallback_by_saknr.get(&saknr))
            .cloned()
            .unwrap_or_else(|| format!("SAP Account {saknr}"));
        let mitkz = col(r, "MITKZ").to_ascii_uppercase();
        match mitkz.as_str() {
            "D" => {
                recon_ar_sets
                    .entry(bukrs.to_string())
                    .or_default()
                    .insert(saknr.clone());
            }
            "K" => {
                recon_ap_sets
                    .entry(bukrs.to_string())
                    .or_default()
                    .insert(saknr.clone());
            }
            _ => {}
        }
        let acct_type = classify_sap_account(&saknr, &xbilk, &ktoks, &gvtyp);
        let is_control = matches!(mitkz.as_str(), "D" | "K" | "A")
            || matches!(saknr.as_str(), "1200" | "1250" | "2100" | "2110" | "2300");
        let role = match mitkz.as_str() {
            "D" => Some("accounts_receivable".to_string()),
            "K" => Some("accounts_payable".to_string()),
            "A" => Some("fixed_assets".to_string()),
            _ => None,
        };
        master_accounts.push(UpsertAccountInput {
            code: AccountCode::new(&saknr),
            company: co,
            name,
            account_type: acct_type,
            parent_code: None,
            role,
            tax_line_hint: None,
            is_control,
            is_active: true,
        });
    }

    let recon_accounts_ar: BTreeMap<String, Vec<String>> = recon_ar_sets
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect();
    let recon_accounts_ap: BTreeMap<String, Vec<String>> = recon_ap_sets
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect();

    // Customers (KNA1 + KNB1 + ADRNR/ADDRNUMBER + ADRC + ADR2 + ADR6!)
    let mut master_customers: Vec<CustomerRecord> = Vec::new();
    for r in get_rows("KNA1") {
        if col(r, "LOEVM").eq_ignore_ascii_case("X") {
            continue;
        }
        let kunnr = col(r, "KUNNR");
        if kunnr.is_empty() {
            continue;
        }
        let addr = col_any(r, &["ADRNR", "ADDRNUMBER"]);
        let adrc = adrc_by_addr.get(addr);
        let bp_email = email_by_addr
            .get(addr)
            .cloned()
            .or_else(|| opt_col(r, "SMTP_ADDR"));
        let phone = opt_col(r, "TELF1")
            .or_else(|| phone_by_addr.get(addr).cloned())
            .or_else(|| adrc.and_then(|a| a.5.clone()));
        let country = opt_col(r, "LAND1")
            .or_else(|| adrc.map(|a| a.4.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        // Resolve company code from KNB1 first, then topology country match, then BKQ legacy fallback
        let co = knb1_by_kunnr
            .get(kunnr)
            .and_then(|list| list.first())
            .map(|(b, _, _)| CompanyCode::new(b))
            .filter(|c| topology.companies.contains_key(c))
            .or_else(|| {
                topology
                    .companies
                    .values()
                    .find(|c| c.country_iso2.eq_ignore_ascii_case(&country))
                    .map(|c| c.company_code.clone())
            })
            .or_else(|| {
                let candidate = match country.as_str() {
                    "DE" | "NO" | "NL" | "GB" => CompanyCode::new("2000"),
                    "JP" => CompanyCode::new("3000"),
                    _ => default_company.clone(),
                };
                if topology.companies.contains_key(&candidate) {
                    Some(candidate)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| default_company.clone());
        let street = opt_col(r, "STRAS")
            .or_else(|| adrc.map(|a| a.0.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let city = opt_col(r, "ORT01")
            .or_else(|| adrc.map(|a| a.1.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let state = opt_col(r, "REGIO")
            .or_else(|| adrc.map(|a| a.2.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let postal = opt_col(r, "PSTLZ")
            .or_else(|| adrc.map(|a| a.3.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let bp_p = bp_by_cust.get(kunnr).map(String::as_str).unwrap_or(kunnr);

        master_customers.push(CustomerRecord {
            id: CustomerId::new(kunnr),
            company: co,
            code: kunnr.to_string(),
            name: opt_col(r, "NAME1").unwrap_or_else(|| kunnr.to_string()),
            email: bp_email,
            phone,
            sms_opt_in: false,
            billing_address: Some(PostalAddress {
                street,
                street2: None,
                city,
                state,
                postal_code: postal,
                country_iso2: country,
            }),
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: ukm_by_partner_sgm
                .iter()
                .find(|((p, _), _)| p == bp_p || p == kunnr)
                .map(|(_, (lim, _))| *lim),
            tax_exempt: false,
            exemption_cert_no: None,
            saved_payment_ref: None,
            properties: Vec::new(),
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        });
    }

    // Vendors (LFA1 + LFB1 + LFM1 + ADRNR/ADDRNUMBER + ADRC + ADR2 + ADR6!)
    let subcon_vendors_from_pos: BTreeSet<String> = purchase_orders
        .iter()
        .filter(|p| p.lines.iter().any(|l| l.is_subcontract))
        .map(|p| p.vendor_id.clone())
        .chain(
            purchasing_info_records
                .iter()
                .filter(|pir| pir.is_subcontract)
                .map(|pir| pir.vendor_id.clone()),
        )
        .collect();
    let mut master_vendors: Vec<VendorRecord> = Vec::new();
    for r in get_rows("LFA1") {
        if col(r, "LOEVM").eq_ignore_ascii_case("X") {
            continue;
        }
        let lifnr = col(r, "LIFNR");
        if lifnr.is_empty() {
            continue;
        }
        let addr = col_any(r, &["ADRNR", "ADDRNUMBER"]);
        let adrc = adrc_by_addr.get(addr);
        let country = opt_col(r, "LAND1")
            .or_else(|| adrc.map(|a| a.4.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let co = lfb1_by_lifnr
            .get(lifnr)
            .and_then(|list| list.first())
            .map(|(b, _, _)| CompanyCode::new(b))
            .filter(|c| topology.companies.contains_key(c))
            .or_else(|| {
                topology
                    .companies
                    .values()
                    .find(|c| c.country_iso2.eq_ignore_ascii_case(&country))
                    .map(|c| c.company_code.clone())
            })
            .or_else(|| {
                let candidate = match country.as_str() {
                    "DE" | "CZ" | "NO" => CompanyCode::new("2000"),
                    "JP" => CompanyCode::new("3000"),
                    _ => default_company.clone(),
                };
                if topology.companies.contains_key(&candidate) {
                    Some(candidate)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| default_company.clone());
        let ccy = lfm1_ccy_by_lifnr
            .get(lifnr)
            .copied()
            .unwrap_or_else(|| topology.currency_for_company(&co));
        let street = opt_col(r, "STRAS")
            .or_else(|| adrc.map(|a| a.0.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let city = opt_col(r, "ORT01")
            .or_else(|| adrc.map(|a| a.1.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let state = opt_col(r, "REGIO")
            .or_else(|| adrc.map(|a| a.2.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let postal = opt_col(r, "PSTLZ")
            .or_else(|| adrc.map(|a| a.3.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_default();
        let phone = opt_col(r, "TELF1")
            .or_else(|| phone_by_addr.get(addr).cloned())
            .or_else(|| adrc.and_then(|a| a.5.clone()));
        master_vendors.push(VendorRecord {
            id: VendorId::new(lifnr),
            company: co,
            code: lifnr.to_string(),
            name: opt_col(r, "NAME1").unwrap_or_else(|| lifnr.to_string()),
            email: email_by_addr.get(addr).cloned().or_else(|| opt_col(r, "SMTP_ADDR")),
            phone,
            address: Some(PostalAddress {
                street,
                street2: None,
                city,
                state,
                postal_code: postal,
                country_iso2: country,
            }),
            currency: ccy,
            payment_terms_days: 30,
            tax_id_tin: opt_col_any(r, &["STCEG", "STCD1", "STCD2", "STCD3"]),
            legal_entity_type: None,
            track_1099: false,
            form_1099_type: bomcad_master::Form1099Type::None,
            default_expense_account: None,
            is_subcontractor: subcon_vendors_from_pos.contains(lifnr)
                || lifnr.contains("COAT")
                || lifnr.contains("SUB"),
            intercompany_partner: opt_col(r, "VBUND").map(CompanyCode::new),
        });
    }

    // Items (MARA + MARC + MBEW + MARM + DMS)
    let mut master_items: Vec<ItemRecord> = Vec::new();
    for (matnr, mr) in &mara_by_matnr {
        if col(mr, "LVORM").eq_ignore_ascii_case("X") {
            continue;
        }
        let mtart = col(mr, "MTART");
        let base_unit = uom_resolver.resolve(col(mr, "MEINS"));
        let desc = makt_by_matnr
            .get(matnr)
            .cloned()
            .or_else(|| opt_col(mr, "MAKTX"))
            .unwrap_or_else(|| matnr.clone());
        let is_phantom = phantom_matnrs.contains(matnr);
        let mut plant_mrp = BTreeMap::new();
        let mut primary_co = default_company.clone();
        let mut std_cost = Decimal::ZERO;
        if let Some(m_rows) = marc_by_matnr.get(matnr) {
            for (idx, cr) in m_rows.iter().enumerate() {
                if col(cr, "LVORM").eq_ignore_ascii_case("X") {
                    continue;
                }
                let werks = col(cr, "WERKS");
                let co = topology
                    .company_for_plant(werks)
                    .unwrap_or_else(|| default_company.clone());
                if idx == 0 {
                    primary_co = co;
                }
                if std_cost.is_zero()
                    && let Some((uc, _, _, _)) = mbew_cost_by_key.get(&(matnr.clone(), werks.to_string()))
                {
                    std_cost = *uc;
                }
                let sp = match col(cr, "SOBSL") {
                    "30" => SpecialProcurement::Subcontract30,
                    "40" => SpecialProcurement::StoTransfer40,
                    "50" => SpecialProcurement::Phantom50,
                    _ => SpecialProcurement::None,
                };
                let dismm = match col(cr, "DISMM") {
                    "VB" => MrpType::VB,
                    "ND" => MrpType::ND,
                    _ => MrpType::PD,
                };
                let min_lot = parse_sap_decimal(col(cr, "BSTMI")).ok().filter(|d| *d > Decimal::ZERO);
                let max_lot = parse_sap_decimal(col(cr, "BSTMA")).ok().filter(|d| *d > Decimal::ZERO);
                let rounding = parse_sap_decimal(col(cr, "BSTRF")).ok().filter(|d| *d > Decimal::ZERO);
                let reorder = parse_sap_decimal(col(cr, "MINBE")).ok().filter(|d| *d > Decimal::ZERO);
                let max_stock = parse_sap_decimal(col(cr, "MABST")).ok().filter(|d| *d > Decimal::ZERO);
                plant_mrp.insert(
                    werks.to_string(),
                    PlantMrpSettings {
                        mrp_type: dismm,
                        mrp_controller: col(cr, "DISPO").to_string(),
                        safety_stock: parse_sap_decimal(col(cr, "EISBE")).unwrap_or(Decimal::ZERO),
                        lead_time_days: col(cr, "PLIFZ").parse::<u32>().unwrap_or(0),
                        special_procurement: sp,
                        min_lot_size: min_lot,
                        max_lot_size: max_lot,
                        rounding_value: rounding,
                        reorder_point: reorder,
                        max_stock_level: max_stock,
                        ..PlantMrpSettings::default()
                    },
                );
            }
        }
        let cad_file = dms_documents
            .iter()
            .find(|d| d.linked_object_key == *matnr && d.is_released && d.dokar == "STP")
            .map(|d| format!("{}-v{}.step", d.doknr, d.dokvr));
        let total_shelf = opt_col(mr, "MHDHB").and_then(|s| s.parse::<u32>().ok());
        master_items.push(ItemRecord {
            id: PartId::new(matnr),
            company: primary_co,
            sku: matnr.clone(),
            name: desc.clone(),
            description: desc,
            kind: item_kind_for_sap(mtart, is_phantom),
            base_unit,
            uom_conversions: marm_by_matnr.get(matnr).cloned().unwrap_or_default(),
            standard_unit_cost_6dp: std_cost,
            default_sell_price: Decimal::ZERO,
            revenue_account: Some(AccountCode::new(accounts::PRODUCT_REVENUE)),
            cogs_account: Some(AccountCode::new(accounts::COGS)),
            inventory_account: Some(inventory_class_for_mtart(mtart).inventory_account()),
            service_tax_category: None,
            cad_part_id: Some(matnr.clone()),
            cad_file,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: total_shelf,
            valuation_method: None,
            plant_mrp,
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        });
    }

    // BOMs (STKO + STAS + STPO — skipping inactive STLST & STAS-deleted items!)
    let mut master_boms: Vec<BomRecord> = Vec::new();
    for r in get_rows("STKO") {
        let stlnr = col(r, "STLNR").to_string();
        let stlal = opt_col(r, "STLAL").unwrap_or_else(|| "01".to_string());
        if inactive_boms.contains(&(stlnr.clone(), stlal.clone())) {
            continue;
        }
        let (parent_matnr, werks) = mast_by_stlnr_stlal
            .get(&(stlnr.clone(), stlal.clone()))
            .or_else(|| mast_by_stlnr.get(&stlnr))
            .cloned()
            .unwrap_or_else(|| (strip_alpha_zeros(col(r, "MATNR")), col(r, "WERKS").to_string()));
        if stlnr.is_empty() || parent_matnr.is_empty() {
            continue;
        }
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| default_company.clone());
        let active_stas = stas_active_nodes.get(&(stlnr.clone(), stlal.clone()));
        let has_stas = stas_stlnrs.contains(&stlnr);
        let lines: Vec<BomLineRecord> = bom_lines_by_stlnr
            .get(&stlnr)
            .map(|items| {
                items
                    .iter()
                    .filter(|(stlkn_opt, _)| {
                        if !has_stas {
                            return true;
                        }
                        match (stlkn_opt, active_stas) {
                            (Some(kn), Some(set)) => set.contains(kn),
                            (None, _) => true,
                            (Some(_), None) => false,
                        }
                    })
                    .map(|(_, rec)| rec.clone())
                    .collect()
            })
            .unwrap_or_default();

        master_boms.push(BomRecord {
            id: format!("BOM-{stlnr}-{stlal}"),
            company: co,
            plant_id: PlantId::new(&werks),
            parent_item_id: PartId::new(&parent_matnr),
            revision: Revision::new("01"),
            alt_bom: stlal,
            valid_from: parse_sap_opt_date(col(r, "DATUV"))?,
            valid_to: parse_sap_opt_date(col(r, "DATUB"))?,
            base_qty: parse_sap_decimal(col(r, "BMENG"))
                .ok()
                .filter(|d| *d > Decimal::ZERO)
                .unwrap_or(Decimal::ONE),
            lines,
        });
    }

    // Routings (MAPL + PLKO + PLAS + PLPO [ARBID -> ARBPL, VGE01/02 time units, BMSCH base qty, STEUS!])
    let mut mapl_by_plnnr: BTreeMap<String, (String, String)> = BTreeMap::new();
    for r in get_rows("MAPL") {
        let plnnr = col(r, "PLNNR");
        if !plnnr.is_empty() {
            mapl_by_plnnr.insert(
                plnnr.to_string(),
                (strip_alpha_zeros(col(r, "MATNR")), col(r, "WERKS").to_string()),
            );
        }
    }
    let mut plas_deleted: BTreeSet<(String, String)> = BTreeSet::new();
    for r in get_rows("PLAS") {
        if col(r, "LOEKZ").eq_ignore_ascii_case("X") {
            let plnnr = col(r, "PLNNR").to_string();
            let plnkn = col(r, "PLNKN").to_string();
            if !plnnr.is_empty() && !plnkn.is_empty() {
                plas_deleted.insert((plnnr, plnkn));
            }
        }
    }
    let mut plpo_by_plnnr: BTreeMap<String, Vec<RoutingOpRecord>> = BTreeMap::new();
    for r in get_rows("PLPO") {
        if col(r, "LOEKZ").eq_ignore_ascii_case("X") {
            continue;
        }
        let plnnr = col(r, "PLNNR").to_string();
        let plnkn = col(r, "PLNKN").to_string();
        if !plnkn.is_empty() && plas_deleted.contains(&(plnnr.clone(), plnkn)) {
            continue;
        }
        let vornr = col(r, "VORNR").trim_start_matches('0').parse::<u32>().unwrap_or(10);
        let setup_raw = parse_sap_decimal(col(r, "VGW01")).unwrap_or(Decimal::ZERO);
        let run_raw = parse_sap_decimal(col(r, "VGW02")).unwrap_or(Decimal::ZERO);
        let setup_min = convert_sap_time_to_minutes(setup_raw, col(r, "VGE01"));
        let bmsch = parse_sap_decimal(col(r, "BMSCH"))
            .ok()
            .filter(|d| *d > Decimal::ZERO)
            .unwrap_or(Decimal::ONE);
        let run_min_per_unit = (convert_sap_time_to_minutes(run_raw, col(r, "VGE02")) / bmsch)
            .round_dp(4)
            .normalize();
        let steus = col(r, "STEUS").to_ascii_uppercase();
        let is_outside = steus == "PP02" || steus == "PP04";
        plpo_by_plnnr.entry(plnnr).or_default().push(RoutingOpRecord {
            op_seq: vornr,
            name: opt_col(r, "LTXA1").unwrap_or_else(|| format!("Op {vornr}")),
            work_center_id: resolve_wc_id(r),
            setup_minutes: setup_min,
            run_minutes_per_unit: run_min_per_unit,
            is_outside_process: is_outside,
            subcontract_vendor_id: None,
            outside_min_lot_charge: None,
            outside_per_unit_charge: None,
            inspection_plan_id: None,
        });
    }
    let mut master_routings: Vec<RoutingRecord> = Vec::new();
    for r in get_rows("PLKO") {
        let plnnr = col(r, "PLNNR").to_string();
        if plnnr.is_empty() {
            continue;
        }
        let (matnr, werks) = mapl_by_plnnr
            .get(&plnnr)
            .cloned()
            .unwrap_or_else(|| (strip_alpha_zeros(col(r, "MATNR")), col(r, "WERKS").to_string()));
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| default_company.clone());
        master_routings.push(RoutingRecord {
            id: format!("RTG-{plnnr}"),
            company: co,
            plant_id: PlantId::new(&werks),
            item_id: PartId::new(&matnr),
            revision: Revision::new("01"),
            ops: plpo_by_plnnr.get(&plnnr).cloned().unwrap_or_default(),
        });
    }

    let dual_write_counts = DualWriteCounts {
        companies: master_companies.len(),
        plants: master_plants.len(),
        accounts: master_accounts.len(),
        business_partners: bp_views.len(),
        customers: master_customers.len(),
        vendors: master_vendors.len(),
        items: master_items.len(),
        boms: master_boms.len(),
        routings: master_routings.len(),
        work_centers: master_work_centers.len(),
        fixed_assets: master_fixed_assets.len(),
        sales_orders: master_sales_orders.len(),
        purchase_orders: master_purchase_orders.len(),
        work_orders: master_work_orders.len(),
        stock_events: stock_events.len(),
        journal_entries_0l,
        journal_entries_2l,
        lineage_records: lineage_records.len(),
        custom_table_rows: custom_table_rows.len(),
    };

    let report = HanaImportReport {
        run_id: run_id.clone(),
        sandbox_id: opts.sandbox_id.clone(),
        source_kind: source.source_kind(),
        source_label: source.source_label(),
        mandt: opts.mandt.clone(),
        as_of_date: opts.as_of_date,
        pii_masked: opts.mask_pii,
        committed: opts.commit,
        imported_at,
        scorecard,
        dual_write_counts,
        checksums,
    };

    if !opts.commit {
        return Ok(report);
    }

    // 15. Build ALL 11 typed domain projections and commit MasterStore + EventStore +
    //     HanaSandboxStore + hana_baseline_master_snapshot inside ONE SINGLE ATOMIC TX!
    let basis_proj = HanaBasisOrgProjection {
        mandt: opts.mandt.clone(),
        as_of_date: opts.as_of_date,
        client_info: topology.client_info.clone(),
        ledgers: topology.ledgers.clone(),
        group_currency: topology.group_currency,
        topology: topology.clone(),
        tcurx: tcurx.entries().clone(),
        fx_rates,
        cost_centers,
        profit_centers,
        wbs_elements,
    };
    let bp_proj = HanaBusinessPartnerProjection { partners: bp_views };
    let sd_proj = HanaSalesSdProjection {
        orders: sd_orders,
        deliveries,
        billing_docs,
        billing_plans,
        customer_sales_areas,
    };
    let mmbe_proj = HanaInventoryMmbeProjection {
        as_of_date: Some(opts.as_of_date),
        stock_rows,
        inspection_lots,
    };
    let mrp_proj = HanaMrpBomProjection {
        bom_edges,
        quota_arrangements,
        source_lists,
        plant_materials,
        marm_conversions,
        purchase_requisitions,
        planned_orders,
        pir_forecasts,
        purchasing_info_records,
        in_transit_stock,
    };
    let procure_proj = HanaProcureMmProjection {
        purchase_orders,
        subcontract_reconciliations,
    };
    let finance_proj = HanaFinanceProjection {
        acdoca_lines: acdoca_views,
        miro_invoices,
        fixed_assets,
        material_ledger,
        recon_accounts_ar,
        recon_accounts_ap,
        bkpf_headers_count: bkpf_by_key.len(),
        group_currency: topology.group_currency,
    };
    let plm_proj = HanaEngineeringPlmProjection {
        change_masters,
        production_orders,
        dms_documents,
        classifications,
        plant_status_rules: topology.material_statuses.values().cloned().collect(),
        material_plant_statuses,
    };
    let treasury_proj = HanaTreasuryProjection {
        bank_statements,
        payment_runs,
        cash_flows,
        vat_codes: topology.tax_codes.clone(),
        ob52_periods: topology.ob52_periods.clone(),
        fyv_rules: topology.fyv_definitions.values().cloned().collect(),
    };
    let change_audit_proj = HanaChangeAuditProjection {
        changes: change_audit_entries,
    };
    let ops_wm_pm_qm_proj = HanaOpsWmPmQmProjection {
        wm_quants,
        equipment,
        maintenance_orders,
        quality_notifications,
    };

    let mut all_events = Vec::with_capacity(
        company_events.len()
            + stock_events.len()
            + journal_events.len()
            + po_events.len()
            + so_events.len()
            + wo_events.len(),
    );
    all_events.extend(company_events);
    all_events.extend(stock_events);
    all_events.extend(journal_events);
    all_events.extend(po_events);
    all_events.extend(so_events);
    all_events.extend(wo_events);

    // SINGLE ATOMIC SQLITE WRITER TRANSACTION across MasterStore + EventStore + HanaSandboxStore!
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        HanaSandboxStore::init_schema(tx)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;

        for c in &master_companies {
            upsert_master(tx, c).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for p in &master_plants {
            upsert_master(tx, p).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for acct in &master_accounts {
            MasterStore::upsert_account(tx, acct)?;
        }
        for cust in &master_customers {
            upsert_master(tx, cust)
                .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for vend in &master_vendors {
            upsert_master(tx, vend)
                .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for item in &master_items {
            upsert_master(tx, item)
                .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for bom in &master_boms {
            upsert_master(tx, bom)
                .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for wc in &master_work_centers {
            upsert_master(tx, wc).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for rtg in &master_routings {
            upsert_master(tx, rtg)
                .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for so in &master_sales_orders {
            upsert_master(tx, so).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for po in &master_purchase_orders {
            upsert_master(tx, po).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for wo in &master_work_orders {
            upsert_master(tx, wo).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for fa in &master_fixed_assets {
            upsert_master(tx, fa).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }

        // Append ALL canonical EventStore events inside the SAME writer transaction!
        if !all_events.is_empty() {
            TenantDb::append_events_in_tx(tx, &all_events)?;
        }
        let baseline_max_seq: i64 =
            tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| r.get(0))?;

        // Snapshot baseline MasterStore state for full 3-store `reset_to_snapshot`!
        TenantDb::capture_hana_baseline_master_snapshot_in_tx(tx, &opts.sandbox_id)?;

        HanaSandboxStore::save_run_with_baseline(
            tx,
            &report,
            baseline_max_seq,
            cfg.source_locator.as_deref(),
            cfg.schema.as_deref(),
        )
        .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::insert_lineage_records(tx, &run_id, &lineage_records)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::insert_custom_table_rows(tx, &run_id, &custom_table_rows)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;

        HanaSandboxStore::save_domain_projection(
            tx,
            &run_id,
            domain_keys::BASIS_ORG,
            &basis_proj,
            true,
        )
        .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(
            tx,
            &run_id,
            domain_keys::BUSINESS_PARTNERS,
            &bp_proj,
            true,
        )
        .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(tx, &run_id, domain_keys::SALES_SD, &sd_proj, true)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(
            tx,
            &run_id,
            domain_keys::INVENTORY_MMBE,
            &mmbe_proj,
            true,
        )
        .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(tx, &run_id, domain_keys::MRP_BOM, &mrp_proj, true)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(
            tx,
            &run_id,
            domain_keys::PROCURE_MM,
            &procure_proj,
            true,
        )
        .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(
            tx,
            &run_id,
            domain_keys::FINANCE_FI,
            &finance_proj,
            true,
        )
        .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(
            tx,
            &run_id,
            domain_keys::ENGINEERING_PLM,
            &plm_proj,
            true,
        )
        .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(
            tx,
            &run_id,
            domain_keys::TREASURY_FI,
            &treasury_proj,
            true,
        )
        .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(
            tx,
            &run_id,
            domain_keys::CHANGE_AUDIT,
            &change_audit_proj,
            true,
        )
        .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(
            tx,
            &run_id,
            domain_keys::OPS_WM_PM_QM,
            &ops_wm_pm_qm_proj,
            true,
        )
        .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;

        Ok(())
    })?;

    db.set_tenant_metadata(Some(&opts.sandbox_id), Some("enterprise_mfg"))?;

    Ok(report)
}

fn derive_lineage_entity_id(table: &str, row: &HanaRow, sap_key: &str) -> String {
    match table {
        "MARA" | "MAKT" | "MARC" | "MBEW" | "MARM" => {
            let m = strip_alpha_zeros(col(row, "MATNR"));
            if !m.is_empty() { m } else { sap_key.to_string() }
        }
        "VBAK" | "VBAP" | "VBEP" | "VBPA" | "VBKD" | "VBRK" | "VBRP" | "LIKP" | "LIPS" => {
            let v = col(row, "VBELN");
            if !v.is_empty() { v.to_string() } else { sap_key.to_string() }
        }
        "EKKO" | "EKPO" | "EKET" | "EKBE" => {
            let e = col(row, "EBELN");
            if !e.is_empty() { e.to_string() } else { sap_key.to_string() }
        }
        "AUFK" | "AFKO" | "AFPO" | "AFVC" | "AFRU" | "RESB" | "AFIH" => {
            let a = col(row, "AUFNR");
            if !a.is_empty() { a.to_string() } else { sap_key.to_string() }
        }
        "ACDOCA" | "BKPF" => {
            let b = col(row, "BELNR");
            if !b.is_empty() { b.to_string() } else { sap_key.to_string() }
        }
        "BUT000" | "BUT100" | "BUT020" | "BUT0BK" | "DFKKBPTAXNUM" | "CVI_CUST_LINK"
        | "CVI_VEND_LINK" => {
            let p = col(row, "PARTNER");
            if !p.is_empty() {
                if p.starts_with("BP-") { p.to_string() } else { format!("BP-{p}") }
            } else {
                sap_key.to_string()
            }
        }
        "ANLA" | "ANLB" | "ANLC" | "ANLZ" => {
            let a = col(row, "ANLN1");
            if !a.is_empty() { a.to_string() } else { sap_key.to_string() }
        }
        "AENR" | "AEOI" => {
            let a = col(row, "AENNR");
            if !a.is_empty() { a.to_string() } else { sap_key.to_string() }
        }
        "DRAW" | "DRAD" | "DRAT" => {
            let d = col(row, "DOKNR");
            if !d.is_empty() { d.to_string() } else { sap_key.to_string() }
        }
        "CDHDR" | "CDPOS" => {
            let c = col(row, "CHANGENR");
            if !c.is_empty() { c.to_string() } else { sap_key.to_string() }
        }
        "QMEL" | "QMFE" => {
            let q = col(r_row(row), "QMNUM");
            if !q.is_empty() { q.to_string() } else { sap_key.to_string() }
        }
        _ => sap_key.to_string(),
    }
}

#[inline]
fn r_row(row: &HanaRow) -> &HanaRow {
    row
}

fn derive_lineage_scaling_note(
    table: &str,
    row: &HanaRow,
    tcurx: &TcurxTable,
    topology: &SapOrgTopology,
) -> Option<String> {
    match table {
        "ACDOCA" => {
            let co = CompanyCode::new(col(row, "RBUKRS"));
            let ccy = Currency::new(col(row, "RHCUR"))
                .unwrap_or_else(|_| topology.currency_for_company(&co));
            tcurx.scale_str(col(row, "HSL"), ccy).ok().and_then(|s| s.scaling_note)
        }
        "EKPO" => {
            let co = topology
                .company_for_plant(col(row, "WERKS"))
                .unwrap_or_else(|| CompanyCode::new("1000"));
            let ccy = Currency::new(col(row, "WAERS"))
                .unwrap_or_else(|_| topology.currency_for_company(&co));
            tcurx.scale_str(col(row, "NETPR"), ccy).ok().and_then(|s| s.scaling_note)
        }
        "EKBE" => {
            let ccy = Currency::new(col(row, "WAERS")).ok()?;
            let amt = col_any(row, &["WRBTR", "DMBTR"]);
            tcurx.scale_str(amt, ccy).ok().and_then(|s| s.scaling_note)
        }
        _ => None,
    }
}
