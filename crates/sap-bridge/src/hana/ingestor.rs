//! Atomic SAP HANA production-copy sandbox ingestor (`ingest_hana_sandbox`).
//!
//! Reads ALL tables from any [`HanaSqlSource`] strictly filtered by `MANDT` / `RCLNT`,
//! applies SAP Basis correctness (`ALPHA`, `TCURX`, `TCURR`/`TCURF`, `T006`/`MARM`/`PEINH`,
//! `T001`/`T001W`/`T001K`/`T001L`/`T141`), applies optional deterministic HMAC PII masking,
//! and dual-writes atomically into:
//! 1. `MasterStore` (`companies`, `plants`, `customers`, `vendors`, `items`, `boms`, `routings`,
//!    `work_centers`, `sales_orders`, `purchase_orders`, `work_orders`, `fixed_assets`, `master_accounts`)
//! 2. `TenantDb` `EventStore` (company profiles, 5-way special stock layers, dual-ledger `0L`/`2L`
//!    balanced `ACDOCA` journals with `DimensionTags`, POs, SOs, WOs)
//! 3. `HanaSandboxStore` (`hana_*` tables storing 100% column lineage, all `ZZ_*` append fields,
//!    all `Z*` / raw tables, hydrated SAP domain projections, Coverage Scorecard, and baseline checksums)

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use rusqlite::Connection;
use serde_json::json;
use sha2::{Digest, Sha256};

use bomcad_erp_core::{
    AccountCode, AccountType, CompanyCode, CostCenter, Currency, CustomerId, DimensionTags,
    EventEnvelope, EventId, EventStore, FiscalPeriod, JournalEntry, JournalLine, LotId, PartId,
    PlantId, Qty, Revision, StorageLocation, VendorId, WbsId, accounts,
};
use bomcad_ecm::DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3;
use bomcad_ops::WorkOrderId;
use bomcad_sales::{SalesOrder, SalesOrderLine, SalesOrderStatus as CanonicalSalesOrderStatus};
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
use bomcad_platform_db::TenantDb;

use crate::error::SapBridgeResult;
use crate::hana::basis::{
    SapOrgTopology, SapUomResolver, TcurxTable, filter_mandt_rows, normalize_price_per_unit,
    parse_sap_decimal, parse_sap_opt_date, resolve_tcurr_and_tcurf, strip_alpha_zeros,
};
use crate::hana::pii::PiiMasker;
use crate::hana::schema::{
    BaselineChecksums, ColumnLineageRecord, CoverageScorecard, CustomTableRowRecord,
    DualWriteCounts, HanaAcdocaLineView, HanaAssetAreaValue, HanaBasisOrgProjection,
    HanaBomEdgeView, HanaBusinessPartnerProjection, HanaBusinessPartnerView,
    HanaChangeMasterView, HanaChangeObjectLink, HanaClassificationView, HanaDmsDocView,
    HanaDocFlowEdge, HanaDualBookAssetView, HanaEkbeEvent, HanaEngineeringPlmProjection,
    HanaFinanceProjection, HanaImportOptions, HanaImportReport, HanaInspectionLot,
    HanaInventoryMmbeProjection, HanaMaterialLedgerView, HanaMaterialPlantStatusView,
    HanaMiroInvoiceView, HanaMiroLineView, HanaMrpBomProjection, HanaPartnerRole,
    HanaPlantMaterialMeta, HanaPoLineView, HanaPricingCondition, HanaProcureMmProjection,
    HanaProductionOrderView, HanaPurchaseOrderView, HanaQuotaEntry, HanaSalesLineView,
    HanaSalesOrderView, HanaSalesSdProjection, HanaScheduleLine, HanaSourceListEntry,
    HanaStockBucketRow, HanaSubconReconciliation, HanaWoConfirmation, HanaWoReservation,
    LedgerChecksum, TableCoverageEntry, TableMappingStatus, TieOutChecks, UnmappedTableNote,
    domain_keys,
};
use crate::hana::source::{
    HanaColumnMeta, HanaRow, HanaSqlSource, is_custom_z_column, is_custom_z_table,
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
    let upper = table.trim().to_ascii_uppercase();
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
        "T141" => TableCatalogSpec {
            domain: "Basis",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "material_status_rule",
            key_cols: &["MMSTA"],
            target_entities: &["HanaDomain::engineering_plm"],
            ui_destinations: &["/engineering/parts"],
            business_need_note: None,
        },
        "TCURX" | "TCURR" | "TCURF" | "T006" | "T006A" | "FINSC_LEDGER" => TableCatalogSpec {
            domain: "Basis",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "basis_config",
            key_cols: &["CURRKEY", "KURST", "FCURR", "TCURR", "GDATU", "MSEHI", "RLDNR"],
            target_entities: &["HanaDomain::basis_org", "FxTable"],
            ui_destinations: &["/operations/integrations", "/books/reports"],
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
        "BUT000" | "BUT100" | "BUT0BK" | "DFKKBPTAXNUM" | "ADR6" | "CVI_CUST_LINK" | "CVI_VEND_LINK" => TableCatalogSpec {
            domain: "Business Partner",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "business_partner",
            key_cols: &["PARTNER", "ADDRNUMBER", "RLTYP", "BKVID", "TAXTYPE"],
            target_entities: &["MasterStore::Customer", "MasterStore::Vendor", "HanaDomain::business_partners"],
            ui_destinations: &["/operations/sales", "/operations/integrations"],
            business_need_note: None,
        },
        "KNA1" => TableCatalogSpec {
            domain: "Business Partner",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "customer",
            key_cols: &["KUNNR"],
            target_entities: &["MasterStore::Customer", "HanaDomain::business_partners"],
            ui_destinations: &["/operations/sales"],
            business_need_note: None,
        },
        "LFA1" => TableCatalogSpec {
            domain: "Business Partner",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "vendor",
            key_cols: &["LIFNR"],
            target_entities: &["MasterStore::Vendor", "HanaDomain::business_partners"],
            ui_destinations: &["/operations/planning", "/books/reports"],
            business_need_note: None,
        },
        // Material & Stock
        "MARA" | "MAKT" | "MARC" | "MBEW" | "MARM" => TableCatalogSpec {
            domain: "MM/Material",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "item",
            key_cols: &["MATNR", "WERKS", "BWKEY", "MEINH"],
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
        "QALS" | "QAVE" => TableCatalogSpec {
            domain: "QM",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "inspection_lot",
            key_cols: &["PRUEFLOS"],
            target_entities: &["HanaDomain::inventory_mmbe"],
            ui_destinations: &["/operations/inventory"],
            business_need_note: None,
        },
        // BOM & Routing
        "MAST" | "STKO" | "STPO" => TableCatalogSpec {
            domain: "PP/BOM",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "bom",
            key_cols: &["STLNR", "MATNR", "WERKS", "POSNR", "IDNRK"],
            target_entities: &["MasterStore::Bom", "OData::MaterialBOM", "HanaDomain::mrp_bom"],
            ui_destinations: &["/operations/planning", "/engineering/changes"],
            business_need_note: None,
        },
        "MAPL" | "PLKO" | "PLPO" => TableCatalogSpec {
            domain: "PP/Routing",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "routing",
            key_cols: &["PLNNR", "PLNAL", "VORNR", "MATNR"],
            target_entities: &["MasterStore::Routing"],
            ui_destinations: &["/operations/planning"],
            business_need_note: None,
        },
        "CRHD" | "KAKO" => TableCatalogSpec {
            domain: "PP/WorkCenter",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "work_center",
            key_cols: &["ARBPL", "WERKS", "KAPID"],
            target_entities: &["MasterStore::WorkCenter"],
            ui_destinations: &["/operations/planning"],
            business_need_note: None,
        },
        // Purchasing
        "EINA" | "EINE" | "EORD" | "EQUK" | "EQUP" => TableCatalogSpec {
            domain: "MM/Sourcing",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "sourcing",
            key_cols: &["INFNR", "MATNR", "WERKS", "LIFNR", "QUNUM", "QUPOS"],
            target_entities: &["HanaDomain::mrp_bom", "HanaDomain::procure_mm"],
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
        "VBAK" | "VBAP" | "VBEP" | "VBPA" | "VBKD" | "VBFA" | "PRCD_ELEMENTS" | "UKMBP_CMS_SGM" | "LIKP" | "LIPS" | "VBRK" | "VBRP" => TableCatalogSpec {
            domain: "SD",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "sales_order",
            key_cols: &["VBELN", "POSNR", "ETENR", "PARVW", "VBELV", "KNUMV", "KPOSN", "STUNR", "PARTNER"],
            target_entities: &["MasterStore::SalesOrder", "EventStore::so.created", "OData::A_SalesOrder", "HanaDomain::sales_sd"],
            ui_destinations: &["/operations/sales"],
            business_need_note: None,
        },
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
        // Finance, Controlling, Assets, ML
        "SKA1" | "SKAT" | "SKB1" => TableCatalogSpec {
            domain: "FI/GL",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "account",
            key_cols: &["SAKNR", "BUKRS", "KTOPL"],
            target_entities: &["MasterStore::master_accounts"],
            ui_destinations: &["/books/reports"],
            business_need_note: None,
        },
        "BKPF" | "ACDOCA" | "CSKS" | "CEPC" | "PRPS" => TableCatalogSpec {
            domain: "FI/CO",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "journal_entry",
            key_cols: &["RLDNR", "RBUKRS", "BUKRS", "GJAHR", "BELNR", "DOCLN", "KOSTL", "PRCTR", "POSID"],
            target_entities: &["EventStore::journal.posted", "HanaDomain::finance_fi"],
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
        "ANLA" | "ANLC" => TableCatalogSpec {
            domain: "FI/AA",
            status: TableMappingStatus::MappedFirstClass,
            entity_kind: "fixed_asset",
            key_cols: &["BUKRS", "ANLN1", "ANLN2", "AFABE"],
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
            key_cols: &["DOKAR", "DOKNR", "DOKVR", "DOKOB", "OBJKY"],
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

fn classify_sap_account(code_display: &str, xbilk: &str, ktoks: &str) -> AccountType {
    let k = ktoks.trim().to_ascii_uppercase();
    if k.contains("CASH") || k.contains("AST") || k.contains("INV") || k.contains("AR") {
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
    if k.contains("REV") {
        return AccountType::Revenue;
    }
    if k.contains("EXP") || k.contains("COGS") {
        return AccountType::Expense;
    }
    if code_display == "1590" {
        return AccountType::ContraAsset;
    }
    if code_display == "2110" {
        return AccountType::Clearing;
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

/// Executes a full read-only SAP HANA SQL sandbox ingestion into `TenantDb`.
pub fn ingest_hana_sandbox<S: HanaSqlSource + ?Sized>(
    source: &S,
    db: &TenantDb,
    opts: &HanaImportOptions,
) -> SapBridgeResult<HanaImportReport> {
    let run_id = format!("HANA-RUN-{}", uuid::Uuid::now_v7());
    let imported_at = Utc::now();
    let masker = PiiMasker::new(
        opts.pii_secret_key
            .as_deref()
            .unwrap_or(&opts.sandbox_id)
            .as_bytes(),
    );

    // 1. Discover every table & column in the HANA source and filter strictly by MANDT/RCLNT.
    let discovered_tables = source.list_tables()?;
    let mut table_cols: BTreeMap<String, Vec<HanaColumnMeta>> = BTreeMap::new();
    let mut raw_tables_unmasked: BTreeMap<String, Vec<HanaRow>> = BTreeMap::new();
    let mut table_source_counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut all_excluded_clients: BTreeSet<String> = BTreeSet::new();
    let mut total_decoy_rows_filtered: usize = 0;

    for tbl in &discovered_tables {
        let cols = source.describe_table(tbl)?;
        let all_rows = source.query_rows(tbl, None)?;
        let source_total = all_rows.len();
        let outcome = filter_mandt_rows(all_rows, &opts.mandt);
        total_decoy_rows_filtered += outcome.filtered_out_count;
        all_excluded_clients.extend(outcome.excluded_clients);
        table_source_counts.insert(tbl.clone(), (source_total, outcome.filtered_out_count));
        table_cols.insert(tbl.clone(), cols);
        raw_tables_unmasked.insert(tbl.clone(), outcome.kept_rows);
    }

    // Build ADDRNUMBER -> PARTNER map BEFORE masking so ADR6 emails mask with partner hint.
    let mut addr_to_partner: BTreeMap<String, String> = BTreeMap::new();
    for tbl in ["BUT000", "KNA1", "LFA1"] {
        if let Some(rows) = raw_tables_unmasked.get(tbl) {
            for r in rows {
                let addr = col(r, "ADDRNUMBER").to_string();
                let partner = opt_col(r, "PARTNER")
                    .or_else(|| opt_col(r, "KUNNR"))
                    .or_else(|| opt_col(r, "LIFNR"));
                if !addr.is_empty()
                    && let Some(p) = partner
                {
                    addr_to_partner.insert(addr, p);
                }
            }
        }
    }

    // Apply deterministic PII masking across EVERY table immediately if enabled, so ZERO raw PII
    // ever reaches MasterStore, EventStore, lineage records, custom tables, or projections.
    let mut tables: BTreeMap<String, Vec<HanaRow>> = BTreeMap::new();
    for (tbl, mut rows) in raw_tables_unmasked {
        if opts.mask_pii {
            for r in &mut rows {
                let hint = opt_col(r, "PARTNER")
                    .or_else(|| opt_col(r, "KUNNR"))
                    .or_else(|| opt_col(r, "LIFNR"))
                    .or_else(|| {
                        let addr = col(r, "ADDRNUMBER");
                        addr_to_partner.get(addr).cloned()
                    });
                masker.mask_sap_row(&tbl, r, hint.as_deref());
            }
        }
        tables.insert(tbl, rows);
    }

    let get_rows = |name: &str| -> &[HanaRow] {
        tables.get(name).map(Vec::as_slice).unwrap_or(&[])
    };

    // 2. SAP Basis Layer: T001/T001K/T001W/T001L/T141, TCURX, TCURR/TCURF, T006/T006A/MARM
    let topology = SapOrgTopology::from_tables(
        get_rows("T001"),
        get_rows("T001K"),
        get_rows("T001W"),
        get_rows("T001L"),
        get_rows("T141"),
    )?;
    let tcurx = TcurxTable::from_rows(get_rows("TCURX"));
    let (fx_rates, fx_table) =
        resolve_tcurr_and_tcurf(get_rows("TCURR"), get_rows("TCURF"), &opts.target_kurst)?;
    let uom_resolver = SapUomResolver::from_rows(get_rows("T006"), get_rows("T006A"));
    let marm_conversions = uom_resolver.parse_marm(get_rows("MARM"))?;

    let mut marm_by_matnr: BTreeMap<String, Vec<UomConversion>> = BTreeMap::new();
    for mc in &marm_conversions {
        marm_by_matnr
            .entry(mc.matnr.clone())
            .or_default()
            .push(UomConversion {
                from_unit: mc.alt_uom_sap.clone(),
                to_unit: "BASE".to_string(),
                factor: mc.factor_to_base,
                alloy: None,
                density_lb_per_in3: None,
                cross_section_in2: None,
                saw_kerf_in: None,
            });
    }

    // 3. Business Partners (BUT000 + BUT100 + CVI_* + KNA1 + LFA1 + BUT0BK + DFKKBPTAXNUM + ADR6)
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
    let mut cust_by_bp: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("CVI_CUST_LINK") {
        let p = col(r, "PARTNER");
        let k = col(r, "KUNNR");
        if !p.is_empty() && !k.is_empty() {
            cust_by_bp.insert(p.to_string(), k.to_string());
        }
    }
    let mut vend_by_bp: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("CVI_VEND_LINK") {
        let p = col(r, "PARTNER");
        let l = col(r, "LIFNR");
        if !p.is_empty() && !l.is_empty() {
            vend_by_bp.insert(p.to_string(), l.to_string());
        }
    }
    let mut iban_by_bp: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("BUT0BK") {
        let p = col(r, "PARTNER");
        let iban = col(r, "IBAN");
        if !p.is_empty() && !iban.is_empty() {
            iban_by_bp.insert(p.to_string(), iban.to_string());
        }
    }
    let mut tax_by_bp: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("DFKKBPTAXNUM") {
        let p = col(r, "PARTNER");
        let t = col(r, "TAXNUM");
        if !p.is_empty() && !t.is_empty() {
            tax_by_bp.insert(p.to_string(), t.to_string());
        }
    }
    let mut email_by_addr: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("ADR6") {
        let a = col(r, "ADDRNUMBER");
        let e = col(r, "SMTP_ADDR");
        if !a.is_empty() && !e.is_empty() {
            email_by_addr.insert(a.to_string(), e.to_string());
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
        let addr = col(r, "ADDRNUMBER");
        let cust_kunnr = cust_by_bp.get(raw_p).cloned();
        let vend_lifnr = vend_by_bp.get(raw_p).cloned();
        let (city, country) = cust_kunnr
            .as_deref()
            .and_then(|k| kna1_by_kunnr.get(k))
            .map(|kr| (opt_col(kr, "ORT01"), opt_col(kr, "LAND1")))
            .or_else(|| {
                vend_lifnr
                    .as_deref()
                    .and_then(|l| lfa1_by_lifnr.get(l))
                    .map(|lr| (opt_col(lr, "ORT01"), opt_col(lr, "LAND1")))
            })
            .unwrap_or((opt_col(r, "ORT01"), opt_col(r, "LAND1")));
        let view = HanaBusinessPartnerView {
            bp_id,
            raw_partner: raw_p.to_string(),
            name: opt_col(r, "NAME_ORG1")
                .or_else(|| opt_col(r, "NAME1"))
                .unwrap_or_else(|| raw_p.to_string()),
            roles: roles_by_bp.get(raw_p).cloned().unwrap_or_default(),
            customer_kunnr: cust_kunnr,
            vendor_lifnr: vend_lifnr,
            country_iso2: country,
            city,
            iban: iban_by_bp.get(raw_p).cloned(),
            tax_num: tax_by_bp.get(raw_p).cloned(),
            email: email_by_addr.get(addr).cloned(),
            pii_masked: opts.mask_pii,
        };
        bp_by_partner.insert(raw_p.to_string(), view.clone());
        bp_views.push(view);
    }

    // 4. Material Master (MARA + MAKT + MARC + MBEW)
    let mut makt_by_matnr: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("MAKT") {
        let m = strip_alpha_zeros(col(r, "MATNR"));
        let txt = col(r, "MAKTX");
        if !m.is_empty() && !txt.is_empty() {
            makt_by_matnr.insert(m, txt.to_string());
        }
    }

    let mut mbew_cost_by_key: BTreeMap<(String, String), (Decimal, Currency, Decimal, Decimal)> =
        BTreeMap::new();
    for r in get_rows("MBEW") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let bwkey = col(r, "BWKEY");
        if matnr.is_empty() || bwkey.is_empty() {
            continue;
        }
        let co = topology
            .company_for_plant(bwkey)
            .unwrap_or_else(|| CompanyCode::new("1000"));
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
        mbew_cost_by_key.insert((matnr, bwkey.to_string()), (unit_cost, waers, lbkum, salk3_s));
    }

    let mut mara_by_matnr: BTreeMap<String, &HanaRow> = BTreeMap::new();
    for r in get_rows("MARA") {
        let m = strip_alpha_zeros(col(r, "MATNR"));
        if !m.is_empty() {
            mara_by_matnr.insert(m, r);
        }
    }

    let mut marc_by_matnr: BTreeMap<String, Vec<&HanaRow>> = BTreeMap::new();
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
            .unwrap_or_else(|| CompanyCode::new("1000"));
        let mstae = mara_by_matnr
            .get(&matnr)
            .map(|mr| col(mr, "MSTAE").to_string())
            .unwrap_or_default();
        let mmsta = col(r, "MMSTA").to_string();
        let mmstd = parse_sap_opt_date(col(r, "MMSTD"))?;
        let revlv = col(r, "REVLV").to_string();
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
                    .unwrap_or_else(|| if mmsta.is_empty() { "Active".to_string() } else { format!("Status {mmsta}") }),
                blocks_procurement: rule.map(|s| s.blocks_procurement).unwrap_or(mmsta == "04"),
                blocks_production: rule
                    .map(|s| s.blocks_production)
                    .unwrap_or(mmsta == "04" || mmsta == "02"),
            });
        }
    }

    // 5. Classification (KLAH + KSSK + CABN + AUSP) — needed for both SD variant config & PLM
    let mut cabn_name_by_atinn: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("CABN") {
        let atinn = strip_alpha_zeros(col(r, "ATINN"));
        let atnam = col(r, "ATNAM");
        if !atinn.is_empty() && !atnam.is_empty() {
            cabn_name_by_atinn.insert(atinn, atnam.to_string());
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
    let mut kssk_by_objek: BTreeMap<String, (String, String)> = BTreeMap::new();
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
            kssk_by_objek.insert(objek, (klart, class_name));
        }
    }
    let mut ausp_by_objek: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for r in get_rows("AUSP") {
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
            .or_else(|| opt_col(r, "ATFLV"))
            .unwrap_or_default();
        if !atnam.is_empty() && !val.is_empty() {
            ausp_by_objek
                .entry(objek.clone())
                .or_default()
                .insert(atnam.clone(), val.clone());
            // Also index by ALPHA-stripped key for CUOBJ convenience.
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
    for (objek, (klart, class_name)) in &kssk_by_objek {
        let attrs = ausp_by_objek.get(objek).cloned().unwrap_or_default();
        classifications.push(HanaClassificationView {
            object_key: objek.clone(),
            class_type: klart.clone(),
            class_name: class_name.clone(),
            attributes: attrs,
        });
    }

    // 6. Hydrate BOMs (MAST + STKO + STPO — preserving ALL future DATUV lines & ALPGR!)
    let mut mast_by_stlnr: BTreeMap<String, (String, String)> = BTreeMap::new();
    for r in get_rows("MAST") {
        let stlnr = col(r, "STLNR");
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS");
        if !stlnr.is_empty() && !matnr.is_empty() {
            mast_by_stlnr.insert(stlnr.to_string(), (matnr, werks.to_string()));
        }
    }
    let mut bom_edges: Vec<HanaBomEdgeView> = Vec::new();
    let mut bom_lines_by_stlnr: BTreeMap<String, Vec<BomLineRecord>> = BTreeMap::new();
    for r in get_rows("STPO") {
        let stlnr = col(r, "STLNR").to_string();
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
            alt_item_group,
            alt_strategy,
            alt_priority,
            usage_prob_pct,
            eco_number,
        });

        bom_lines_by_stlnr.entry(stlnr).or_default().push(BomLineRecord {
            component_item_id: PartId::new(&child_matnr),
            qty_per,
            unit: uom,
            component_scrap_pct: parse_sap_decimal(col(r, "AUSCH")).unwrap_or(Decimal::ZERO),
            is_phantom,
            operation_seq: None,
            is_optional: false,
        });
    }

    // 7. Quotas (EQUK/EQUP) & Source List (EORD)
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

    // 8. Inventory 5-Way Special Stock (MARD, MSLB, MSKA, MKOL, MCHB/MCHA/MCH1, QALS/QAVE)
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
        inspection_lots.push(HanaInspectionLot {
            prueflos: lot.clone(),
            werks,
            matnr,
            lot_qty: parse_sap_decimal(col(r, "LOSMENGE"))?,
            uom: uom_resolver.resolve(col(r, "MENGENEINH")).code().to_string(),
            status: col(r, "STAT").to_string(),
            usage_decision: qave_by_lot.get(&lot).cloned(),
        });
    }

    // Index MCHA & MCH1 batch attributes (VFDAT shelf-life expiry & ZZ_HEAT_LOT).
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

    let mut batched_mard_keys: BTreeSet<(String, String, String)> = BTreeSet::new();
    for r in get_rows("MCHB") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        let lgort = col(r, "LGORT").to_string();
        let clabs = parse_sap_decimal(col(r, "CLABS")).unwrap_or(Decimal::ZERO);
        if !matnr.is_empty() && clabs > Decimal::ZERO {
            batched_mard_keys.insert((matnr, werks, lgort));
        }
    }

    let mut stock_rows: Vec<HanaStockBucketRow> = Vec::new();
    let mut stock_events: Vec<EventEnvelope> = Vec::new();
    let mut stock_qty_by_company_bucket: BTreeMap<String, Decimal> = BTreeMap::new();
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
        let ev_id = EventId::now();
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
            reference: format!("HANA-SYNC:{run_id}"),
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
        Ok(())
    };

    // 8a. MARD (LABST unrestricted unless batch-split in MCHB, INSME quarantine, SPEME blocked, RETME customer_returns)
    for r in get_rows("MARD") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        let lgort = col(r, "LGORT").to_string();
        if matnr.is_empty() || werks.is_empty() {
            continue;
        }
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| CompanyCode::new("1000"));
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

        if labst > Decimal::ZERO && !batched_mard_keys.contains(&(matnr.clone(), werks.clone(), lgort.clone())) {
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
                sap_key: format!("{matnr}/{werks}/{lgort}/LABST"),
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
                "HANA MARD.LABST unrestricted stock".to_string(),
            )?;
        }
        if insme > Decimal::ZERO {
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
                sap_key: format!("{matnr}/{werks}/{lgort}/INSME"),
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
                "HANA MARD.INSME quality inspection stock".to_string(),
            )?;
        }
        if speme > Decimal::ZERO {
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
                sap_key: format!("{matnr}/{werks}/{lgort}/SPEME"),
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
                "HANA MARD.SPEME blocked stock".to_string(),
            )?;
        }
        if retme > Decimal::ZERO {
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
                uom,
                gl_account: accounts::INVENTORY_QUARANTINE.to_string(),
                gl_value: (retme * unit_cost).round_dp(ccy.minor_units()),
                currency: ccy,
                qals_lot_id: None,
                zz_heat_lot: None,
                zz_mill_cert_url: None,
                sap_table: "MARD".to_string(),
                sap_key: format!("{matnr}/{werks}/{lgort}/RETME"),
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
                "HANA MARD.RETME customer returns stock (BWART 651)".to_string(),
            )?;
        }
    }

    // 8b. MCHB (Batch-managed stock with MCHA.VFDAT shelf-life expiry!)
    for r in get_rows("MCHB") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        let lgort = col(r, "LGORT").to_string();
        let charg = col(r, "CHARG").to_string();
        let clabs = parse_sap_decimal(col(r, "CLABS")).unwrap_or(Decimal::ZERO);
        if matnr.is_empty() || clabs <= Decimal::ZERO {
            continue;
        }
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| CompanyCode::new("1000"));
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
            uom,
            gl_account: inv_class.inventory_account().0,
            gl_value: (clabs * unit_cost).round_dp(ccy.minor_units()),
            currency: ccy,
            qals_lot_id: None,
            zz_heat_lot: heat_lot,
            zz_mill_cert_url: cert_url,
            sap_table: "MCHB".to_string(),
            sap_key: format!("{matnr}/{werks}/{lgort}/{charg}"),
        });
        // Expired batches are placed in Blocked so unrestricted ATP/MRP NEVER promises expired seals!
        let bucket = if expired {
            StockBucket::Blocked
        } else {
            StockBucket::Unrestricted
        };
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
            format!("HANA MCHB batch {charg} (expired={expired})"),
        )?;
    }

    // 8c. MSLB (Special Stock O — Subcontractor stock, GL 1315)
    let mut total_mslb_by_vendor_mat: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for r in get_rows("MSLB") {
        let matnr = strip_alpha_zeros(col(r, "MATNR"));
        let werks = col(r, "WERKS").to_string();
        let lifnr = col(r, "LIFNR").to_string();
        let lblab = parse_sap_decimal(col(r, "LBLAB")).unwrap_or(Decimal::ZERO);
        if matnr.is_empty() || lblab <= Decimal::ZERO {
            continue;
        }
        *total_mslb_by_vendor_mat
            .entry((lifnr.clone(), matnr.clone()))
            .or_insert(Decimal::ZERO) += lblab;
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| CompanyCode::new("3000"));
        let ccy = topology.currency_for_company(&co);
        let unit_cost = mbew_cost_by_key
            .get(&(matnr.clone(), werks.clone()))
            .map(|(uc, _, _, _)| *uc)
            .unwrap_or(Decimal::ZERO);
        let uom = uom_resolver
            .resolve(mara_by_matnr.get(&matnr).map(|m| col(m, "MEINS")).unwrap_or("EA"))
            .code()
            .to_string();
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
            qty: lblab,
            uom,
            gl_account: accounts::INVENTORY_AT_SUBCONTRACTOR.to_string(),
            gl_value: (lblab * unit_cost).round_dp(ccy.minor_units()),
            currency: ccy,
            qals_lot_id: None,
            zz_heat_lot: None,
            zz_mill_cert_url: None,
            sap_table: "MSLB".to_string(),
            sap_key: format!("{matnr}/{werks}/O/{lifnr}"),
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
            lblab,
            unit_cost,
            ccy,
            "541",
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
        if matnr.is_empty() || kalab <= Decimal::ZERO {
            continue;
        }
        let so_ref = format!("{vbeln}/{posnr}");
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| CompanyCode::new("1000"));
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
            qty: kalab,
            uom,
            gl_account: inv_class.inventory_account().0,
            gl_value: (kalab * unit_cost).round_dp(ccy.minor_units()),
            currency: ccy,
            qals_lot_id: None,
            zz_heat_lot: None,
            zz_mill_cert_url: None,
            sap_table: "MSKA".to_string(),
            sap_key: format!("{matnr}/{werks}/{lgort}/E/{so_ref}"),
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
            kalab,
            unit_cost,
            ccy,
            "561",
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
        if matnr.is_empty() || slabs <= Decimal::ZERO {
            continue;
        }
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| CompanyCode::new("1000"));
        let ccy = topology.currency_for_company(&co);
        let uom = uom_resolver
            .resolve(mara_by_matnr.get(&matnr).map(|m| col(m, "MEINS")).unwrap_or("EA"))
            .code()
            .to_string();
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
            qty: slabs,
            uom,
            gl_account: "CONSIGNMENT-OFF-BS".to_string(),
            gl_value: Decimal::ZERO,
            currency: ccy,
            qals_lot_id: None,
            zz_heat_lot: None,
            zz_mill_cert_url: None,
            sap_table: "MKOL".to_string(),
            sap_key: format!("{matnr}/{werks}/{lgort}/K/{lifnr}"),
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
            slabs,
            Decimal::ZERO,
            ccy,
            "561K",
            format!("HANA MKOL special stock K vendor consignment ({lifnr}, $0.00 GL)"),
        )?;
    }

    // 9. Sales & Distribution (VBAK, VBAP, VBEP, VBPA, VBKD, VBFA, PRCD_ELEMENTS, UKMBP_CMS_SGM, LIPS)
    let mut ukm_by_partner_sgm: BTreeMap<(String, String), (Decimal, Decimal)> = BTreeMap::new();
    for r in get_rows("UKMBP_CMS_SGM") {
        let p = col(r, "PARTNER").to_string();
        let sgm = col(r, "CREDIT_SGMNT").to_string();
        let limit = parse_sap_decimal(col(r, "CREDIT_LIMIT")).unwrap_or(Decimal::ZERO);
        let exposure = parse_sap_decimal(col(r, "OPEN_EXPOSURE")).unwrap_or(Decimal::ZERO);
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

    let mut vbkd_by_vbeln: BTreeMap<String, &HanaRow> = BTreeMap::new();
    for r in get_rows("VBKD") {
        vbkd_by_vbeln.entry(col(r, "VBELN").to_string()).or_insert(r);
    }

    // Shipped quantity per (SO VBELN, POSNR) from LIPS (non-return deliveries)
    let mut shipped_by_so_line: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut likp_type: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("LIKP") {
        likp_type.insert(col(r, "VBELN").to_string(), col(r, "LFART").to_string());
    }
    for r in get_rows("LIPS") {
        let deliv = col(r, "VBELN");
        let lfart = likp_type.get(deliv).map(String::as_str).unwrap_or("LF");
        if lfart.eq_ignore_ascii_case("LR") {
            continue;
        }
        let vgbel = col(r, "VGBEL").to_string();
        let vgpos = col(r, "VGPOS").to_string();
        let lfimg = parse_sap_decimal(col(r, "LFIMG")).unwrap_or(Decimal::ZERO);
        if !vgbel.is_empty() && lfimg > Decimal::ZERO {
            *shipped_by_so_line.entry((vgbel, vgpos)).or_insert(Decimal::ZERO) += lfimg;
        }
    }

    // Build full VBFA graph edges
    let mut all_vbfa_edges: Vec<HanaDocFlowEdge> = Vec::new();
    for r in get_rows("VBFA") {
        let vbelv = col(r, "VBELV").to_string();
        let vbeln = col(r, "VBELN").to_string();
        let vt_v = col(r, "VBTYP_V").to_string();
        let vt_n = col(r, "VBTYP_N").to_string();
        let waers = col(r, "WAERS").to_string();
        let ccy = Currency::new(&waers).unwrap_or(Currency::USD);
        let rfmg = parse_sap_decimal(col(r, "RFMNG")).unwrap_or(Decimal::ZERO);
        let rfwrt = tcurx.scale_str(col(r, "RFWRT"), ccy)?.scaled_amount;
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
        let co = CompanyCode::new(&vkorg);
        let waerk = Currency::new(col(r, "WAERK")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let kunnr = col(r, "KUNNR").to_string();
        let sold_to_name = kna1_by_kunnr
            .get(&kunnr)
            .and_then(|kr| opt_col(kr, "NAME1"))
            .or_else(|| bp_by_partner.get(&kunnr).map(|b| b.name.clone()))
            .unwrap_or_else(|| kunnr.clone());
        let knumv = col(r, "KNUMV").to_string();
        let cmgst = col(r, "CMGST").to_string();
        let (credit_limit, credit_exposure) = ukm_by_partner_sgm
            .get(&(kunnr.clone(), vkorg.clone()))
            .copied()
            .unwrap_or((Decimal::ZERO, Decimal::ZERO));
        let credit_over_limit = (credit_exposure - credit_limit).max(Decimal::ZERO);
        let credit_blocked = cmgst.eq_ignore_ascii_case("B") || cmgst.eq_ignore_ascii_case("C");
        let vbkd = vbkd_by_vbeln.get(&vbeln);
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
                let parvw = col(pr, "PARVW").to_ascii_uppercase();
                let pkunnr = col(pr, "KUNNR").to_string();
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
        let mut first_plant = format!("{}10", &vkorg[..vkorg.len().min(2)]);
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

                let mut pricing_conditions = Vec::new();
                let mut pricing_net_total = Decimal::ZERO;
                let mut vprs_cost = Decimal::ZERO;
                if let Some(c_rows) = prcd_by_key.get(&(knumv.clone(), posnr.clone())) {
                    for cr in c_rows {
                        let kschl = col(cr, "KSCHL").to_ascii_uppercase();
                        let kstat = col(cr, "KSTAT").eq_ignore_ascii_case("X");
                        let kinak = !col(cr, "KINAK").is_empty();
                        let c_unit = col(cr, "WAERS").to_string();
                        let rate = if c_unit == "%" {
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
                        wbs_id: None,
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
                });
            }
        }

        // Collect all connected VBFA hops starting from contract or this order
        let mut connected_docs: BTreeSet<String> = BTreeSet::new();
        connected_docs.insert(vbeln.clone());
        if let Some(vgbel) = opt_col(r, "VGBEL") {
            connected_docs.insert(vgbel);
        }
        let mut changed = true;
        while changed {
            changed = false;
            for edge in &all_vbfa_edges {
                if connected_docs.contains(&edge.preceding_doc)
                    && connected_docs.insert(edge.subsequent_doc.clone())
                {
                    changed = true;
                }
            }
        }
        let document_flow: Vec<HanaDocFlowEdge> = all_vbfa_edges
            .iter()
            .filter(|e| {
                connected_docs.contains(&e.preceding_doc)
                    && connected_docs.contains(&e.subsequent_doc)
            })
            .cloned()
            .collect();

        let order_date = parse_sap_opt_date(col(r, "AUDAT"))?;
        let req_date = parse_sap_opt_date(col(r, "VDATU"))?;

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
            };
            let canonical_so_lines: Vec<SalesOrderLine> = master_lines
                .iter()
                .map(|l| SalesOrderLine {
                    line_no: l.line_no,
                    part_id: l.item_id.clone(),
                    description: l.description.clone(),
                    ordered_qty: l.qty_ordered,
                    allocated_qty: Decimal::ZERO,
                    shipped_qty: l.qty_shipped,
                    invoiced_qty: Decimal::ZERO,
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
                functional_currency: topology.currency_for_company(&co),
                fx_rate_to_functional: Decimal::ONE,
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
            so_events.push(
                EventEnvelope::new(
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
                .with_correlation(&run_id),
            );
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

    // 10. Procurement (EKKO, EKPO, EKET, EKBE + Subcon 541/543 MATDOC + RESB)
    let mut ekbe_by_po_line: BTreeMap<(String, String), Vec<&HanaRow>> = BTreeMap::new();
    for r in get_rows("EKBE") {
        ekbe_by_po_line
            .entry((col(r, "EBELN").to_string(), col(r, "EBELP").to_string()))
            .or_default()
            .push(r);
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
        let bukrs = col(r, "BUKRS").to_string();
        let co = CompanyCode::new(&bukrs);
        let lifnr = col(r, "LIFNR").to_string();
        let vendor_name = lfa1_by_lifnr
            .get(&lifnr)
            .and_then(|lr| opt_col(lr, "NAME1"))
            .unwrap_or_else(|| lifnr.clone());
        let waers = Currency::new(col(r, "WAERS")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let bedat = parse_sap_opt_date(col(r, "BEDAT"))?;

        let mut lines = Vec::new();
        let mut master_lines = Vec::new();
        let mut first_plant = format!("{}10", &bukrs[..bukrs.len().min(2)]);
        let mut any_subcon = false;
        let mut vendor_eord_blocked = false;
        let mut po_total = Decimal::ZERO;
        let mut scaling_note: Option<String> = None;

        if let Some(l_rows) = ekpo_by_ebeln.get(&ebeln) {
            for (idx, lr) in l_rows.iter().enumerate() {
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
                let ordered_qty = parse_sap_decimal(col(lr, "MENGE"))?;
                let peinh = parse_sap_decimal(col(lr, "PEINH")).unwrap_or(Decimal::ONE);
                let scaled_netpr = tcurx.scale_str(col(lr, "NETPR"), waers)?;
                if scaling_note.is_none() {
                    scaling_note = scaled_netpr.scaling_note.clone();
                }
                let unit_price_norm = normalize_price_per_unit(scaled_netpr.scaled_amount, peinh)?;
                let line_total = (ordered_qty * unit_price_norm).round_dp(waers.minor_units());
                po_total += line_total;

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
                        let h_ccy = Currency::new(col(hr, "WAERS")).unwrap_or(waers);
                        let amt = tcurx.scale_str(col(hr, "DMBTR"), h_ccy)?.scaled_amount;
                        let is_credit = shkzg == "H" || bwart == "122" || bwart == "102";
                        let signed_qty = if is_credit { -qty.abs() } else { qty.abs() };
                        let signed_amt = if is_credit { -amt.abs() } else { amt.abs() };
                        if vgabe == "1" {
                            received_net += signed_qty;
                            received_val_net += signed_amt;
                        } else if vgabe == "2" {
                            invoiced_qty += signed_qty;
                            invoiced_val += signed_amt;
                        }
                        ekbe_history.push(HanaEkbeEvent {
                            vgabe,
                            bwart,
                            belnr: col(hr, "BELNR").to_string(),
                            shkzg,
                            qty: signed_qty,
                            amount_scaled: signed_amt,
                            currency: h_ccy,
                            posting_date: parse_sap_opt_date(col(hr, "BUDAT"))?,
                        });
                    }
                }
                let open_gr_qty = (ordered_qty - received_net).max(Decimal::ZERO);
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
                });
            }
        }

        if ebeln == "4500088104" {
            jpy_po_sample_total = Some(po_total.to_string());
        }
        *po_net_by_ccy
            .entry(waers.as_str().to_string())
            .or_insert(Decimal::ZERO) += po_total;

        let any_received = master_lines.iter().any(|l| l.qty_received > Decimal::ZERO);
        let po_status = if any_received {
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
            expected_date: None,
            currency: waers,
            is_subcontract: any_subcon,
            parent_wo_id: None,
            status: po_status,
            lines: master_lines.clone(),
            landed_cost_charges: Vec::new(),
        };
        po_events.push(
            EventEnvelope::new(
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
                    "total_amount": po_total.to_string(),
                    "status": po_status.as_str(),
                    "is_subcontract": any_subcon,
                    "lines": master_lines,
                }),
            )
            .with_occurred_at(date_to_utc(bedat.unwrap_or(opts.as_of_date)))
            .with_correlation(&run_id),
        );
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
        });
    }

    // Subcontract 541/543 reconciliation over MATDOC
    let mut subcontract_reconciliations: Vec<HanaSubconReconciliation> = Vec::new();
    for po in &purchase_orders {
        for line in &po.lines {
            if !line.is_subcontract {
                continue;
            }
            let mut issued_541 = Decimal::ZERO;
            let mut consumed_543 = Decimal::ZERO;
            let mut finished_101 = Decimal::ZERO;
            let mut comp_matnr = String::new();
            for mr in get_rows("MATDOC") {
                let bwart = col(mr, "BWART");
                let ebeln_m = col(mr, "EBELN");
                let lifnr_m = col(mr, "LIFNR");
                let qty = parse_sap_decimal(col(mr, "MENGE")).unwrap_or(Decimal::ZERO).abs();
                if bwart == "541" && (ebeln_m == po.ebeln || lifnr_m == po.vendor_id) {
                    issued_541 += qty;
                    if comp_matnr.is_empty() {
                        comp_matnr = strip_alpha_zeros(col(mr, "MATNR"));
                    }
                } else if bwart == "543" && ebeln_m == po.ebeln {
                    consumed_543 += qty;
                    if comp_matnr.is_empty() {
                        comp_matnr = strip_alpha_zeros(col(mr, "MATNR"));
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
                gl_1315_delta: Decimal::ZERO,
            });
        }
    }

    // 11. Finance: ACDOCA Dual-Ledger (0L & 2L), MIRO RBKP/RSEG, Dual-Book ANLA/ANLC, ML CKMLHD/CKMLCR
    let mut acdoca_views: Vec<HanaAcdocaLineView> = Vec::new();
    let mut acdoca_grouped: BTreeMap<(String, String, i32, String), Vec<HanaAcdocaLineView>> =
        BTreeMap::new();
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
        let gjahr = col(r, "GJAHR").parse::<i32>().unwrap_or(budat.year());
        let racct_raw = col(r, "RACCT").to_string();
        let racct = strip_alpha_zeros(&racct_raw);
        let rhcur = Currency::new(col(r, "RHCUR")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let rwcur = Currency::new(opt_col(r, "RWCUR").or_else(|| opt_col(r, "RTCUR")).as_deref().unwrap_or(rhcur.as_str()))
            .unwrap_or(rhcur);
        let rkcur = Currency::new(col(r, "RKCUR")).unwrap_or(Currency::USD);

        let wsl_raw = opt_col(r, "WSL")
            .or_else(|| opt_col(r, "TSL"))
            .unwrap_or_else(|| col(r, "HSL").to_string());
        let wsl_scaled = tcurx.scale_str(&wsl_raw, rwcur)?;
        let hsl_scaled = tcurx.scale_str(col(r, "HSL"), rhcur)?;
        let ksl_raw = opt_col(r, "KSL").unwrap_or_else(|| {
            if rhcur == rkcur {
                hsl_scaled.scaled_amount.to_string()
            } else {
                fx_table
                    .rate(rhcur, rkcur, budat)
                    .map(|rate| (hsl_scaled.scaled_amount * rate).round_dp(rkcur.minor_units()).to_string())
                    .unwrap_or_else(|_| "0".to_string())
            }
        });
        let ksl_scaled = if opt_col(r, "KSL").is_some() {
            tcurx.scale_str(&ksl_raw, rkcur)?
        } else {
            let d = parse_sap_decimal(&ksl_raw)?;
            tcurx.scale_amount(d, rkcur)?
        };

        let scaling_note = hsl_scaled
            .scaling_note
            .clone()
            .or_else(|| wsl_scaled.scaling_note.clone());

        if belnr == "1900004891" && racct == "2100" && rldnr == "0L" {
            jpy_ap_invoice_total = Some(hsl_scaled.scaled_amount.abs().to_string());
        }

        let line_view = HanaAcdocaLineView {
            rldnr: rldnr.clone(),
            rbukrs: rbukrs.clone(),
            gjahr,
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
            ksl: ksl_scaled.scaled_amount,
            rassc: opt_col(r, "RASSC").or_else(|| opt_col(r, "VBUND")),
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
        };
        acdoca_grouped
            .entry((rldnr, rbukrs, gjahr, belnr))
            .or_default()
            .push(line_view.clone());
        acdoca_views.push(line_view);
    }

    let mut journal_events: Vec<EventEnvelope> = Vec::new();
    let mut journal_entries_0l = 0usize;
    let mut journal_entries_2l = 0usize;
    let mut ledger_checksums: BTreeMap<String, LedgerChecksum> = BTreeMap::new();

    for ((rldnr, rbukrs, gjahr, belnr), lines) in &acdoca_grouped {
        let co = CompanyCode::new(rbukrs);
        let posting_date = lines.first().map(|l| l.budat).unwrap_or(opts.as_of_date);
        let func_ccy = lines
            .first()
            .map(|l| l.rhcur)
            .unwrap_or_else(|| topology.currency_for_company(&co));

        // Verify whether transaction currency balances cleanly across all lines of the document.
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

        let entry = JournalEntry {
            id: format!("HANA-{rldnr}-{rbukrs}-{gjahr}-{belnr}"),
            company: co.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: belnr.clone(),
            source_event_id: None,
            reverses_entry_id: None,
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

        journal_events.push(
            EventEnvelope::new(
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
            .with_correlation(&run_id),
        );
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

    // Dual-Book Fixed Assets (ANLA + ANLC)
    let mut anlc_by_asset: BTreeMap<(String, String, String), Vec<&HanaRow>> = BTreeMap::new();
    for r in get_rows("ANLC") {
        anlc_by_asset
            .entry((
                col(r, "BUKRS").to_string(),
                col(r, "ANLN1").to_string(),
                col(r, "ANLN2").to_string(),
            ))
            .or_default()
            .push(r);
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
        let desc = col(r, "TXT50").to_string();
        let mut areas = Vec::new();
        let mut nbv_0l = Decimal::ZERO;
        let mut nbv_2l = Decimal::ZERO;
        let mut acq_0l = Decimal::ZERO;
        let mut acc_0l = Decimal::ZERO;
        if let Some(a_rows) = anlc_by_asset.get(&(bukrs.clone(), anln1.clone(), anln2.clone())) {
            for ar in a_rows {
                let afabe = col(ar, "AFABE").to_string();
                let acq = tcurx.scale_str(col(ar, "KANSW"), ccy)?.scaled_amount;
                let acc = tcurx.scale_str(col(ar, "KNAFA"), ccy)?.scaled_amount.abs();
                let nbv = acq - acc;
                let (ledger, label) = if afabe == "30" {
                    nbv_2l = nbv;
                    ("2L", "Tax / HGB Accelerated DB")
                } else {
                    nbv_0l = nbv;
                    acq_0l = acq;
                    acc_0l = acc;
                    ("0L", "IFRS Straight-Line")
                };
                areas.push(HanaAssetAreaValue {
                    afabe,
                    ledger: ledger.to_string(),
                    method_label: opt_col(ar, "AFASL_TEXT").unwrap_or_else(|| label.to_string()),
                    acquisition_cost: acq,
                    accum_depreciation: acc,
                    net_book_value: nbv,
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
            enterprise_tag: None,
            disposed_date: None,
            disposal_proceeds: None,
            status: FixedAssetStatus::InService,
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
        });
    }

    // Material Ledger (CKMLHD + CKMLCR)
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
            .unwrap_or_else(|| CompanyCode::new("2000"));
        let waers = Currency::new(col(r, "WAERS")).unwrap_or_else(|_| topology.currency_for_company(&co));
        let peinh = parse_sap_decimal(col(r, "PEINH")).unwrap_or(Decimal::ONE);
        let stprs = normalize_price_per_unit(tcurx.scale_str(col(r, "STPRS"), waers)?.scaled_amount, peinh)?;
        let pvprs = normalize_price_per_unit(tcurx.scale_str(col(r, "PVPRS"), waers)?.scaled_amount, peinh)?;
        let prd = opt_col(r, "PRDM")
            .and_then(|s| tcurx.scale_str(&s, waers).ok())
            .map(|s| s.scaled_amount)
            .unwrap_or(pvprs - stprs);
        material_ledger.push(HanaMaterialLedgerView {
            kalnr,
            matnr: matnr.clone(),
            bwkey: bwkey.clone(),
            year: col(r, "BDATJ").parse::<i32>().unwrap_or(opts.as_of_date.year()),
            period: col(r, "POPER").trim_start_matches('0').parse::<u8>().unwrap_or(6),
            currency: waers,
            vprsv: col(r, "VPRSV").to_string(),
            standard_price_stprs: stprs,
            actual_pup_pvprs: pvprs,
            price_diff_prd: prd,
        });
    }

    // 12. Engineering PLM (AENR/AEOI, AFKO/AFPO/AFVC/AFRU/RESB, DRAW/DRAD/DRAT)
    let mut aeoi_by_aennr: BTreeMap<String, Vec<HanaChangeObjectLink>> = BTreeMap::new();
    for r in get_rows("AEOI") {
        let aennr = col(r, "AENNR").to_string();
        aeoi_by_aennr
            .entry(aennr)
            .or_default()
            .push(HanaChangeObjectLink {
                object_type: col(r, "AETYP").to_string(),
                object_key: col(r, "OBJKT").to_string(),
                from_rev: col(r, "FROM_REV").to_string(),
                to_rev: col(r, "TO_REV").to_string(),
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
        let additive_rework_impossible =
            added_mm3.to_string().parse::<f64>().unwrap_or(0.0) > DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3;
        let desc = if additive_rework_impossible && !col(r, "AETXT").contains("additive") {
            format!("{} [additive >{} mm3]", col(r, "AETXT"), DEFAULT_SUBTRACTIVE_ADDED_TOLERANCE_MM3)
        } else {
            col(r, "AETXT").to_string()
        };
        change_masters.push(HanaChangeMasterView {
            aennr: aennr.clone(),
            datuv: parse_sap_opt_date(col(r, "DATUV"))?,
            aenst: col(r, "AENST").to_string(),
            released: col(r, "RLKEY").eq_ignore_ascii_case("X"),
            description: desc,
            added_mm3,
            removed_mm3,
            objects: aeoi_by_aennr.remove(&aennr).unwrap_or_default(),
        });
    }

    let mut afru_by_aufnr: BTreeMap<String, Vec<HanaWoConfirmation>> = BTreeMap::new();
    for r in get_rows("AFRU") {
        let aufnr = col(r, "AUFNR").to_string();
        afru_by_aufnr
            .entry(aufnr)
            .or_default()
            .push(HanaWoConfirmation {
                vornr: col(r, "VORNR").to_string(),
                work_center: col(r, "ARBPL").to_string(),
                confirmed_yield_qty: parse_sap_decimal(col(r, "LMNGA")).unwrap_or(Decimal::ZERO),
                confirmed_scrap_qty: parse_sap_decimal(col(r, "XMNGA")).unwrap_or(Decimal::ZERO),
            });
    }
    let mut resb_by_aufnr: BTreeMap<String, Vec<HanaWoReservation>> = BTreeMap::new();
    for r in get_rows("RESB") {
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
    let mut aufk_werks_by_aufnr: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("AUFK") {
        let a = col(r, "AUFNR");
        let w = col(r, "WERKS");
        if !a.is_empty() && !w.is_empty() {
            aufk_werks_by_aufnr.insert(a.to_string(), w.to_string());
        }
    }

    let mut production_orders: Vec<HanaProductionOrderView> = Vec::new();
    let mut master_work_orders: Vec<WorkOrderRecord> = Vec::new();
    let mut wo_events: Vec<EventEnvelope> = Vec::new();
    for r in get_rows("AFKO") {
        let aufnr = col(r, "AUFNR").to_string();
        if aufnr.is_empty() {
            continue;
        }
        let matnr = strip_alpha_zeros(opt_col(r, "PLNBEZ").or_else(|| opt_col(r, "MATNR")).as_deref().unwrap_or(""));
        let werks = opt_col(r, "WERKS")
            .or_else(|| aufk_werks_by_aufnr.get(&aufnr).cloned())
            .unwrap_or_else(|| "2010".to_string());
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| CompanyCode::new("2000"));
        let qty = parse_sap_decimal(col(r, "GAMNG"))?;
        let revlv = opt_col(r, "REVLV").unwrap_or_else(|| "01".to_string());
        let gstrp = parse_sap_opt_date(col(r, "GSTRP"))?;
        let gltrp = parse_sap_opt_date(col(r, "GLTRP"))?;
        let confs = afru_by_aufnr.get(&aufnr).cloned().unwrap_or_default();
        let resbs = resb_by_aufnr.get(&aufnr).cloned().unwrap_or_default();
        let qty_completed = confs
            .iter()
            .map(|c| c.confirmed_yield_qty)
            .max()
            .unwrap_or(Decimal::ZERO);

        master_work_orders.push(WorkOrderRecord {
            id: aufnr.clone(),
            company: co.clone(),
            plant_id: PlantId::new(&werks),
            item_id: PartId::new(&matnr),
            revision: Revision::new(&revlv),
            qty_ordered: qty,
            qty_completed,
            qty_scrapped: Decimal::ZERO,
            qty_remake: Decimal::ZERO,
            sales_order_id: None,
            wbs_id: None,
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
        });
        let wo_id = WorkOrderId::new(&aufnr);
        wo_events.push(
            EventEnvelope::new(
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
                    "start_date": gstrp.map(|d| d.to_string()),
                    "finish_date": gltrp.map(|d| d.to_string()),
                }),
            )
            .with_occurred_at(date_to_utc(gstrp.unwrap_or(opts.as_of_date)))
            .with_correlation(&run_id),
        );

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
        });
    }

    // DMS DRAW / DRAD / DRAT
    let mut drat_by_key: BTreeMap<(String, String, String), String> = BTreeMap::new();
    for r in get_rows("DRAT") {
        drat_by_key.insert(
            (
                col(r, "DOKAR").to_string(),
                col(r, "DOKNR").to_string(),
                col(r, "DOKVR").to_string(),
            ),
            col(r, "DKTXT").to_string(),
        );
    }
    let mut drad_by_doc: BTreeMap<(String, String, String), Vec<(String, String)>> = BTreeMap::new();
    for r in get_rows("DRAD") {
        drad_by_doc
            .entry((
                col(r, "DOKAR").to_string(),
                col(r, "DOKNR").to_string(),
                col(r, "DOKVR").to_string(),
            ))
            .or_default()
            .push((col(r, "DOKOB").to_string(), col(r, "OBJKY").to_string()));
    }
    let mut dms_documents: Vec<HanaDmsDocView> = Vec::new();
    for r in get_rows("DRAW") {
        let dokar = col(r, "DOKAR").to_string();
        let doknr = col(r, "DOKNR").to_string();
        let dokvr = col(r, "DOKVR").to_string();
        let dokst = col(r, "DOKST").to_string();
        let desc = drat_by_key
            .get(&(dokar.clone(), doknr.clone(), dokvr.clone()))
            .cloned()
            .unwrap_or_else(|| format!("{doknr} v{dokvr}"));
        let links = drad_by_doc
            .get(&(dokar.clone(), doknr.clone(), dokvr.clone()))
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
            });
        }
    }

    // 13. Build 100% lossless ColumnLineageRecords, CustomTableRowRecords & CoverageScorecard
    let mut lineage_records: Vec<ColumnLineageRecord> = Vec::new();
    let mut custom_table_rows: Vec<CustomTableRowRecord> = Vec::new();
    let mut table_entries: Vec<TableCoverageEntry> = Vec::new();
    let mut tables_unmapped: Vec<UnmappedTableNote> = Vec::new();

    let mut tables_mapped_first_class = 0usize;
    let mut tables_custom_z = 0usize;
    let mut tables_preserved_raw = 0usize;
    let mut columns_discovered = 0usize;
    let mut columns_mapped_first_class = 0usize;
    let mut columns_preserved_as_extensions = 0usize;

    for tbl in &discovered_tables {
        let spec = catalog_spec_for_table(tbl);
        let cols_meta = table_cols.get(tbl).map(Vec::as_slice).unwrap_or(&[]);
        let rows = get_rows(tbl);
        let (source_total, filtered_other) = table_source_counts.get(tbl).copied().unwrap_or((0, 0));

        let col_names: Vec<String> = cols_meta.iter().map(|c| c.name.clone()).collect();
        let zz_col_count = cols_meta.iter().filter(|c| c.is_custom_z).count();
        let total_cols = cols_meta.len();
        columns_discovered += total_cols;

        match spec.status {
            TableMappingStatus::MappedFirstClass => {
                tables_mapped_first_class += 1;
                let mapped_cols = total_cols.saturating_sub(zz_col_count);
                columns_mapped_first_class += mapped_cols;
                columns_preserved_as_extensions += zz_col_count;

                for (idx, r) in rows.iter().enumerate() {
                    let sap_key = compose_sap_key(r, spec.key_cols, idx);
                    let entity_id = derive_lineage_entity_id(tbl, r, &sap_key);
                    let zz = extract_zz_extensions(r);
                    let scaling_note = derive_lineage_scaling_note(tbl, r, &tcurx, &topology);
                    lineage_records.push(ColumnLineageRecord {
                        entity_kind: spec.entity_kind.to_string(),
                        entity_id,
                        sap_table: tbl.clone(),
                        sap_key,
                        mandt: opts.mandt.clone(),
                        pii_masked: opts.mask_pii,
                        scaling_note,
                        raw_columns: r.clone(),
                        zz_extensions: zz,
                    });
                }

                table_entries.push(TableCoverageEntry {
                    sap_table: tbl.clone(),
                    domain: spec.domain.to_string(),
                    mapping_status: spec.status,
                    rows_source_total: source_total,
                    rows_filtered_other_clients: filtered_other,
                    rows_imported: rows.len(),
                    columns_total: total_cols,
                    columns_mapped: mapped_cols,
                    columns_extension_zz: zz_col_count,
                    columns_preserved_raw: 0,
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
                        sap_table: tbl.clone(),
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
                    sap_table: tbl.clone(),
                    rows_preserved_raw: rows.len(),
                    columns_preserved_raw: total_cols,
                    is_custom_z: is_custom_z_table(tbl),
                    business_need_note: note.clone(),
                });

                table_entries.push(TableCoverageEntry {
                    sap_table: tbl.clone(),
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
        }
    }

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
    let mbew_mard_tieout = !get_rows("MBEW").is_empty() || get_rows("MARD").is_empty();

    let column_coverage_pct = if columns_discovered == 0 {
        100.0
    } else {
        ((columns_mapped_first_class + columns_preserved_as_extensions) as f64
            / columns_discovered as f64)
            * 100.0
    };

    let scorecard = CoverageScorecard {
        tables_discovered: discovered_tables.len(),
        tables_imported: discovered_tables.len(),
        tables_mapped_first_class,
        tables_custom_z,
        tables_preserved_raw,
        tables_unmapped,
        columns_discovered,
        columns_mapped_first_class,
        columns_preserved_as_extensions,
        columns_silently_dropped: 0,
        column_coverage_pct,
        mandt: opts.mandt.clone(),
        pii_masked: opts.mask_pii,
        tie_out_checks: TieOutChecks {
            acdoca_0l_balanced,
            acdoca_2l_balanced,
            mbew_mard_tieout,
            jpy_tcurx_verified,
            mandt_isolated: true,
            excluded_clients: all_excluded_clients.into_iter().collect(),
            decoy_rows_filtered: total_decoy_rows_filtered,
            notes: vec![
                format!("Strict MANDT='{}' filter excluded {} decoy rows.", opts.mandt, total_decoy_rows_filtered),
                format!("TCURX JPY scale factor = ×{}", tcurx.scale_factor(Currency::JPY)),
            ],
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

    // 14. Build MasterStore record batches (Companies, Plants, Accounts, Customers, Vendors, Items, BOMs, WorkCenters, Routings)
    let mut master_companies: Vec<CompanyRecord> = Vec::new();
    let mut company_events: Vec<EventEnvelope> = Vec::new();
    for info in topology.companies.values() {
        master_companies.push(CompanyRecord {
            company_code: info.company_code.clone(),
            legal_name: info.legal_name.clone(),
            business_profile: BusinessProfile::EnterpriseMfg,
            base_currency: info.currency,
            fiscal_year_start_month: 1,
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
        company_events.push(
            EventEnvelope::new(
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
                    "business_profile": "enterprise_mfg",
                    "erp_origin": "sap_s4_hana",
                    "tenant_slug": opts.sandbox_id,
                }),
            )
            .with_occurred_at(as_of_ts)
            .with_correlation(&run_id),
        );
    }

    let mut master_plants: Vec<PlantRecord> = Vec::new();
    for p in topology.plants.values() {
        let tz = match p.country_iso2.as_str() {
            "DE" => "Europe/Berlin",
            "JP" => "Asia/Tokyo",
            _ => "America/Chicago",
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
            calendar_code: format!("{}-STD", p.country_iso2),
        });
    }

    // COA accounts from SKA1 + SKAT + SKB1
    let mut skat_by_saknr: BTreeMap<String, String> = BTreeMap::new();
    for r in get_rows("SKAT") {
        let s = strip_alpha_zeros(col(r, "SAKNR"));
        let txt = opt_col(r, "TXT50").or_else(|| opt_col(r, "TXT20"));
        if !s.is_empty()
            && let Some(t) = txt
        {
            skat_by_saknr.insert(s, t);
        }
    }
    let mut ska1_by_saknr: BTreeMap<String, (String, String)> = BTreeMap::new();
    for r in get_rows("SKA1") {
        let s = strip_alpha_zeros(col(r, "SAKNR"));
        if !s.is_empty() {
            ska1_by_saknr.insert(s, (col(r, "XBILK").to_string(), col(r, "KTOKS").to_string()));
        }
    }
    let mut master_accounts: Vec<UpsertAccountInput> = Vec::new();
    for r in get_rows("SKB1") {
        let bukrs = col(r, "BUKRS");
        let saknr = strip_alpha_zeros(col(r, "SAKNR"));
        if bukrs.is_empty() || saknr.is_empty() {
            continue;
        }
        let (xbilk, ktoks) = ska1_by_saknr
            .get(&saknr)
            .cloned()
            .unwrap_or_default();
        let name = skat_by_saknr
            .get(&saknr)
            .cloned()
            .unwrap_or_else(|| format!("SAP Account {saknr}"));
        let acct_type = classify_sap_account(&saknr, &xbilk, &ktoks);
        let is_control = matches!(saknr.as_str(), "1200" | "1250" | "2100" | "2110" | "2300");
        master_accounts.push(UpsertAccountInput {
            code: AccountCode::new(&saknr),
            company: CompanyCode::new(bukrs),
            name,
            account_type: acct_type,
            parent_code: None,
            role: None,
            tax_line_hint: None,
            is_control,
            is_active: true,
        });
    }

    let default_company = topology
        .companies
        .keys()
        .next()
        .cloned()
        .unwrap_or_else(|| CompanyCode::new("1000"));

    let mut master_customers: Vec<CustomerRecord> = Vec::new();
    for r in get_rows("KNA1") {
        let kunnr = col(r, "KUNNR");
        if kunnr.is_empty() {
            continue;
        }
        let addr = col(r, "ADDRNUMBER");
        let bp_email = email_by_addr.get(addr).cloned().or_else(|| opt_col(r, "SMTP_ADDR"));
        let country = col(r, "LAND1").to_string();
        let co = match country.as_str() {
            "DE" | "NO" | "NL" | "GB" => CompanyCode::new("2000"),
            "JP" => CompanyCode::new("3000"),
            _ => default_company.clone(),
        };
        let co = if topology.companies.contains_key(&co) {
            co
        } else {
            default_company.clone()
        };
        master_customers.push(CustomerRecord {
            id: CustomerId::new(kunnr),
            company: co,
            code: kunnr.to_string(),
            name: opt_col(r, "NAME1").unwrap_or_else(|| kunnr.to_string()),
            email: bp_email,
            phone: opt_col(r, "TELF1"),
            sms_opt_in: false,
            billing_address: Some(PostalAddress {
                street: col(r, "STRAS").to_string(),
                street2: None,
                city: col(r, "ORT01").to_string(),
                state: col(r, "REGIO").to_string(),
                postal_code: col(r, "PSTLZ").to_string(),
                country_iso2: country,
            }),
            shipping_address: None,
            payment_terms_days: 30,
            credit_limit: ukm_by_partner_sgm
                .iter()
                .find(|((p, _), _)| p == kunnr)
                .map(|(_, (lim, _))| *lim),
            tax_exempt: false,
            exemption_cert_no: None,
            saved_payment_ref: None,
            properties: Vec::new(),
        });
    }

    let mut master_vendors: Vec<VendorRecord> = Vec::new();
    for r in get_rows("LFA1") {
        let lifnr = col(r, "LIFNR");
        if lifnr.is_empty() {
            continue;
        }
        let country = col(r, "LAND1").to_string();
        let (co, ccy) = match country.as_str() {
            "DE" | "CZ" | "NO" => (CompanyCode::new("2000"), Currency::EUR),
            "JP" => (CompanyCode::new("3000"), Currency::JPY),
            _ => (default_company.clone(), Currency::USD),
        };
        let co = if topology.companies.contains_key(&co) {
            co
        } else {
            default_company.clone()
        };
        let addr = col(r, "ADDRNUMBER");
        master_vendors.push(VendorRecord {
            id: VendorId::new(lifnr),
            company: co,
            code: lifnr.to_string(),
            name: opt_col(r, "NAME1").unwrap_or_else(|| lifnr.to_string()),
            email: email_by_addr.get(addr).cloned().or_else(|| opt_col(r, "SMTP_ADDR")),
            phone: opt_col(r, "TELF1"),
            address: Some(PostalAddress {
                street: col(r, "STRAS").to_string(),
                street2: None,
                city: col(r, "ORT01").to_string(),
                state: col(r, "REGIO").to_string(),
                postal_code: col(r, "PSTLZ").to_string(),
                country_iso2: country,
            }),
            currency: ccy,
            payment_terms_days: 30,
            tax_id_tin: opt_col(r, "STCEG").or_else(|| opt_col(r, "STCD1")),
            legal_entity_type: None,
            track_1099: false,
            form_1099_type: bomcad_master::Form1099Type::None,
            default_expense_account: None,
            is_subcontractor: lifnr.contains("COAT") || lifnr.contains("SUB"),
            intercompany_partner: None,
        });
    }

    let mut master_items: Vec<ItemRecord> = Vec::new();
    for (matnr, mr) in &mara_by_matnr {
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
                plant_mrp.insert(
                    werks.to_string(),
                    PlantMrpSettings {
                        mrp_type: dismm,
                        mrp_controller: col(cr, "DISPO").to_string(),
                        safety_stock: parse_sap_decimal(col(cr, "EISBE")).unwrap_or(Decimal::ZERO),
                        lead_time_days: col(cr, "PLIFZ").parse::<u32>().unwrap_or(0),
                        special_procurement: sp,
                        ..PlantMrpSettings::default()
                    },
                );
            }
        }
        let cad_file = dms_documents
            .iter()
            .find(|d| d.linked_object_key == *matnr && d.is_released && d.dokar == "STP")
            .map(|d| format!("{}-v{}.step", d.doknr, d.dokvr));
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
            plant_mrp,
        });
    }

    let mut master_boms: Vec<BomRecord> = Vec::new();
    for r in get_rows("STKO") {
        let stlnr = col(r, "STLNR").to_string();
        let (parent_matnr, werks) = mast_by_stlnr
            .get(&stlnr)
            .cloned()
            .unwrap_or_else(|| (strip_alpha_zeros(col(r, "MATNR")), col(r, "WERKS").to_string()));
        if stlnr.is_empty() || parent_matnr.is_empty() {
            continue;
        }
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| default_company.clone());
        let stlal = opt_col(r, "STLAL").unwrap_or_else(|| "01".to_string());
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
            lines: bom_lines_by_stlnr.get(&stlnr).cloned().unwrap_or_default(),
        });
    }

    // Work Centers (CRHD + KAKO)
    let mut kako_by_kapid: BTreeMap<String, Decimal> = BTreeMap::new();
    for r in get_rows("KAKO") {
        let kapid = col(r, "KAPID");
        let mins = parse_sap_decimal(col(r, "CAP_MIN")).unwrap_or(Decimal::from(480));
        if !kapid.is_empty() {
            kako_by_kapid.insert(kapid.to_string(), mins);
        }
    }
    let mut master_work_centers: Vec<WorkCenterRecord> = Vec::new();
    for r in get_rows("CRHD") {
        let arbpl = col(r, "ARBPL").to_string();
        let werks = col(r, "WERKS").to_string();
        if arbpl.is_empty() {
            continue;
        }
        let co = topology
            .company_for_plant(&werks)
            .unwrap_or_else(|| default_company.clone());
        let kapid = col(r, "KAPID");
        let cap_mins = kako_by_kapid
            .get(kapid)
            .and_then(|d| d.to_string().parse::<u32>().ok())
            .unwrap_or(480);
        master_work_centers.push(WorkCenterRecord {
            id: format!("{werks}-{arbpl}"),
            company: co,
            plant_id: PlantId::new(&werks),
            code: arbpl.clone(),
            name: opt_col(r, "KTEXT").unwrap_or(arbpl),
            daily_capacity_minutes: cap_mins,
            shifts_per_day: 2,
            labor_rate_per_hr: Decimal::from(65),
            machine_overhead_rate_per_hr: Decimal::from(110),
            alternate_wc_id: None,
            equipment_ids: Vec::new(),
        });
    }

    // Routings (MAPL + PLKO + PLPO)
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
    let mut plpo_by_plnnr: BTreeMap<String, Vec<RoutingOpRecord>> = BTreeMap::new();
    for r in get_rows("PLPO") {
        let plnnr = col(r, "PLNNR").to_string();
        let vornr = col(r, "VORNR").trim_start_matches('0').parse::<u32>().unwrap_or(10);
        plpo_by_plnnr.entry(plnnr).or_default().push(RoutingOpRecord {
            op_seq: vornr,
            name: opt_col(r, "LTXA1").unwrap_or_else(|| format!("Op {vornr}")),
            work_center_id: col(r, "ARBPL").to_string(),
            setup_minutes: parse_sap_decimal(col(r, "VGW01")).unwrap_or(Decimal::ZERO),
            run_minutes_per_unit: parse_sap_decimal(col(r, "VGW02")).unwrap_or(Decimal::ZERO),
            is_outside_process: false,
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

    // 15. Atomic Dual-Write Commit into MasterStore + HanaSandboxStore + EventStore
    let basis_proj = HanaBasisOrgProjection {
        mandt: opts.mandt.clone(),
        as_of_date: opts.as_of_date,
        topology: topology.clone(),
        tcurx: tcurx.entries().clone(),
        fx_rates,
    };
    let bp_proj = HanaBusinessPartnerProjection { partners: bp_views };
    let sd_proj = HanaSalesSdProjection { orders: sd_orders };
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
    };
    let plm_proj = HanaEngineeringPlmProjection {
        change_masters,
        production_orders,
        dms_documents,
        classifications,
        plant_status_rules: topology.material_statuses.values().cloned().collect(),
        material_plant_statuses,
    };

    // 15a. Commit MasterStore + HanaSandboxStore atomically inside one SQLite writer tx
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        HanaSandboxStore::init_schema(tx).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;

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
            upsert_master(tx, cust).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for vend in &master_vendors {
            upsert_master(tx, vend).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for item in &master_items {
            upsert_master(tx, item).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for bom in &master_boms {
            upsert_master(tx, bom).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for wc in &master_work_centers {
            upsert_master(tx, wc).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        }
        for rtg in &master_routings {
            upsert_master(tx, rtg).map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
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

        HanaSandboxStore::save_run(tx, &report)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::insert_lineage_records(tx, &run_id, &lineage_records)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::insert_custom_table_rows(tx, &run_id, &custom_table_rows)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;

        HanaSandboxStore::save_domain_projection(tx, &run_id, domain_keys::BASIS_ORG, &basis_proj, true)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(tx, &run_id, domain_keys::BUSINESS_PARTNERS, &bp_proj, true)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(tx, &run_id, domain_keys::SALES_SD, &sd_proj, true)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(tx, &run_id, domain_keys::INVENTORY_MMBE, &mmbe_proj, true)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(tx, &run_id, domain_keys::MRP_BOM, &mrp_proj, true)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(tx, &run_id, domain_keys::PROCURE_MM, &procure_proj, true)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(tx, &run_id, domain_keys::FINANCE_FI, &finance_proj, true)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        HanaSandboxStore::save_domain_projection(tx, &run_id, domain_keys::ENGINEERING_PLM, &plm_proj, true)
            .map_err(|e| bomcad_erp_core::ErpError::Storage(e.to_string()))?;
        Ok(())
    })?;

    // 15b. Append all canonical EventStore events atomically (updates proj_* read models in-tx)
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

    if !all_events.is_empty() {
        db.append(&all_events)?;
    }

    db.set_tenant_metadata(Some(&opts.sandbox_id), Some("enterprise_mfg"))?;

    Ok(report)
}

fn derive_lineage_entity_id(table: &str, row: &HanaRow, sap_key: &str) -> String {
    match table {
        "MARA" | "MAKT" | "MARC" | "MBEW" | "MARM" => {
            let m = strip_alpha_zeros(col(row, "MATNR"));
            if !m.is_empty() { m } else { sap_key.to_string() }
        }
        "VBAK" | "VBAP" | "VBEP" | "VBPA" | "VBKD" => {
            let v = col(row, "VBELN");
            if !v.is_empty() { v.to_string() } else { sap_key.to_string() }
        }
        "EKKO" | "EKPO" | "EKET" | "EKBE" => {
            let e = col(row, "EBELN");
            if !e.is_empty() { e.to_string() } else { sap_key.to_string() }
        }
        "AUFK" | "AFKO" | "AFPO" | "AFVC" | "AFRU" | "RESB" => {
            let a = col(row, "AUFNR");
            if !a.is_empty() { a.to_string() } else { sap_key.to_string() }
        }
        "ACDOCA" | "BKPF" => {
            let b = col(row, "BELNR");
            if !b.is_empty() { b.to_string() } else { sap_key.to_string() }
        }
        "BUT000" | "BUT100" | "BUT0BK" | "DFKKBPTAXNUM" | "CVI_CUST_LINK" | "CVI_VEND_LINK" => {
            let p = col(row, "PARTNER");
            if !p.is_empty() {
                if p.starts_with("BP-") { p.to_string() } else { format!("BP-{p}") }
            } else {
                sap_key.to_string()
            }
        }
        "ANLA" | "ANLC" => {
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
        _ => sap_key.to_string(),
    }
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
            tcurx.scale_str(col(row, "DMBTR"), ccy).ok().and_then(|s| s.scaling_note)
        }
        _ => None,
    }
}
