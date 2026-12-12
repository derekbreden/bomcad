use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use bomcad_ecm::{
    BlastRadiusInput, BlastRadiusOptions, BlastRadiusReport, DraftEcoInput, EcmEngine, EcoId,
    EcoReason, Interchangeability as EcmInterchangeability, PartRevision, RevisionBomLine,
    RevisionRegistry, RevisionStatus, SceneRef,
};
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, CompanyProfile, CompliancePack, CostCenter, Currency,
    CustomerId, ErpOrigin, EventStore, FiscalPeriod, FxTable, InvoiceKind, JournalEntry,
    JournalLine, LotId, Money, PartId, PartyTaxInfo, PlantId, PlantProfile, Qty, Revision, Role,
    SerialNo, SqliteWalServerStore, StorageLocation, TaxInvoice, TaxInvoiceLine, Unit, VendorId,
    WbsId, accounts,
};
use bomcad_eto::{
    BillingMilestone, BomLineMaturity, CreateEtoProjectInput, EtoProject, MilestoneBillingInput,
    ProgressiveBom, ProgressiveBomLine, QStockReceiptInput, RevenueRecognitionMode, WbsElement,
    WbsPhase, WbsStatus, bill_milestone, earned_value, freeze_progressive_bom,
    receive_q_stock_from_po, release_frozen_procurement, release_provisional_procurement,
};
use bomcad_field::{
    AsBuiltComponent, InstalledAsset, Interchangeability as FieldInterchangeability,
    RegisterAssetInput, SiteLocation, SpareCatalog, SpareCatalogPrice, SupersessionMap,
    SupersessionRule, TestCertificate, resolve_spare_from_3d_pick,
};
use bomcad_finance::{
    ApPaymentRequest, ArReceiptRequest, FinanceEngine, PayrollBatch, PayrollCostCenterLine,
};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig, StockBucket,
    StockLedger, ValuationMethod,
};
use bomcad_mrp::{
    BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart,
    ScheduledReceipt, SupplySource, run_mrp,
};
use bomcad_ops::{
    CompleteOrderInput, ComponentReservation, CreateWorkOrderInput, KitIssueLine,
    OperationConfirmationInput, OpsEngine, Routing, RoutingId, RoutingOperation, WorkCenter,
    WorkCenterId, WorkCenterKind, WorkOrder, WorkOrderId,
};
use bomcad_procure::{
    AllocationBasis, GoodsReceiptLineInput, GoodsReceiptRequest, LandedCostCharge,
    LandedCostPostingContext, LandedCostTargetLine, LandedCostType, MatchTolerance, PoLine,
    PriceBreak, PurchaseOrder, PurchasingInfoRecord, SourcingCatalog, ThreeWayMatchResult, Vendor,
    VendorInvoice, VendorInvoiceLine, allocate_landed_cost, best_source_for,
    match_and_post_vendor_invoice,
};
use bomcad_quality::{
    Characteristic, CheckVerdict, CorrectiveAction, DigitalCheckEvidence, DigitalCheckKind,
    Disposition, DispositionDecision, EffectivenessVerification, InspectionPlan, InspectionPlanId,
    InspectionStage, InspectionVerdict, NcrSeverity, OpenCapaInput, OpenNcrInput,
    PhysicalMeasurement, QualityEngine, RecordInspectionInput,
};
use bomcad_sales::{
    AtpQuery, CustomerMaster, CustomerTier, DiscountRule, GlobalAtpNetwork,
    PlantInventorySnapshot, PriceList, PriceListEntry, QuoteLineRequest, SalesInvoiceRequest,
    SalesMasterCatalog, SalesOrder, SalesQuote, ShipmentLineInput, ShipmentRequest, TransferLane,
    VolumeTier, allocate_sales_order, evaluate_atp_ctp, invoice_sales_order, ship_sales_order,
};
use chrono::{NaiveDate, NaiveTime};
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;

use crate::cad::generate_cad_and_project_files;
use crate::compliance_gen::{
    FiscalYearComplianceInput, build_de_eu_pack, build_us_tax_pack, de_seller_tax_info,
    generate_and_validate_compliance_bundle, mx_seller_tax_info, us_seller_tax_info,
};
use crate::docs_gen::{DocsGenerationInput, generate_and_verify_pdf_docs};
use crate::phase2_gen::{
    Phase2GenerationInput, Phase2StateSnapshot, populate_wms_mes_pm_and_wire,
    write_phase2_state_snapshot,
};
use crate::sap::generate_sap_federation_and_audit;
use crate::types::{
    EcoMeshPair, EntityCloseSummary, ErpStateSnapshot, FieldPickSummary, FiscalYearSummary,
    SimulationConfig, SimulationReport,
};

const WRITER: &str = "volttrack-sim";

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid simulation date")
}

fn month_end(y: i32, m: u32) -> NaiveDate {
    if m == 12 {
        d(y, 12, 31)
    } else {
        d(y, m + 1, 1).pred_opt().expect("valid month end")
    }
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal literal")
}

fn round2(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
}

fn admin_actor() -> Actor {
    Actor {
        id: "volttrack-controller".into(),
        display_name: "VoltTrack Global Operations Controller".into(),
        roles: vec![
            Role::Admin,
            Role::Accountant,
            Role::Buyer,
            Role::Engineer,
            Role::Planner,
            Role::SalesRep,
            Role::WarehouseOperator,
            Role::ShopFloorOperator,
            Role::QualityInspector,
        ],
        allowed_companies: vec![
            CompanyCode::from("US01"),
            CompanyCode::from("DE01"),
            CompanyCode::from("MX01"),
        ],
        allowed_plants: vec![
            PlantId::from("US-01"),
            PlantId::from("DE-01"),
            PlantId::from("MX-01"),
        ],
    }
}

fn build_companies_and_plants() -> (Vec<CompanyProfile>, Vec<PlantProfile>) {
    let companies = vec![
        CompanyProfile {
            code: CompanyCode::from("US01"),
            legal_name: "VoltTrack Motion Systems Inc.".into(),
            country_iso2: "US".into(),
            functional_currency: Currency::USD,
            tax_id: "47-4829104".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapS4Hana,
        },
        CompanyProfile {
            code: CompanyCode::from("DE01"),
            legal_name: "VoltTrack Motion Systems GmbH".into(),
            country_iso2: "DE".into(),
            functional_currency: Currency::EUR,
            tax_id: "DE812345678".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapS4Hana,
        },
        CompanyProfile {
            code: CompanyCode::from("MX01"),
            legal_name: "VoltTrack Motion Systems de Mexico S.A. de C.V.".into(),
            country_iso2: "MX".into(),
            functional_currency: Currency::MXN,
            tax_id: "VTM200101AB1".into(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapBusinessOne,
        },
    ];

    let plants = vec![
        PlantProfile {
            id: PlantId::from("US-01"),
            company: CompanyCode::from("US01"),
            name: "Omaha Heavy Reel & ETO Crane Plant".into(),
            city: "Omaha".into(),
            country_iso2: "US".into(),
            calendar_id: "US-01".into(),
            default_storage_location: StorageLocation::from("RAW1"),
        },
        PlantProfile {
            id: PlantId::from("DE-01"),
            company: CompanyCode::from("DE01"),
            name: "Weil am Rhein Master Engineering & Rail/Slip-Ring HQ".into(),
            city: "Weil am Rhein".into(),
            country_iso2: "DE".into(),
            calendar_id: "DE-01".into(),
            default_storage_location: StorageLocation::from("RAW1"),
        },
        PlantProfile {
            id: PlantId::from("MX-01"),
            company: CompanyCode::from("MX01"),
            name: "Monterrey Festoon & Harness Assembly Subsidiary (SAP B1)".into(),
            city: "Monterrey".into(),
            country_iso2: "MX".into(),
            calendar_id: "MX-01".into(),
            default_storage_location: StorageLocation::from("RAW1"),
        },
    ];

    (companies, plants)
}

/// Builds a realistic 12-month FX rate table for `EUR/USD`, `USD/MXN`, and `EUR/MXN` with monthly swings.
fn build_fx_table(fy: i32) -> Result<FxTable> {
    let mut fx = FxTable::new();
    let monthly_rates: [(u32, &str, &str); 12] = [
        (1, "1.0800", "17.2000"),
        (2, "1.0860", "17.4500"),
        (3, "1.0940", "17.7000"),
        (4, "1.0910", "17.5500"),
        (5, "1.1020", "17.9000"),
        (6, "1.1080", "18.1500"),
        (7, "1.1040", "18.0500"),
        (8, "1.1120", "18.3000"),
        (9, "1.1180", "18.4500"),
        (10, "1.1150", "18.3500"),
        (11, "1.1210", "18.5500"),
        (12, "1.1250", "18.6000"),
    ];

    for (m, eur_usd_s, usd_mxn_s) in monthly_rates {
        let eur_usd = dec(eur_usd_s);
        let usd_mxn = dec(usd_mxn_s);
        let eur_mxn = (eur_usd * usd_mxn).round_dp(6);

        let start = d(fy, m, 1);
        let end = month_end(fy, m);
        for dt in [start, end] {
            fx.add_rate(Currency::EUR, Currency::USD, eur_usd, dt, "ECB")?;
            fx.add_rate(Currency::USD, Currency::MXN, usd_mxn, dt, "BANXICO")?;
            fx.add_rate(Currency::EUR, Currency::MXN, eur_mxn, dt, "ECB-CROSS")?;
        }
    }
    Ok(fx)
}

/// Builds the unified 3-company `LedgerPolicy` registering every raw, subassembly, and finished SKU.
fn build_ledger_policy(fx_table: &FxTable) -> LedgerPolicy {
    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_writer(WRITER)
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("DE01", Currency::EUR)
        .with_company_currency("MX01", Currency::MXN);
    policy.fx_table = fx_table.clone();

    let parts_spec: &[(&str, Unit, InventoryClass, ValuationMethod)] = &[
        ("VT-CU-BUSBAR", Unit::M, InventoryClass::Raw, ValuationMethod::MovingAverage),
        ("VT-MOTOR-IEC100", Unit::Ea, InventoryClass::Raw, ValuationMethod::Fifo),
        ("VT-MOTOR-IEC132", Unit::Ea, InventoryClass::Raw, ValuationMethod::Fifo),
        ("VT-CABLE-400V", Unit::M, InventoryClass::Raw, ValuationMethod::MovingAverage),
        ("VT-BRUSH-V4", Unit::Ea, InventoryClass::Raw, ValuationMethod::MovingAverage),
        ("VT-ADAPT-KIT-MCR4", Unit::Ea, InventoryClass::Raw, ValuationMethod::MovingAverage),
        ("VT-DRUM-600", Unit::Ea, InventoryClass::Raw, ValuationMethod::Fifo),
        ("VT-DRUM-800", Unit::Ea, InventoryClass::Raw, ValuationMethod::Fifo),
        ("VT-CRANE-BRACKET", Unit::Ea, InventoryClass::Raw, ValuationMethod::Fifo),
        ("VT-SLIPRING-8P", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::MovingAverage),
        ("VT-CR-4P-400A", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::MovingAverage),
        ("VT-FESTOON-TROLLEY", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::MovingAverage),
        ("VT-MCR-600-ATEX", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::Fifo),
        ("VT-MCR-800-ATEX", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::Fifo),
        ("VT-PORT-CRANE-SYS", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::Fifo),
        ("DOC-MANUAL-DE", Unit::Ea, InventoryClass::FinishedGoods, ValuationMethod::MovingAverage),
    ];

    for &(part_id, unit, inv_class, method) in parts_spec {
        let cfg = PartValuationConfig::new(part_id, unit, method, inv_class, Currency::USD);
        policy.register_part(cfg);
    }

    policy
}

fn build_sourcing_catalog(
    fy: i32,
    actor: &Actor,
    store: &dyn EventStore,
) -> Result<SourcingCatalog> {
    let mut cat = SourcingCatalog::new();
    let eff = d(fy, 1, 1);
    let us01 = CompanyCode::from("US01");

    let vendors = [
        Vendor {
            id: VendorId::from("VEND-MCM-US"),
            name: "Midwest Copper Metals LLC".into(),
            country: "US".into(),
            tax_id: Some("47-8812345".into()),
            default_currency: Currency::USD,
            payment_terms: "Net 30".into(),
            preferred_rank: 1,
            active: true,
            email: Some("orders@midwestcopper.example".into()),
            notes: Some("Primary US copper busbar mill".into()),
        },
        Vendor {
            id: VendorId::from("VEND-NORDDRIVE-DE"),
            name: "NordDrive Industrial GmbH".into(),
            country: "DE".into(),
            tax_id: Some("DE555444333".into()),
            default_currency: Currency::EUR,
            payment_terms: "Net 30".into(),
            preferred_rank: 1,
            active: true,
            email: Some("vertrieb@norddrive.example".into()),
            notes: Some("ATEX Zone 1 IEC gearmotors".into()),
        },
        Vendor {
            id: VendorId::from("VEND-SCHWARZWALD-DE"),
            name: "Schwarzwald Carbon AG".into(),
            country: "DE".into(),
            tax_id: Some("DE444333222".into()),
            default_currency: Currency::EUR,
            payment_terms: "Net 30".into(),
            preferred_rank: 1,
            active: true,
            email: Some("sales@schwarzwald-carbon.example".into()),
            notes: None,
        },
        Vendor {
            id: VendorId::from("VEND-RHEINKABEL-DE"),
            name: "RheinKabel Werk GmbH".into(),
            country: "DE".into(),
            tax_id: Some("DE333222111".into()),
            default_currency: Currency::EUR,
            payment_terms: "Net 30".into(),
            preferred_rank: 1,
            active: true,
            email: Some("orders@rheinkabel.example".into()),
            notes: None,
        },
        Vendor {
            id: VendorId::from("VEND-OMAHA-STEEL-US"),
            name: "Heartland Structural Steel Fab Inc.".into(),
            country: "US".into(),
            tax_id: Some("47-7711223".into()),
            default_currency: Currency::USD,
            payment_terms: "Net 30".into(),
            preferred_rank: 1,
            active: true,
            email: Some("estimating@heartlandsteel.example".into()),
            notes: None,
        },
        Vendor {
            id: VendorId::from("VEND-ACERO-MX"),
            name: "Aceros y Troquelados de Monterrey SA de CV".into(),
            country: "MX".into(),
            tax_id: Some("ATM180405KL9".into()),
            default_currency: Currency::MXN,
            payment_terms: "Net 30".into(),
            preferred_rank: 2,
            active: true,
            email: Some("ventas@acerosmty.example".into()),
            notes: None,
        },
    ];
    for v in vendors {
        cat.upsert_vendor(v, &us01, None, actor, store, WRITER)?;
    }

    let pirs = [
        PurchasingInfoRecord {
            id: "PIR-MCM-CU".into(),
            vendor_id: VendorId::from("VEND-MCM-US"),
            part_id: PartId::from("VT-CU-BUSBAR"),
            vendor_part_number: Some("MCM-CU-40X10".into()),
            unit: Unit::M,
            currency: Currency::USD,
            price_breaks: vec![
                PriceBreak { min_qty: dec("20"), unit_price: dec("44.00") },
                PriceBreak { min_qty: dec("100"), unit_price: dec("40.00") },
                PriceBreak { min_qty: dec("300"), unit_price: dec("38.00") },
            ],
            pack_size: dec("10"),
            moq: dec("20"),
            lead_days: 10,
            preferred_rank: 1,
            country: "US".into(),
            tax_id: Some("47-8812345".into()),
            valid_from: Some(eff),
            valid_to: None,
            active: true,
        },
        PurchasingInfoRecord {
            id: "PIR-ND-IEC100".into(),
            vendor_id: VendorId::from("VEND-NORDDRIVE-DE"),
            part_id: PartId::from("VT-MOTOR-IEC100"),
            vendor_part_number: Some("ND-IEC100-EX".into()),
            unit: Unit::Ea,
            currency: Currency::EUR,
            price_breaks: vec![
                PriceBreak { min_qty: dec("2"), unit_price: dec("1150.00") },
                PriceBreak { min_qty: dec("10"), unit_price: dec("1080.00") },
            ],
            pack_size: Decimal::ONE,
            moq: dec("2"),
            lead_days: 14,
            preferred_rank: 1,
            country: "DE".into(),
            tax_id: Some("DE555444333".into()),
            valid_from: Some(eff),
            valid_to: None,
            active: true,
        },
        PurchasingInfoRecord {
            id: "PIR-ND-IEC132".into(),
            vendor_id: VendorId::from("VEND-NORDDRIVE-DE"),
            part_id: PartId::from("VT-MOTOR-IEC132"),
            vendor_part_number: Some("ND-IEC132-EX".into()),
            unit: Unit::Ea,
            currency: Currency::EUR,
            price_breaks: vec![
                PriceBreak { min_qty: dec("1"), unit_price: dec("1620.00") },
                PriceBreak { min_qty: dec("5"), unit_price: dec("1520.00") },
            ],
            pack_size: Decimal::ONE,
            moq: Decimal::ONE,
            lead_days: 18,
            preferred_rank: 1,
            country: "DE".into(),
            tax_id: Some("DE555444333".into()),
            valid_from: Some(eff),
            valid_to: None,
            active: true,
        },
        PurchasingInfoRecord {
            id: "PIR-SC-BRUSH".into(),
            vendor_id: VendorId::from("VEND-SCHWARZWALD-DE"),
            part_id: PartId::from("VT-BRUSH-V4"),
            vendor_part_number: Some("SC-AG-V4".into()),
            unit: Unit::Ea,
            currency: Currency::EUR,
            price_breaks: vec![
                PriceBreak { min_qty: dec("20"), unit_price: dec("24.00") },
                PriceBreak { min_qty: dec("100"), unit_price: dec("21.50") },
            ],
            pack_size: dec("10"),
            moq: dec("20"),
            lead_days: 7,
            preferred_rank: 1,
            country: "DE".into(),
            tax_id: Some("DE444333222".into()),
            valid_from: Some(eff),
            valid_to: None,
            active: true,
        },
        PurchasingInfoRecord {
            id: "PIR-RK-CABLE".into(),
            vendor_id: VendorId::from("VEND-RHEINKABEL-DE"),
            part_id: PartId::from("VT-CABLE-400V"),
            vendor_part_number: Some("RK-4G16-REEL".into()),
            unit: Unit::M,
            currency: Currency::EUR,
            price_breaks: vec![
                PriceBreak { min_qty: dec("100"), unit_price: dec("18.00") },
                PriceBreak { min_qty: dec("500"), unit_price: dec("16.50") },
            ],
            pack_size: dec("50"),
            moq: dec("100"),
            lead_days: 10,
            preferred_rank: 1,
            country: "DE".into(),
            tax_id: Some("DE333222111".into()),
            valid_from: Some(eff),
            valid_to: None,
            active: true,
        },
        PurchasingInfoRecord {
            id: "PIR-HSS-DRUM600".into(),
            vendor_id: VendorId::from("VEND-OMAHA-STEEL-US"),
            part_id: PartId::from("VT-DRUM-600"),
            vendor_part_number: Some("HSS-DRUM-600".into()),
            unit: Unit::Ea,
            currency: Currency::USD,
            price_breaks: vec![
                PriceBreak { min_qty: dec("2"), unit_price: dec("540.00") },
                PriceBreak { min_qty: dec("10"), unit_price: dec("490.00") },
            ],
            pack_size: Decimal::ONE,
            moq: dec("2"),
            lead_days: 12,
            preferred_rank: 1,
            country: "US".into(),
            tax_id: Some("47-7711223".into()),
            valid_from: Some(eff),
            valid_to: None,
            active: true,
        },
        PurchasingInfoRecord {
            id: "PIR-HSS-DRUM800".into(),
            vendor_id: VendorId::from("VEND-OMAHA-STEEL-US"),
            part_id: PartId::from("VT-DRUM-800"),
            vendor_part_number: Some("HSS-DRUM-800".into()),
            unit: Unit::Ea,
            currency: Currency::USD,
            price_breaks: vec![
                PriceBreak { min_qty: dec("1"), unit_price: dec("780.00") },
                PriceBreak { min_qty: dec("5"), unit_price: dec("720.00") },
            ],
            pack_size: Decimal::ONE,
            moq: Decimal::ONE,
            lead_days: 14,
            preferred_rank: 1,
            country: "US".into(),
            tax_id: Some("47-7711223".into()),
            valid_from: Some(eff),
            valid_to: None,
            active: true,
        },
        PurchasingInfoRecord {
            id: "PIR-HSS-BRK".into(),
            vendor_id: VendorId::from("VEND-OMAHA-STEEL-US"),
            part_id: PartId::from("VT-CRANE-BRACKET"),
            vendor_part_number: Some("HSS-CRANE-BRK-A".into()),
            unit: Unit::Ea,
            currency: Currency::USD,
            price_breaks: vec![
                PriceBreak { min_qty: dec("5"), unit_price: dec("340.00") },
                PriceBreak { min_qty: dec("20"), unit_price: dec("310.00") },
            ],
            pack_size: Decimal::ONE,
            moq: dec("5"),
            lead_days: 14,
            preferred_rank: 1,
            country: "US".into(),
            tax_id: Some("47-7711223".into()),
            valid_from: Some(eff),
            valid_to: None,
            active: true,
        },
        PurchasingInfoRecord {
            id: "PIR-HSS-SR8P".into(),
            vendor_id: VendorId::from("VEND-OMAHA-STEEL-US"),
            part_id: PartId::from("VT-SLIPRING-8P"),
            vendor_part_number: Some("SR-8P-ATEX-EXT".into()),
            unit: Unit::Ea,
            currency: Currency::USD,
            price_breaks: vec![
                PriceBreak { min_qty: dec("2"), unit_price: dec("920.00") },
                PriceBreak { min_qty: dec("10"), unit_price: dec("860.00") },
            ],
            pack_size: Decimal::ONE,
            moq: dec("2"),
            lead_days: 28,
            preferred_rank: 1,
            country: "US".into(),
            tax_id: Some("47-7711223".into()),
            valid_from: Some(eff),
            valid_to: None,
            active: true,
        },
        PurchasingInfoRecord {
            id: "PIR-ATM-CABLE".into(),
            vendor_id: VendorId::from("VEND-ACERO-MX"),
            part_id: PartId::from("VT-CABLE-400V"),
            vendor_part_number: Some("ATM-CABLE-4G16".into()),
            unit: Unit::M,
            currency: Currency::MXN,
            price_breaks: vec![
                PriceBreak { min_qty: dec("100"), unit_price: dec("340.00") },
                PriceBreak { min_qty: dec("400"), unit_price: dec("310.00") },
            ],
            pack_size: dec("50"),
            moq: dec("100"),
            lead_days: 8,
            preferred_rank: 2,
            country: "MX".into(),
            tax_id: Some("ATM180405KL9".into()),
            valid_from: Some(eff),
            valid_to: None,
            active: true,
        },
    ];
    for pir in pirs {
        cat.upsert_pir(pir, &us01, None, actor, store, WRITER)?;
    }

    Ok(cat)
}

fn build_ops_engine() -> Result<OpsEngine> {
    let cal_us = BusinessCalendar::standard_mon_fri("US-01");
    let cal_de = BusinessCalendar::standard_mon_fri("DE-01");
    let cal_mx = BusinessCalendar::standard_mon_fri("MX-01");
    let mut ops = OpsEngine::new(WRITER);

    let work_centers = [
        WorkCenter::new("WC-US-FAB", PlantId::from("US-01"), "Omaha Drum & Bracket Weld Cell", WorkCenterKind::Cnc, 480, dec("78.00"), dec("45.00"), cal_us.clone()).with_currency(Currency::USD),
        WorkCenter::new("WC-US-ASM", PlantId::from("US-01"), "Omaha Heavy Motorized Reel Assembly", WorkCenterKind::Assembly, 480, dec("72.00"), dec("30.00"), cal_us.clone()).with_currency(Currency::USD),
        WorkCenter::new("WC-US-TEST", PlantId::from("US-01"), "Omaha ATEX Hi-Pot & Torque Test Bench", WorkCenterKind::TestBench, 480, dec("85.00"), dec("40.00"), cal_us).with_currency(Currency::USD),
        WorkCenter::new("WC-DE-CNC", PlantId::from("DE-01"), "Weil am Rhein Copper Rail Extrusion & CNC", WorkCenterKind::Cnc, 480, dec("82.00"), dec("55.00"), cal_de.clone()).with_currency(Currency::EUR),
        WorkCenter::new("WC-DE-ASM", PlantId::from("DE-01"), "Weil am Rhein Slip-Ring Cleanroom Assembly", WorkCenterKind::Assembly, 480, dec("76.00"), dec("35.00"), cal_de).with_currency(Currency::EUR),
        WorkCenter::new("WC-MX-HARN", PlantId::from("MX-01"), "Monterrey Festoon Harness Cut & Crimp", WorkCenterKind::Wiring, 480, dec("420.00"), dec("180.00"), cal_mx.clone()).with_currency(Currency::MXN),
        WorkCenter::new("WC-MX-ASM", PlantId::from("MX-01"), "Monterrey Festoon Trolley Final Assembly", WorkCenterKind::Assembly, 480, dec("460.00"), dec("210.00"), cal_mx).with_currency(Currency::MXN),
    ];
    for wc in work_centers {
        ops.register_work_center(wc)?;
    }

    let op = |seq: u32, wc: &str, desc: &str, setup: Decimal, run: Decimal| RoutingOperation {
        seq,
        work_center_id: WorkCenterId::new(wc),
        description: desc.into(),
        setup_minutes: setup,
        run_minutes_per_unit: run,
        queue_minutes: Decimal::ZERO,
        linked_plate_or_guide: None,
    };

    let routings = [
        Routing {
            id: RoutingId::new("RTG-US-MCR600"),
            part_id: PartId::from("VT-MCR-600-ATEX"),
            plant: PlantId::from("US-01"),
            revision: Revision::new("A"),
            operations: vec![
                op(10, "WC-US-ASM", "Mount IEC100 gearmotor, 600mm drum & slip ring", dec("30"), dec("90")),
                op(20, "WC-US-TEST", "ATEX Zone 1 dielectric Hi-Pot & pull torque FAT", dec("20"), dec("45")),
            ],
        },
        Routing {
            id: RoutingId::new("RTG-US-MCR800"),
            part_id: PartId::from("VT-MCR-800-ATEX"),
            plant: PlantId::from("US-01"),
            revision: Revision::new("A"),
            operations: vec![
                op(10, "WC-US-ASM", "Mount IEC132 gearmotor, 800mm heavy drum & 12-pole slip ring", dec("45"), dec("120")),
                op(20, "WC-US-TEST", "ATEX Zone 1 heavy port-crane load test", dec("30"), dec("60")),
            ],
        },
        Routing {
            id: RoutingId::new("RTG-US-ETO-CRANE"),
            part_id: PartId::from("VT-PORT-CRANE-SYS"),
            plant: PlantId::from("US-01"),
            revision: Revision::new("A"),
            operations: vec![
                op(10, "WC-US-FAB", "Fabricate STS crane festoon brackets & copper busbar skids", dec("60"), dec("240")),
                op(20, "WC-US-TEST", "Full STS port-crane electrification FAT", dec("45"), dec("120")),
            ],
        },
        Routing {
            id: RoutingId::new("RTG-DE-SLIPRING"),
            part_id: PartId::from("VT-SLIPRING-8P"),
            plant: PlantId::from("DE-01"),
            revision: Revision::new("A"),
            operations: vec![
                op(10, "WC-DE-CNC", "Machine copper slip-ring rotor & insulation sleeves", dec("25"), dec("55")),
                op(20, "WC-DE-ASM", "Assemble silver-graphite brush blocks & ATEX housing", dec("15"), dec("40")),
            ],
        },
        Routing {
            id: RoutingId::new("RTG-DE-RAIL"),
            part_id: PartId::from("VT-CR-4P-400A"),
            plant: PlantId::from("DE-01"),
            revision: Revision::new("A"),
            operations: vec![
                op(10, "WC-DE-CNC", "Cut & punch 4-pole 400A copper busbar & PVC shroud", dec("20"), dec("35")),
                op(20, "WC-DE-ASM", "Fit collector trolley shoes & hanger clamps", dec("15"), dec("25")),
            ],
        },
        Routing {
            id: RoutingId::new("RTG-MX-TROLLEY"),
            part_id: PartId::from("VT-FESTOON-TROLLEY"),
            plant: PlantId::from("MX-01"),
            revision: Revision::new("A"),
            operations: vec![
                op(10, "WC-MX-HARN", "Cut & terminate 400V festoon harness leads", dec("20"), dec("30")),
                op(20, "WC-MX-ASM", "Assemble I-beam steel trolley, rollers & neoprene saddle", dec("15"), dec("35")),
            ],
        },
    ];
    for r in routings {
        ops.register_routing(r)?;
    }

    Ok(ops)
}

fn build_sales_catalog_and_lanes(
    fy: i32,
    actor: &Actor,
    store: &dyn EventStore,
) -> Result<(SalesMasterCatalog, Vec<TransferLane>)> {
    let mut sales = SalesMasterCatalog::new();
    let eff = d(fy, 1, 1);

    let customers = [
        CustomerMaster {
            id: CustomerId::from("CUST-US-OMAHA-TAX"),
            company: CompanyCode::from("US01"),
            default_plant: PlantId::from("US-01"),
            tier: CustomerTier::Oem,
            tax_info: PartyTaxInfo {
                legal_name: "Midwest Intermodal Terminals LLC".into(),
                tax_id: "81-5520911".into(),
                country_iso2: "US".into(),
                postal_code: "68106".into(),
                state: "NE".into(),
                city: "Omaha".into(),
                street: "4500 Dodge St".into(),
                tax_regime: None,
                email: Some("ap@midwestintermodal.example".into()),
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            currency: Currency::USD,
            payment_terms: "Net 30".into(),
            payment_days: 30,
            payment_method: "ACH".into(),
            payment_form: "WIRE".into(),
            buyer_reference: Some("PO-MIDWEST-8821".into()),
            credit_limit: Money::new(dec("1500000.00"), Currency::USD),
            price_list_id: "PL-US-2026".into(),
            negotiated_discount_pct: Decimal::ZERO,
            active: true,
        },
        CustomerMaster {
            id: CustomerId::from("CUST-US-HEARTLAND-EX"),
            company: CompanyCode::from("US01"),
            default_plant: PlantId::from("US-01"),
            tier: CustomerTier::Oem,
            tax_info: PartyTaxInfo {
                legal_name: "Heartland Crane & Hoist Corp.".into(),
                tax_id: "47-9102834".into(),
                country_iso2: "US".into(),
                postal_code: "68114".into(),
                state: "NE".into(),
                city: "Omaha".into(),
                street: "8800 West Dodge Rd".into(),
                tax_regime: None,
                email: Some("ap@heartlandcrane.example".into()),
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: Some("NE-MFG-2026-VT01".into()),
            },
            currency: Currency::USD,
            payment_terms: "Net 30".into(),
            payment_days: 30,
            payment_method: "ACH".into(),
            payment_form: "WIRE".into(),
            buyer_reference: Some("PO-HEARTLAND-992".into()),
            credit_limit: Money::new(dec("2000000.00"), Currency::USD),
            price_list_id: "PL-US-2026".into(),
            negotiated_discount_pct: Decimal::ZERO,
            active: true,
        },
        CustomerMaster {
            id: CustomerId::from("CUST-US-TACOMA-PORT"),
            company: CompanyCode::from("US01"),
            default_plant: PlantId::from("US-01"),
            tier: CustomerTier::Oem,
            tax_info: PartyTaxInfo {
                legal_name: "Pacific Northwest Port Authority Terminals".into(),
                tax_id: "91-6004422".into(),
                country_iso2: "US".into(),
                postal_code: "98421".into(),
                state: "WA".into(),
                city: "Tacoma".into(),
                street: "1 Sitcum Plaza".into(),
                tax_regime: None,
                email: Some("capitalprojects@pnwport.example".into()),
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            currency: Currency::USD,
            payment_terms: "Net 30".into(),
            payment_days: 30,
            payment_method: "WIRE".into(),
            payment_form: "03".into(),
            buyer_reference: Some("PORT-TACOMA-PO-2026".into()),
            credit_limit: Money::new(dec("3000000.00"), Currency::USD),
            price_list_id: "PL-US-2026".into(),
            negotiated_discount_pct: Decimal::ZERO,
            active: true,
        },
        CustomerMaster {
            id: CustomerId::from("CUST-DE-STUTTGART"),
            company: CompanyCode::from("DE01"),
            default_plant: PlantId::from("DE-01"),
            tier: CustomerTier::Oem,
            tax_info: PartyTaxInfo {
                legal_name: "Stuttgart Kranbau Automation AG".into(),
                tax_id: "DE987654321".into(),
                country_iso2: "DE".into(),
                postal_code: "70173".into(),
                state: "BW".into(),
                city: "Stuttgart".into(),
                street: "Koenigstrasse 42".into(),
                tax_regime: None,
                email: Some("rechnungen@stuttgart-kranbau.example".into()),
                electronic_address: Some("rechnungen@stuttgart-kranbau.example".into()),
                electronic_scheme: Some("EM".into()),
                exemption_certificate: None,
            },
            currency: Currency::EUR,
            payment_terms: "Zahlbar innerhalb von 30 Tagen netto".into(),
            payment_days: 30,
            payment_method: "SEPA".into(),
            payment_form: "58".into(),
            buyer_reference: Some("991-12345-67".into()),
            credit_limit: Money::new(dec("1200000.00"), Currency::EUR),
            price_list_id: "PL-DE-2026".into(),
            negotiated_discount_pct: Decimal::ZERO,
            active: true,
        },
        CustomerMaster {
            id: CustomerId::from("CUST-FR-LYON"),
            company: CompanyCode::from("DE01"),
            default_plant: PlantId::from("DE-01"),
            tier: CustomerTier::Distributor,
            tax_info: PartyTaxInfo {
                legal_name: "Lyon Port Systems SAS".into(),
                tax_id: "FR40303265045".into(),
                country_iso2: "FR".into(),
                postal_code: "69002".into(),
                state: String::new(),
                city: "Lyon".into(),
                street: "Rue Industrielle 12".into(),
                tax_regime: None,
                email: Some("ap@lyon-portsystems.example".into()),
                electronic_address: Some("FR40303265045".into()),
                electronic_scheme: Some("9957".into()),
                exemption_certificate: None,
            },
            currency: Currency::EUR,
            payment_terms: "30 days net SEPA".into(),
            payment_days: 30,
            payment_method: "SEPA".into(),
            payment_form: "58".into(),
            buyer_reference: Some("PO-FR-LYON-9001".into()),
            credit_limit: Money::new(dec("900000.00"), Currency::EUR),
            price_list_id: "PL-DE-2026".into(),
            negotiated_discount_pct: Decimal::ZERO,
            active: true,
        },
        CustomerMaster {
            id: CustomerId::from("CUST-MX-MONTERREY"),
            company: CompanyCode::from("MX01"),
            default_plant: PlantId::from("MX-01"),
            tier: CustomerTier::Oem,
            tax_info: PartyTaxInfo {
                legal_name: "GRUAS PORTUARIAS DEL NORESTE SA DE CV".into(),
                tax_id: "GPN190512XY3".into(),
                country_iso2: "MX".into(),
                postal_code: "65000".into(),
                state: "NL".into(),
                city: "San Nicolas de los Garza".into(),
                street: "Parque Industrial Norte 220".into(),
                tax_regime: Some("601".into()),
                email: Some("cuentas@gruasnoreste.example".into()),
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            currency: Currency::MXN,
            payment_terms: "Contado 30 dias".into(),
            payment_days: 30,
            payment_method: "PUE".into(),
            payment_form: "03".into(),
            buyer_reference: Some("G03".into()),
            credit_limit: Money::new(dec("20000000.00"), Currency::MXN),
            price_list_id: "PL-MX-2026".into(),
            negotiated_discount_pct: Decimal::ZERO,
            active: true,
        },
        CustomerMaster {
            id: CustomerId::from("CUST-MX-EXPORT-US"),
            company: CompanyCode::from("MX01"),
            default_plant: PlantId::from("MX-01"),
            tier: CustomerTier::Distributor,
            tax_info: PartyTaxInfo {
                legal_name: "GULF COAST CRANE LOGISTICS INC".into(),
                tax_id: "74-3321980".into(),
                country_iso2: "US".into(),
                postal_code: "77002".into(),
                state: "TX".into(),
                city: "Houston".into(),
                street: "900 Port Terminal Way".into(),
                tax_regime: Some("616".into()),
                email: Some("ap@gulfcoastcrane.example".into()),
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            currency: Currency::USD,
            payment_terms: "Export Net 30 USD Wire".into(),
            payment_days: 30,
            payment_method: "PUE".into(),
            payment_form: "03".into(),
            buyer_reference: Some("S01".into()),
            credit_limit: Money::new(dec("1000000.00"), Currency::USD),
            price_list_id: "PL-MX-2026".into(),
            negotiated_discount_pct: Decimal::ZERO,
            active: true,
        },
    ];
    for c in customers {
        sales.upsert_customer(c, actor, store, WRITER)?;
    }

    // Price Lists per entity
    let mut pl_us = PriceList::new("PL-US-2026", "US01 Industrial Motion Price List FY2026", Currency::USD);
    pl_us.valid_from = Some(eff);
    pl_us.add_entry(PriceListEntry {
        part_id: PartId::from("VT-MCR-600-ATEX"),
        description: "VoltTrack ATEX Zone 1 Motorized Cable Reel 600mm (IEC100)".into(),
        unit: Unit::Ea,
        base_unit_price: dec("9850.00"),
        volume_tiers: vec![VolumeTier { min_qty: dec("5"), unit_price: dec("9400.00") }],
        max_discount_pct: dec("15.00"),
        commodity_code: Some("26121600".into()),
    })?;
    pl_us.add_entry(PriceListEntry {
        part_id: PartId::from("VT-MCR-800-ATEX"),
        description: "VoltTrack Heavy ATEX Zone 1 Motorized Cable Reel 800mm (IEC132)".into(),
        unit: Unit::Ea,
        base_unit_price: dec("14800.00"),
        volume_tiers: vec![VolumeTier { min_qty: dec("3"), unit_price: dec("14200.00") }],
        max_discount_pct: dec("15.00"),
        commodity_code: Some("26121600".into()),
    })?;
    pl_us.add_discount_rule(DiscountRule {
        name: "OEM Standard 5%".into(),
        customer_tier: Some(CustomerTier::Oem),
        part_id: None,
        min_qty: None,
        discount_pct: dec("5.00"),
        valid_from: Some(eff),
        valid_to: None,
    })?;
    sales.upsert_price_list(pl_us, &CompanyCode::from("US01"), actor, store, WRITER)?;

    let mut pl_de = PriceList::new("PL-DE-2026", "DE01 Europe Conductor Rail & Slip Ring Price List FY2026", Currency::EUR);
    pl_de.valid_from = Some(eff);
    pl_de.add_entry(PriceListEntry {
        part_id: PartId::from("VT-CR-4P-400A"),
        description: "4-Pole 400A Enclosed Copper Conductor Rail Assembly".into(),
        unit: Unit::Ea,
        base_unit_price: dec("1650.00"),
        volume_tiers: vec![VolumeTier { min_qty: dec("10"), unit_price: dec("1550.00") }],
        max_discount_pct: dec("10.00"),
        commodity_code: Some("26121600".into()),
    })?;
    pl_de.add_entry(PriceListEntry {
        part_id: PartId::from("VT-SLIPRING-8P"),
        description: "8-Pole 400A ATEX Rotary Slip Ring Assembly".into(),
        unit: Unit::Ea,
        base_unit_price: dec("2100.00"),
        volume_tiers: vec![VolumeTier { min_qty: dec("8"), unit_price: dec("1980.00") }],
        max_discount_pct: dec("10.00"),
        commodity_code: Some("26121600".into()),
    })?;
    pl_de.add_entry(PriceListEntry {
        part_id: PartId::from("DOC-MANUAL-DE"),
        description: "Gedrucktes Technisches Betriebshandbuch (7% USt)".into(),
        unit: Unit::Ea,
        base_unit_price: dec("65.00"),
        volume_tiers: Vec::new(),
        max_discount_pct: dec("5.00"),
        commodity_code: None,
    })?;
    sales.upsert_price_list(pl_de, &CompanyCode::from("DE01"), actor, store, WRITER)?;

    let mut pl_mx = PriceList::new("PL-MX-2026", "MX01 Monterrey Festoon & Harness Price List FY2026", Currency::MXN);
    pl_mx.valid_from = Some(eff);
    pl_mx.add_entry(PriceListEntry {
        part_id: PartId::from("VT-FESTOON-TROLLEY"),
        description: "Carro Portacable Festoon para Grua Portuaria I-Beam".into(),
        unit: Unit::Ea,
        base_unit_price: dec("18500.00"),
        volume_tiers: vec![VolumeTier { min_qty: dec("10"), unit_price: dec("17600.00") }],
        max_discount_pct: dec("10.00"),
        commodity_code: Some("26121600".into()),
    })?;
    sales.upsert_price_list(pl_mx, &CompanyCode::from("MX01"), actor, store, WRITER)?;

    let lanes = vec![
        TransferLane {
            from_company: CompanyCode::from("US01"),
            from_plant: PlantId::from("US-01"),
            to_company: CompanyCode::from("MX01"),
            to_plant: PlantId::from("MX-01"),
            transit_working_days: 3,
            customs_days: 2,
            transfer_cost_per_unit: dec("85.00"),
            currency: Currency::USD,
            priority: 1,
        },
        TransferLane {
            from_company: CompanyCode::from("DE01"),
            from_plant: PlantId::from("DE-01"),
            to_company: CompanyCode::from("US01"),
            to_plant: PlantId::from("US-01"),
            transit_working_days: 7,
            customs_days: 2,
            transfer_cost_per_unit: dec("120.00"),
            currency: Currency::EUR,
            priority: 1,
        },
        TransferLane {
            from_company: CompanyCode::from("DE01"),
            from_plant: PlantId::from("DE-01"),
            to_company: CompanyCode::from("MX01"),
            to_plant: PlantId::from("MX-01"),
            transit_working_days: 10,
            customs_days: 3,
            transfer_cost_per_unit: dec("145.00"),
            currency: Currency::EUR,
            priority: 2,
        },
    ];

    Ok((sales, lanes))
}

/// Posts labor (`5200`) and machine overhead (`5210`) absorption cleanly into the Universal Journal
/// against `5110` Manufacturing Conversion/Usage so `1310 WIP` remains exclusively owned by
/// `LedgerService` (guaranteeing exact `0.00` subledger-to-GL reconciliation across `1300..1390`).
fn post_wo_conversion_absorption(
    finance: &FinanceEngine,
    store: &dyn EventStore,
    actor: &Actor,
    wo: &WorkOrder,
    posting_date: NaiveDate,
    currency: Currency,
    suffix: &str,
) -> Result<()> {
    let labor = round2(wo.wip_labor_cost);
    let machine = round2(wo.wip_machine_cost);
    let total = labor + machine;
    if total <= Decimal::ZERO {
        return Ok(());
    }
    let mut lines = vec![JournalLine::debit(
        accounts::MFG_USAGE_VARIANCE,
        total,
        currency,
        format!("Shop-floor conversion absorbed for {}", wo.id),
    )
    .with_wbs(wo.wbs_id.clone())];
    if labor > Decimal::ZERO {
        lines.push(
            JournalLine::credit(
                accounts::DIRECT_LABOR_APPLIED,
                labor,
                currency,
                format!("Direct labor applied {}", wo.id),
            )
            .with_wbs(wo.wbs_id.clone()),
        );
    }
    if machine > Decimal::ZERO {
        lines.push(
            JournalLine::credit(
                accounts::MACHINE_OVERHEAD_APPLIED,
                machine,
                currency,
                format!("Machine overhead applied {}", wo.id),
            )
            .with_wbs(wo.wbs_id.clone()),
        );
    }
    let je = JournalEntry {
        id: format!("JE-CONV-{}-{suffix}", wo.id),
        company: wo.company.clone(),
        posting_date,
        document_date: posting_date,
        period: FiscalPeriod::from_date(posting_date),
        reference: wo.id.to_string(),
        source_event_id: None,
        reverses_entry_id: None,
        lines,
        posted_by: actor.id.clone(),
    };
    finance.post_journal(store, actor, je)?;
    Ok(())
}

/// Posts a matched pair of intercompany AR (seller: `DR 1250 / CR 4050`) and AP (buyer: `DR 5050 / CR 2300`)
/// invoices with exact `partner_company` tagging so `consolidate_group` eliminates both `ArAp` and `RevenueCogs`!
#[allow(clippy::too_many_arguments)]
fn post_matched_intercompany_pair(
    finance: &FinanceEngine,
    store: &dyn EventStore,
    actor: &Actor,
    fx: &FxTable,
    inv_tag: &str,
    seller_co: &str,
    seller_ccy: Currency,
    seller_tax: PartyTaxInfo,
    buyer_co: &str,
    buyer_ccy: Currency,
    buyer_tax: PartyTaxInfo,
    part_id: &str,
    description: &str,
    amount_in_seller_ccy: Decimal,
    posting_date: NaiveDate,
    settle_cash_on: Option<NaiveDate>,
) -> Result<TaxInvoice> {
    let dt = posting_date
        .and_time(NaiveTime::from_hms_opt(14, 0, 0).unwrap())
        .and_utc();
    let due = posting_date + chrono::Duration::days(30);
    let seller_amt = round2(amount_in_seller_ccy);

    let seller_inv = TaxInvoice {
        invoice_id: format!("IC-AR-{inv_tag}"),
        company: CompanyCode::from(seller_co),
        series: "IC".into(),
        folio: inv_tag.into(),
        kind: InvoiceKind::Intercompany,
        issue_datetime: dt,
        due_date: due,
        currency: seller_ccy,
        fx_rate_to_functional: Decimal::ONE,
        seller: seller_tax.clone(),
        buyer: buyer_tax.clone(),
        payment_terms: "Intercompany Net 30".into(),
        payment_method: "WIRE".into(),
        payment_form: "30".into(),
        buyer_reference: Some(format!("IC-PO-{inv_tag}")),
        export_code: if seller_co == "MX01" { Some("02".into()) } else { None },
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::from(part_id),
            description: description.into(),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            unit_price: seller_amt,
            line_total: seller_amt,
            commodity_code: Some("26121600".into()),
            tax_category: if seller_co == "DE01" { "G".into() } else { "EXEMPT".into() },
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: seller_amt,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: seller_amt,
        reference_po: Some(format!("IC-PO-{inv_tag}")),
        reference_so: Some(format!("IC-SO-{inv_tag}")),
        wbs_id: None,
        partner_company: Some(CompanyCode::from(buyer_co)),
    };
    finance.post_ar_invoice(store, actor, &seller_inv, seller_ccy, None)?;

    let spot = fx.rate(seller_ccy, buyer_ccy, posting_date)?;
    let buyer_amt = round2(seller_amt * spot);
    let buyer_inv = TaxInvoice {
        invoice_id: format!("IC-AP-{inv_tag}"),
        company: CompanyCode::from(buyer_co),
        series: "IC".into(),
        folio: inv_tag.into(),
        kind: InvoiceKind::Intercompany,
        issue_datetime: dt,
        due_date: due,
        currency: buyer_ccy,
        fx_rate_to_functional: Decimal::ONE,
        seller: seller_tax,
        buyer: buyer_tax,
        payment_terms: "Intercompany Net 30".into(),
        payment_method: "WIRE".into(),
        payment_form: "30".into(),
        buyer_reference: Some(format!("IC-PO-{inv_tag}")),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::from(part_id),
            description: description.into(),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            unit_price: buyer_amt,
            line_total: buyer_amt,
            commodity_code: Some("26121600".into()),
            tax_category: "EXEMPT".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: buyer_amt,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: buyer_amt,
        reference_po: Some(format!("IC-PO-{inv_tag}")),
        reference_so: Some(format!("IC-SO-{inv_tag}")),
        wbs_id: None,
        partner_company: Some(CompanyCode::from(seller_co)),
    };
    finance.post_ap_invoice(store, actor, &buyer_inv, buyer_ccy, None)?;

    if let Some(settle_date) = settle_cash_on {
        finance.post_ar_receipt(
            store,
            actor,
            &ArReceiptRequest {
                receipt_id: format!("IC-RCPT-{inv_tag}"),
                company: CompanyCode::from(seller_co),
                invoice_id: seller_inv.invoice_id.clone(),
                receipt_date: settle_date,
                amount: seller_amt,
                currency: seller_ccy,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: None,
                reference: format!("IC settlement {inv_tag}"),
            },
        )?;
        finance.post_ap_payment(
            store,
            actor,
            &ApPaymentRequest {
                payment_id: format!("IC-PAY-{inv_tag}"),
                company: CompanyCode::from(buyer_co),
                invoice_id: buyer_inv.invoice_id.clone(),
                payment_date: settle_date,
                amount: buyer_amt,
                currency: buyer_ccy,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: None,
                reference: format!("IC settlement {inv_tag}"),
            },
        )?;
    }

    Ok(seller_inv)
}

/// Posts a physical cross-border Intercompany STO (`641` Ship + `101-STO` Receive) and settles its
/// `1250`/`2300` clearing accounts so physical stock moves across legal entities cleanly.
#[allow(clippy::too_many_arguments)]
fn execute_physical_intercompany_sto(
    store: &dyn EventStore,
    finance: &FinanceEngine,
    actor: &Actor,
    policy: &LedgerPolicy,
    sto_ref: &str,
    from_co: &str,
    from_plant: &str,
    from_loc: &str,
    to_co: &str,
    to_plant: &str,
    to_loc: &str,
    part_id: &str,
    qty: Decimal,
    unit: Unit,
    transfer_unit_price: Decimal,
    transfer_ccy: Currency,
    lot_id: Option<&str>,
    ship_date: NaiveDate,
    receive_date: NaiveDate,
) -> Result<()> {
    let mut ship_req = MovementRequest::sto_ship(
        from_co,
        from_plant,
        from_loc,
        to_plant,
        to_loc,
        part_id,
        Qty::new(qty, unit),
        ship_date,
        format!("{sto_ref}-SHIP"),
    )
    .with_partner_company(to_co);
    if let Some(lot) = lot_id {
        ship_req = ship_req.with_lot(lot);
    }
    LedgerService::post_movement(store, actor, policy, ship_req)
        .with_context(|| format!("post STO ship {sto_ref}"))?;

    let mut recv_req = MovementRequest::sto_receive(
        to_co,
        to_plant,
        to_loc,
        part_id,
        Qty::new(qty, unit),
        receive_date,
        format!("{sto_ref}-RECV"),
    )
    .with_partner_company(from_co)
    .with_unit_cost(transfer_unit_price)
    .with_currency(transfer_ccy);
    if let Some(lot) = lot_id {
        recv_req = recv_req.with_lot(lot);
    }
    let recv_res = LedgerService::post_movement(store, actor, policy, recv_req)
        .with_context(|| format!("post STO receive {sto_ref}"))?;

    let mut sender_1250 = Decimal::ZERO;
    let mut sender_ccy = Currency::USD;
    let mut recv_2300 = Decimal::ZERO;
    let mut recv_ccy = Currency::USD;

    for ev in &recv_res.journal_events {
        if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload.clone()) {
            for line in &je.lines {
                if je.company.as_str() == from_co
                    && line.account.as_str() == accounts::INTERCOMPANY_RECEIVABLE
                {
                    sender_1250 += line.functional_debit - line.functional_credit;
                    sender_ccy = line.functional_currency;
                }
                if je.company.as_str() == to_co
                    && line.account.as_str() == accounts::INTERCOMPANY_PAYABLE
                {
                    recv_2300 += line.functional_credit - line.functional_debit;
                    recv_ccy = line.functional_currency;
                }
            }
        }
    }

    if sender_1250 > Decimal::ZERO {
        let je = JournalEntry {
            id: format!("JE-STO-CLR-{sto_ref}-{from_co}"),
            company: CompanyCode::from(from_co),
            posting_date: receive_date,
            document_date: receive_date,
            period: FiscalPeriod::from_date(receive_date),
            reference: sto_ref.into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(
                    accounts::CASH,
                    sender_1250,
                    sender_ccy,
                    format!("IC STO wire receipt {sto_ref}"),
                ),
                JournalLine::credit(
                    accounts::INTERCOMPANY_RECEIVABLE,
                    sender_1250,
                    sender_ccy,
                    format!("Clear IC STO AR {sto_ref}"),
                )
                .with_partner(Some(CompanyCode::from(to_co))),
            ],
            posted_by: actor.id.clone(),
        };
        finance.post_journal(store, actor, je)?;
    }

    if recv_2300 > Decimal::ZERO {
        let je = JournalEntry {
            id: format!("JE-STO-CLR-{sto_ref}-{to_co}"),
            company: CompanyCode::from(to_co),
            posting_date: receive_date,
            document_date: receive_date,
            period: FiscalPeriod::from_date(receive_date),
            reference: sto_ref.into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(
                    accounts::INTERCOMPANY_PAYABLE,
                    recv_2300,
                    recv_ccy,
                    format!("Clear IC STO AP {sto_ref}"),
                )
                .with_partner(Some(CompanyCode::from(from_co))),
                JournalLine::credit(
                    accounts::CASH,
                    recv_2300,
                    recv_ccy,
                    format!("IC STO wire payment {sto_ref}"),
                ),
            ],
            posted_by: actor.id.clone(),
        };
        finance.post_journal(store, actor, je)?;
    }

    Ok(())
}

/// Runs a complete, reconciled monthly close for all three legal entities (`US01`, `DE01`, `MX01`):
/// 1. Monthly payroll import (`import_payroll_batch`).
/// 2. Period-end FX revaluation (`revalue_foreign_balances` — auto-reversed in M1..11, kept in M12).
/// 3. Period close (`close_period`) persisting verified `Checkpoint`s.
fn run_month_end_close(
    finance: &FinanceEngine,
    store: &dyn EventStore,
    actor: &Actor,
    fx_table: &FxTable,
    fy: i32,
    month: u32,
) -> Result<()> {
    let p_start = d(fy, month, 1);
    let p_end = month_end(fy, month);
    let pay_date = d(fy, month, 28);
    let period = FiscalPeriod::new(fy, month as u8)?;
    let auto_reverse = month < 12;

    let us_eng_wbs = if (2..=9).contains(&month) {
        Some(WbsId::from("WBS-CRANE-2026.10"))
    } else {
        None
    };
    finance.import_payroll_batch(
        store,
        actor,
        &PayrollBatch {
            batch_id: format!("PAY-US01-{fy}-{month:02}"),
            company: CompanyCode::from("US01"),
            pay_period_start: p_start,
            pay_period_end: p_end,
            posting_date: pay_date,
            currency: Currency::USD,
            net_clearing_account: None,
            lines: vec![
                PayrollCostCenterLine {
                    cost_center: CostCenter::from("CC-US-MFG"),
                    wbs: None,
                    gross_wages: dec("34000.00"),
                    employer_taxes: dec("2890.00"),
                    employee_withholdings: dec("8500.00"),
                    net_pay: dec("25500.00"),
                },
                PayrollCostCenterLine {
                    cost_center: CostCenter::from("CC-US-ENG"),
                    wbs: us_eng_wbs,
                    gross_wages: dec("14000.00"),
                    employer_taxes: dec("1190.00"),
                    employee_withholdings: dec("3500.00"),
                    net_pay: dec("10500.00"),
                },
            ],
        },
    )?;

    finance.import_payroll_batch(
        store,
        actor,
        &PayrollBatch {
            batch_id: format!("PAY-DE01-{fy}-{month:02}"),
            company: CompanyCode::from("DE01"),
            pay_period_start: p_start,
            pay_period_end: p_end,
            posting_date: pay_date,
            currency: Currency::EUR,
            net_clearing_account: None,
            lines: vec![
                PayrollCostCenterLine {
                    cost_center: CostCenter::from("CC-DE-ENG"),
                    wbs: None,
                    gross_wages: dec("28000.00"),
                    employer_taxes: dec("5600.00"),
                    employee_withholdings: dec("9800.00"),
                    net_pay: dec("18200.00"),
                },
                PayrollCostCenterLine {
                    cost_center: CostCenter::from("CC-DE-PROD"),
                    wbs: None,
                    gross_wages: dec("16000.00"),
                    employer_taxes: dec("3200.00"),
                    employee_withholdings: dec("5200.00"),
                    net_pay: dec("10800.00"),
                },
            ],
        },
    )?;

    finance.import_payroll_batch(
        store,
        actor,
        &PayrollBatch {
            batch_id: format!("PAY-MX01-{fy}-{month:02}"),
            company: CompanyCode::from("MX01"),
            pay_period_start: p_start,
            pay_period_end: p_end,
            posting_date: pay_date,
            currency: Currency::MXN,
            net_clearing_account: None,
            lines: vec![PayrollCostCenterLine {
                cost_center: CostCenter::from("CC-MX-ASSY"),
                wbs: None,
                gross_wages: dec("260000.00"),
                employer_taxes: dec("41600.00"),
                employee_withholdings: dec("52000.00"),
                net_pay: dec("208000.00"),
            }],
        },
    )?;

    for co_code in ["US01", "DE01", "MX01"] {
        let co = CompanyCode::from(co_code);
        finance.revalue_foreign_balances(store, actor, &co, p_end, fx_table, auto_reverse)?;
        finance.close_period(store, actor, &co, period)?;
    }

    Ok(())
}

/// Executes the full 12-Month Fiscal-Year VoltTrack Motion Systems Digital Twin Simulation,
/// writing all CAD `.mesh` files, `bomcad.toml`, `parts.json`, ACID `server.sqlite`,
/// validated `compliance/*` artifacts, `sap/s4/*.csv` & `sap/b1/*.csv` extracts, and
/// canonical `state/erp_state.json`.
pub fn run_simulation(config: &SimulationConfig) -> Result<SimulationReport> {
    let out_dir = &config.out_dir;
    let fy = config.fiscal_year;
    fs::create_dir_all(out_dir).with_context(|| format!("create {}", out_dir.display()))?;

    let sqlite_path = out_dir.join("server.sqlite");
    for suffix in ["", "-wal", "-shm"] {
        let p = Path::new(&format!("{}{}", sqlite_path.display(), suffix)).to_path_buf();
        if p.exists() {
            let _ = fs::remove_file(&p);
        }
    }

    // ---- PHASE 1: Real 3D CAD `.mesh` Exports, Live CPQ & Native Project Files ----
    let cad = generate_cad_and_project_files(out_dir)?;

    // ---- PHASE 2: Open ACID SqliteWalServerStore & Seed Master Data ----
    let store = SqliteWalServerStore::open(&sqlite_path)
        .with_context(|| format!("open {}", sqlite_path.display()))?;
    let actor = admin_actor();
    let finance = FinanceEngine::new(WRITER);
    let fx_table = build_fx_table(fy)?;
    let (companies, plants) = build_companies_and_plants();
    let policy = build_ledger_policy(&fx_table);
    let sourcing = build_sourcing_catalog(fy, &actor, &store)?;
    let mut ops = build_ops_engine()?;
    let (sales_catalog, transfer_lanes) = build_sales_catalog_and_lanes(fy, &actor, &store)?;
    let mut quality = QualityEngine::new(WRITER);
    let mut rev_registry = RevisionRegistry::new();
    let mut ecm = EcmEngine::new(WRITER);

    let mut all_pos: Vec<PurchaseOrder> = Vec::new();
    let mut all_wos: Vec<WorkOrder> = Vec::new();
    let mut all_sos: Vec<SalesOrder> = Vec::new();

    // Seed opening capital & cash on Jan 1 for all 3 legal entities (DR 1100 / CR 3000)
    for (co_code, ccy, capital) in [
        ("US01", Currency::USD, dec("2500000.00")),
        ("DE01", Currency::EUR, dec("1800000.00")),
        ("MX01", Currency::MXN, dec("18000000.00")),
    ] {
        let je = JournalEntry {
            id: format!("JE-OPEN-{co_code}-{fy}"),
            company: CompanyCode::from(co_code),
            posting_date: d(fy, 1, 1),
            document_date: d(fy, 1, 1),
            period: FiscalPeriod::new(fy, 1)?,
            reference: format!("OPEN-CAP-{co_code}-{fy}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::CASH, capital, ccy, format!("Opening paid-in cash {co_code}")),
                JournalLine::credit(accounts::COMMON_STOCK, capital, ccy, format!("Opening paid-in capital {co_code}")),
            ],
            posted_by: actor.id.clone(),
        };
        finance.post_journal(&store, &actor, je)?;
    }

    // Register Part Revision A for VT-CRANE-BRACKET (baseline before May ECO)
    rev_registry.register(PartRevision {
        part_id: PartId::from("VT-CRANE-BRACKET"),
        rev: Revision::new("A"),
        status: RevisionStatus::Released,
        effective_from: d(fy, 1, 1),
        effective_to: None,
        serial_from: None,
        serial_to: None,
        git_commit: Some("b71d0e4f39a1c52098ab12e47d3f9c6018e54a10".into()),
        bom_lines: vec![
            RevisionBomLine::new(
                1,
                "VT-BRACKET-STEEL-BLANK",
                Qty::new(Decimal::ONE, Unit::Ea),
                dec("310.00"),
            ),
        ],
        unit_cost: dec("310.00"),
        supersedes: None,
        superseded_by: None,
        superseded_by_part: None,
        interchangeability: EcmInterchangeability::DropIn,
    })?;

    // Register Quality Inspection Plan for DE-01 incoming copper busbars
    let mut ch_width = Characteristic::bilateral(
        "CH-WIDTH",
        "Busbar Profile Width",
        dec("40.00"),
        dec("-0.15"),
        dec("0.15"),
        Unit::Mm,
    );
    ch_width.critical = true;
    ch_width.measurement_method = Some("CMM Caliper".into());

    let mut ch_thick = Characteristic::bilateral(
        "CH-THICK",
        "Busbar Profile Thickness",
        dec("10.00"),
        dec("-0.10"),
        dec("0.10"),
        Unit::Mm,
    );
    ch_thick.critical = true;
    ch_thick.measurement_method = Some("Micrometer".into());

    quality.register_plan(InspectionPlan {
        id: InspectionPlanId::new("QP-DE-CU-BUSBAR"),
        part_id: PartId::from("VT-CU-BUSBAR"),
        revision: Revision::new("A"),
        stage: InspectionStage::Incoming,
        title: "C11000 Copper Busbar Dimensional Spec".into(),
        characteristics: vec![ch_width, ch_thick],
        required_digital_checks: vec![DigitalCheckKind::Fit],
        atex_certificate_ref: None,
    })?;

    // Register 12-Year-Old As-Built Field Digital Twin Asset (shipped 2014-06-15!) + 3-hop ECO supersession
    let mut supersessions = SupersessionMap::new();
    supersessions.add_rule(SupersessionRule::new(
        "VT-BRUSH-V1",
        "VT-BRUSH-V2",
        d(2017, 3, 15),
        FieldInterchangeability::DropIn,
        "ECO-2017-014",
        "Upgraded copper-graphite compound for salt-fog crane environments",
    ))?;
    supersessions.add_rule(SupersessionRule::new(
        "VT-BRUSH-V2",
        "VT-BRUSH-V3",
        d(2020, 9, 1),
        FieldInterchangeability::AdapterKitRequired(PartId::from("VT-ADAPT-KIT-MCR4")),
        "ECO-2020-089",
        "Redesigned spring-tension brush carrier requires bolt-on retrofit plate",
    ))?;
    supersessions.add_rule(SupersessionRule::new(
        "VT-BRUSH-V3",
        "VT-BRUSH-V4",
        d(2024, 2, 10),
        FieldInterchangeability::DropIn,
        "ECO-2024-031",
        "Silver-graphite ATEX Zone 1 rated block (drop-in to V3 carrier)",
    ))?;

    let mut spare_catalog = SpareCatalog::new();
    spare_catalog.insert(
        SpareCatalogPrice::new(
            "VT-BRUSH-V4",
            "Silver-Graphite Slip Ring Brush Block Rev D",
            Unit::Ea,
            Money::new(dec("68.00"), Currency::USD),
            5,
        )
        .with_commodity_code("26121600"),
    );
    spare_catalog.insert(
        SpareCatalogPrice::new(
            "VT-ADAPT-KIT-MCR4",
            "MCR Brush Carrier Retrofit Adapter Plate Kit (V1/V2 -> V3/V4)",
            Unit::Ea,
            Money::new(dec("185.00"), Currency::USD),
            3,
        )
        .with_commodity_code("26121600"),
    );

    let mut field_asset = InstalledAsset::register(
        RegisterAssetInput {
            asset_id: "ASSET-VT-2014-0042".into(),
            serial_no: SerialNo::from("VT-MCR-2014-0042"),
            part_id: PartId::from("VT-MCR-600-ATEX"),
            revision: Revision::new("A"),
            description: "VoltTrack Motorized Cable Reel 600mm (STS Berth 4 Ship-to-Shore Crane)".into(),
            company: CompanyCode::from("US01"),
            plant: PlantId::from("US-01"),
            customer_id: CustomerId::from("CUST-US-TACOMA-PORT"),
            sales_order_id: Some("SO-US-2014-0042".into()),
            wbs_id: None,
            site_location: SiteLocation {
                site_name: "Port of Tacoma Terminal 7 Berth 4".into(),
                street: "1 Sitcum Plaza".into(),
                city: "Tacoma".into(),
                state: "WA".into(),
                country_iso2: "US".into(),
                postal_code: "98421".into(),
                coordinates: Some("47.2671,-122.4119".into()),
                operating_environment: Some("Marine Salt-Fog Outdoor Crane Boom".into()),
            },
            ship_date: d(2014, 6, 15),
            warranty_end: d(2016, 6, 15),
            git_commit: "9c10e7ab4f1120c9a304771d882e45ab11004214".into(),
            assembly_3d_path: "cad/vt-mcr-valid.mesh".into(),
            as_built_bom: vec![AsBuiltComponent::new(
                "reel_assy",
                vec!["cable_drum".into(), "frame_base".into()],
                "VT-MCR-600-ATEX",
                "A",
                "Motorized Cable Reel Main Assembly",
                Qty::new(Decimal::ONE, Unit::Ea),
            )
            .with_children(vec![
                AsBuiltComponent::new(
                    "reel_assy/drive_motor",
                    vec!["drive_motor".into()],
                    "VT-MOTOR-IEC100",
                    "A",
                    "IEC100 ATEX Gearmotor",
                    Qty::new(Decimal::ONE, Unit::Ea),
                )
                .with_lot_and_serial(Some(LotId::from("LOT-2014-M100")), Some(SerialNo::from("MTR-14-0881"))),
                AsBuiltComponent::new(
                    "reel_assy/slip_ring_assy/slip_ring_brush_block",
                    vec!["slip_ring_housing".into(), "slip_ring_brush_block".into()],
                    "VT-BRUSH-V1",
                    "A",
                    "Original 2014 Carbon Brush Block Set (8 pcs)",
                    Qty::new(dec("8"), Unit::Ea),
                )
                .as_wear_part(Some(8000)),
            ])],
            certificates: vec![TestCertificate {
                cert_id: "FAT-2014-0042".into(),
                cert_type: "ATEX Zone 1 Hi-Pot & Pull Torque FAT".into(),
                issued_date: d(2014, 6, 12),
                expires_date: None,
                inspector: "H. Richter".into(),
                passed: true,
                document_path: Some("docs/fat-2014-0042.pdf".into()),
                sha256: None,
                metrics: BTreeMap::from([
                    ("dielectric_kv".into(), "2.5".into()),
                    ("rated_torque_nm".into(), "640".into()),
                ]),
            }],
        },
        &actor,
        &store,
        WRITER,
    )?;

    // =========================================================================
    // MONTH 1 (January 2026): Sourcing Price-Breaks, Partial GRs, Landed Cost,
    // 3-Way Match (exact + PPV + Overbilled Block!), Foreign AP, ETO Project
    // =========================================================================
    let m1_date = d(fy, 1, 10);

    let vendors_vec: Vec<Vendor> = sourcing.vendors.values().cloned().collect();
    let pirs_vec: Vec<PurchasingInfoRecord> = sourcing.pirs.values().cloned().collect();
    let cu_best = best_source_for(
        &vendors_vec,
        &pirs_vec,
        &PartId::from("VT-CU-BUSBAR"),
        dec("250"),
        Some(Currency::USD),
        Some(&fx_table),
        m1_date,
    )?;
    ensure!(cu_best.unit_price.amount == dec("40.00"));

    // PO-US-001: US01 buys steel drums (with partial GRs, landed cost allocation & 3-Way Match!)
    let mut po_us_001 = PurchaseOrder::draft(
        "PO-US-2026-001",
        CompanyCode::from("US01"),
        PlantId::from("US-01"),
        VendorId::from("VEND-OMAHA-STEEL-US"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![
            PoLine {
                line_no: 1,
                part_id: PartId::from("VT-DRUM-600"),
                description: "600mm Welded Steel Cable Spool Drum".into(),
                ordered_qty: dec("20"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("490.00"),
                weight_kg_per_unit: Some(dec("92.0")),
                wbs_id: None,
                expected_delivery: Some(d(fy, 1, 18)),
            },
            PoLine {
                line_no: 2,
                part_id: PartId::from("VT-DRUM-800"),
                description: "800mm Heavy Port-Crane Steel Spool Drum".into(),
                ordered_qty: dec("10"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("720.00"),
                weight_kg_per_unit: Some(dec("145.0")),
                wbs_id: None,
                expected_delivery: Some(d(fy, 1, 18)),
            },
        ],
        &actor,
        &store,
        WRITER,
    )?;
    po_us_001.approve(&actor, &store, WRITER)?;

    // Partial GR #1 (12 of 20 drums600 + 6 of 10 drums800) + REAL Weight-Based Landed Cost Allocation!
    let (gr1, _) = po_us_001.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-US-2026-001A".into(),
            receipt_date: d(fy, 1, 18),
            delivery_note: Some("DN-HSS-101".into()),
            fx_rate_to_functional: None,
            lines: vec![
                GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: dec("12"),
                    lot_id: Some(LotId::from("LOT-DRUM600-01")),
                    storage_location: Some("RAW1".into()),
                },
                GoodsReceiptLineInput {
                    po_line_no: 2,
                    quantity_received: dec("6"),
                    lot_id: Some(LotId::from("LOT-DRUM800-01")),
                    storage_location: Some("RAW1".into()),
                },
            ],
        },
        &actor,
        &store,
        WRITER,
    )?;
    let lc_targets = LandedCostTargetLine::from_goods_receipt(&po_us_001, &gr1);
    let landed_alloc = allocate_landed_cost(
        &LandedCostCharge {
            id: "LC-US-2026-001".into(),
            cost_type: LandedCostType::Freight,
            description: "LTL Flatbed Freight PO-US-2026-001 GR1".into(),
            amount: Money::new(dec("960.00"), Currency::USD),
            basis: AllocationBasis::ByWeight,
            vendor_id: Some(VendorId::from("VEND-OMAHA-STEEL-US")),
            credit_account: None,
        },
        &lc_targets,
        &LandedCostPostingContext {
            company: CompanyCode::from("US01"),
            posting_date: d(fy, 1, 18),
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            posted_by: actor.id.clone(),
        },
    )?;
    ensure!(landed_alloc.journal_entry.validate_balanced().is_ok());
    let adder_l1 = landed_alloc.allocations[0].unit_cost_adder;
    let adder_l2 = landed_alloc.allocations[1].unit_cost_adder;

    // Post capitalized stock receipts through LedgerService (single owner of 1300..1390!)
    let gr1_m1 = LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01", "US-01", "RAW1", "VT-DRUM-600",
            Qty::new(dec("12"), Unit::Ea),
            dec("490.00") + adder_l1,
            d(fy, 1, 18),
            "GR-US-2026-001A-L1",
        )
        .with_lot("LOT-DRUM600-01"),
    )?;
    let gr1_m2 = LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01", "US-01", "RAW1", "VT-DRUM-800",
            Qty::new(dec("6"), Unit::Ea),
            dec("720.00") + adder_l2,
            d(fy, 1, 18),
            "GR-US-2026-001A-L2",
        )
        .with_lot("LOT-DRUM800-01"),
    )?;
    // Exact freight portion booked to 2110 = total_posted_gr1 - goods_value ($10,200.00)
    let freight_gr_ir = (gr1_m1.total_value.amount + gr1_m2.total_value.amount) - dec("10200.00");
    finance.post_journal(
        &store,
        &actor,
        JournalEntry {
            id: "JE-FREIGHT-US-001".into(),
            company: CompanyCode::from("US01"),
            posting_date: d(fy, 1, 19),
            document_date: d(fy, 1, 19),
            period: FiscalPeriod::new(fy, 1)?,
            reference: "LC-US-2026-001".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::GR_IR_CLEARING, freight_gr_ir, Currency::USD, "Clear capitalized freight GR/IR"),
                JournalLine::credit(accounts::CASH, freight_gr_ir, Currency::USD, "Pay LTL flatbed freight carrier"),
            ],
            posted_by: actor.id.clone(),
        },
    )?;

    // Partial GR #2 (remaining 8 drums600 + 4 drums800)
    po_us_001.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-US-2026-001B".into(),
            receipt_date: d(fy, 1, 22),
            delivery_note: Some("DN-HSS-102".into()),
            fx_rate_to_functional: None,
            lines: vec![
                GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: dec("8"),
                    lot_id: Some(LotId::from("LOT-DRUM600-02")),
                    storage_location: Some("RAW1".into()),
                },
                GoodsReceiptLineInput {
                    po_line_no: 2,
                    quantity_received: dec("4"),
                    lot_id: Some(LotId::from("LOT-DRUM800-02")),
                    storage_location: Some("RAW1".into()),
                },
            ],
        },
        &actor,
        &store,
        WRITER,
    )?;
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01", "US-01", "RAW1", "VT-DRUM-600",
            Qty::new(dec("8"), Unit::Ea), dec("490.00"), d(fy, 1, 22), "GR-US-2026-001B-L1",
        )
        .with_lot("LOT-DRUM600-02"),
    )?;
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01", "US-01", "RAW1", "VT-DRUM-800",
            Qty::new(dec("4"), Unit::Ea), dec("720.00"), d(fy, 1, 22), "GR-US-2026-001B-L2",
        )
        .with_lot("LOT-DRUM800-02"),
    )?;

    // 3-Way Match #1: INTENTIONALLY OVERBILLED VENDOR INVOICE (+12% price gouge) -> BLOCKED!
    let tol = MatchTolerance::new(dec("0.02"), dec("0.02"), dec("500.00"))?;
    let overbilled_inv = VendorInvoice {
        invoice_id: "VINV-HSS-OVERBILLED".into(),
        company: CompanyCode::from("US01"),
        vendor_id: VendorId::from("VEND-OMAHA-STEEL-US"),
        po_id: po_us_001.id.clone(),
        invoice_date: d(fy, 1, 23),
        posting_date: d(fy, 1, 23),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![
            VendorInvoiceLine {
                line_no: 1,
                po_line_no: 1,
                part_id: PartId::from("VT-DRUM-600"),
                invoiced_qty: dec("20"),
                invoiced_unit_price: dec("550.00"),
                invoiced_amount: None,
            },
            VendorInvoiceLine {
                line_no: 2,
                po_line_no: 2,
                part_id: PartId::from("VT-DRUM-800"),
                invoiced_qty: dec("10"),
                invoiced_unit_price: dec("810.00"),
                invoiced_amount: None,
            },
        ],
    };
    let blocked_res = match_and_post_vendor_invoice(
        &mut po_us_001,
        &overbilled_inv,
        &tol,
        &actor,
        &store,
        WRITER,
    )?;
    let overbilled_invoice_blocked = matches!(
        blocked_res,
        ThreeWayMatchResult::Blocked { ref reasons, .. } if !reasons.is_empty()
    );
    ensure!(
        overbilled_invoice_blocked,
        "overbilled vendor invoice MUST be blocked by 3-way match"
    );

    // 3-Way Match #2: Corrected vendor invoice within 2% tolerance (+$5/drum steel surcharge -> PPV 5100!)
    let valid_v_inv = VendorInvoice {
        invoice_id: "VINV-HSS-2026-001".into(),
        company: CompanyCode::from("US01"),
        vendor_id: VendorId::from("VEND-OMAHA-STEEL-US"),
        po_id: po_us_001.id.clone(),
        invoice_date: d(fy, 1, 24),
        posting_date: d(fy, 1, 24),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![
            VendorInvoiceLine {
                line_no: 1,
                po_line_no: 1,
                part_id: PartId::from("VT-DRUM-600"),
                invoiced_qty: dec("20"),
                invoiced_unit_price: dec("495.00"),
                invoiced_amount: None,
            },
            VendorInvoiceLine {
                line_no: 2,
                po_line_no: 2,
                part_id: PartId::from("VT-DRUM-800"),
                invoiced_qty: dec("10"),
                invoiced_unit_price: dec("720.00"),
                invoiced_amount: None,
            },
        ],
    };
    let matched = match_and_post_vendor_invoice(
        &mut po_us_001,
        &valid_v_inv,
        &tol,
        &actor,
        &store,
        WRITER,
    )?;
    let match_je = match matched {
        ThreeWayMatchResult::MatchedWithVariance { total_ppv, journal_entry, .. } => {
            ensure!(total_ppv.amount > Decimal::ZERO);
            journal_entry
        }
        other => anyhow::bail!("expected MatchedWithVariance with PPV, got {other:?}"),
    };
    finance.post_journal(&store, &actor, match_je)?;
    finance.post_journal(
        &store,
        &actor,
        JournalEntry {
            id: "JE-PAY-VINV-HSS-001".into(),
            company: CompanyCode::from("US01"),
            posting_date: d(fy, 1, 26),
            document_date: d(fy, 1, 26),
            period: FiscalPeriod::new(fy, 1)?,
            reference: "VINV-HSS-2026-001".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::ACCOUNTS_PAYABLE, dec("17100.00"), Currency::USD, "Settle HSS steel drum invoice"),
                JournalLine::credit(accounts::CASH, dec("17100.00"), Currency::USD, "ACH wire Heartland Steel"),
            ],
            posted_by: actor.id.clone(),
        },
    )?;
    all_pos.push(po_us_001);

    // US01 PO for EUR gearmotors (foreign-currency AP invoice left open past Jan 31 -> FX reval + Feb Realized FX!)
    let eur_usd_m1 = fx_table.rate(Currency::EUR, Currency::USD, d(fy, 1, 15))?;
    let mut po_us_motors = PurchaseOrder::draft(
        "PO-US-2026-002",
        CompanyCode::from("US01"),
        PlantId::from("US-01"),
        VendorId::from("VEND-NORDDRIVE-DE"),
        Currency::EUR,
        Currency::USD,
        eur_usd_m1,
        None,
        vec![
            PoLine {
                line_no: 1,
                part_id: PartId::from("VT-MOTOR-IEC100"),
                description: "IEC100 ATEX Zone 1 Gearmotor".into(),
                ordered_qty: dec("25"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("1080.00"),
                weight_kg_per_unit: Some(dec("48.5")),
                wbs_id: None,
                expected_delivery: Some(d(fy, 1, 20)),
            },
            PoLine {
                line_no: 2,
                part_id: PartId::from("VT-MOTOR-IEC132"),
                description: "IEC132 ATEX Zone 1 Heavy Gearmotor".into(),
                ordered_qty: dec("10"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("1520.00"),
                weight_kg_per_unit: Some(dec("74.0")),
                wbs_id: None,
                expected_delivery: Some(d(fy, 1, 20)),
            },
        ],
        &actor,
        &store,
        WRITER,
    )?;
    po_us_motors.approve(&actor, &store, WRITER)?;
    po_us_motors.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-US-2026-002".into(),
            receipt_date: d(fy, 1, 20),
            delivery_note: Some("DN-ND-2026-01".into()),
            fx_rate_to_functional: None,
            lines: vec![
                GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: dec("25"),
                    lot_id: Some(LotId::from("LOT-M100-01")),
                    storage_location: Some("RAW1".into()),
                },
                GoodsReceiptLineInput {
                    po_line_no: 2,
                    quantity_received: dec("10"),
                    lot_id: Some(LotId::from("LOT-M132-01")),
                    storage_location: Some("RAW1".into()),
                },
            ],
        },
        &actor,
        &store,
        WRITER,
    )?;
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01", "US-01", "RAW1", "VT-MOTOR-IEC100",
            Qty::new(dec("25"), Unit::Ea), dec("1080.00"), d(fy, 1, 20), "GR-US-2026-002-L1",
        )
        .with_currency(Currency::EUR)
        .with_lot("LOT-M100-01"),
    )?;
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01", "US-01", "RAW1", "VT-MOTOR-IEC132",
            Qty::new(dec("10"), Unit::Ea), dec("1520.00"), d(fy, 1, 20), "GR-US-2026-002-L2",
        )
        .with_currency(Currency::EUR)
        .with_lot("LOT-M132-01"),
    )?;
    let eur_ap_total = dec("42200.00");
    let us_eur_ap_inv = TaxInvoice {
        invoice_id: "AP-US-ND-2026-001".into(),
        company: CompanyCode::from("US01"),
        series: "AP".into(),
        folio: "001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(fy, 1, 21).and_time(NaiveTime::from_hms_opt(10, 0, 0).unwrap()).and_utc(),
        due_date: d(fy, 2, 20),
        currency: Currency::EUR,
        fx_rate_to_functional: eur_usd_m1,
        seller: PartyTaxInfo {
            legal_name: "NordDrive Industrial GmbH".into(),
            tax_id: "DE555444333".into(),
            country_iso2: "DE".into(),
            postal_code: "22941".into(),
            state: "SH".into(),
            city: "Bargteheide".into(),
            street: "Antriebsweg 14".into(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: us_seller_tax_info(),
        payment_terms: "Net 30 Wire".into(),
        payment_method: "WIRE".into(),
        payment_form: "30".into(),
        buyer_reference: Some("PO-US-2026-002".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::from("VT-MOTOR-IEC100"),
            description: "IEC100 & IEC132 ATEX Gearmotors (GR/IR clear)".into(),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            unit_price: eur_ap_total,
            line_total: eur_ap_total,
            commodity_code: None,
            tax_category: "EXEMPT".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: eur_ap_total,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: eur_ap_total,
        reference_po: Some("PO-US-2026-002".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    finance.post_ap_invoice(
        &store,
        &actor,
        &us_eur_ap_inv,
        Currency::USD,
        Some(accounts::GR_IR_CLEARING.into()),
    )?;
    all_pos.push(po_us_motors);

    // Additional raw stock receipts across US-01, DE-01, MX-01 (with GR/IR -> Cash settlement)
    type SeedReceipt<'a> = (&'a str, &'a str, &'a str, &'a str, &'a str, Unit, &'a str, Currency);
    let seed_receipts: &[SeedReceipt<'_>] = &[
        ("US01", "US-01", "RAW1", "VT-CABLE-400V", "1800", Unit::M, "19.50", Currency::USD),
        ("US01", "US-01", "RAW1", "VT-SLIPRING-8P", "18", Unit::Ea, "880.00", Currency::USD),
        ("US01", "US-01", "RAW1", "VT-BRUSH-V4", "80", Unit::Ea, "26.00", Currency::USD),
        ("US01", "US-01", "RAW1", "VT-ADAPT-KIT-MCR4", "20", Unit::Ea, "62.00", Currency::USD),
        ("DE01", "DE-01", "RAW1", "VT-CU-BUSBAR", "500", Unit::M, "36.00", Currency::EUR),
        ("DE01", "DE-01", "RAW1", "VT-BRUSH-V4", "400", Unit::Ea, "21.50", Currency::EUR),
        ("DE01", "DE-01", "FG01", "DOC-MANUAL-DE", "100", Unit::Ea, "18.00", Currency::EUR),
        ("MX01", "MX-01", "RAW1", "VT-CABLE-400V", "800", Unit::M, "310.00", Currency::MXN),
        ("MX01", "MX-01", "RAW1", "VT-CU-BUSBAR", "120", Unit::M, "720.00", Currency::MXN),
    ];
    for (idx, &(co, pl, loc, part, q_s, u, uc_s, ccy)) in seed_receipts.iter().enumerate() {
        let q = dec(q_s);
        let uc = dec(uc_s);
        let gr_ref = format!("GR-SEED-{co}-{idx:02}");
        LedgerService::post_movement(
            &store,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(co, pl, loc, part, Qty::new(q, u), uc, d(fy, 1, 16), &gr_ref)
                .with_currency(ccy),
        )?;
        let val = round2(q * uc);
        finance.post_journal(
            &store,
            &actor,
            JournalEntry {
                id: format!("JE-SEED-PAY-{co}-{idx:02}"),
                company: CompanyCode::from(co),
                posting_date: d(fy, 1, 25),
                document_date: d(fy, 1, 25),
                period: FiscalPeriod::new(fy, 1)?,
                reference: gr_ref,
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::GR_IR_CLEARING, val, ccy, format!("Clear GR/IR {part}")),
                    JournalLine::credit(accounts::CASH, val, ccy, format!("Vendor wire {part}")),
                ],
                posted_by: actor.id.clone(),
            },
        )?;
    }

    // Create ETO Port-Crane Project `WBS-CRANE-2026` in Month 1!
    let mut eto_bom = ProgressiveBom::new("PRJ-CRANE-2026", Revision::new("A"));
    eto_bom.add_line(
        ProgressiveBomLine::new(
            1,
            "VT-CU-BUSBAR",
            "Long-Lead Electrolytic Copper Busbars for STS Crane",
            "WBS-CRANE-2026.20",
            Qty::new(dec("300"), Unit::M),
            dec("38.00"),
            45,
            BomLineMaturity::ProvisionalLongLead,
        )
        .with_vendor("VEND-MCM-US"),
    )?;
    eto_bom.add_line(
        ProgressiveBomLine::new(
            2,
            "VT-SLIPRING-8P",
            "Long-Lead 8-Pole 400A ATEX Crane Slip Rings",
            "WBS-CRANE-2026.20",
            Qty::new(dec("12"), Unit::Ea),
            dec("860.00"),
            40,
            BomLineMaturity::ProvisionalLongLead,
        )
        .with_vendor("VEND-OMAHA-STEEL-US"),
    )?;
    eto_bom.add_line(
        ProgressiveBomLine::new(
            3,
            "VT-CRANE-BRACKET",
            "Custom Port-Crane Festoon Mounting Bracket (Draft CAD)",
            "WBS-CRANE-2026.30",
            Qty::new(dec("20"), Unit::Ea),
            dec("310.00"),
            20,
            BomLineMaturity::DraftEngineering,
        )
        .with_vendor("VEND-OMAHA-STEEL-US"),
    )?;

    let mut eto_project = EtoProject::create(
        CreateEtoProjectInput {
            id: "PRJ-CRANE-2026".into(),
            root_wbs: WbsId::from("WBS-CRANE-2026"),
            name: "Port of Tacoma STS Automated Crane Electrification".into(),
            company: CompanyCode::from("US01"),
            plant: PlantId::from("US-01"),
            customer_id: CustomerId::from("CUST-US-TACOMA-PORT"),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            contract_value: dec("485000.00"),
            planned_start: d(fy, 1, 15),
            planned_finish: d(fy, 12, 20),
            elements: vec![
                WbsElement::new("WBS-CRANE-2026", None, "1", "Port of Tacoma Crane Electrification Root", WbsPhase::Engineering, d(fy, 1, 15), d(fy, 12, 20), dec("15000.00")),
                WbsElement::new("WBS-CRANE-2026.10", Some(WbsId::from("WBS-CRANE-2026")), "1.1", "Electrical & Mechanical CAD Engineering", WbsPhase::Engineering, d(fy, 1, 15), d(fy, 4, 30), dec("65000.00")).with_cost_center("CC-US-ENG"),
                WbsElement::new("WBS-CRANE-2026.20", Some(WbsId::from("WBS-CRANE-2026")), "1.2", "Long-Lead Copper & Slip-Ring Procurement (Q-Stock)", WbsPhase::LongLeadProcurement, d(fy, 2, 1), d(fy, 4, 15), dec("95000.00")).with_cost_center("CC-US-MFG"),
                WbsElement::new("WBS-CRANE-2026.30", Some(WbsId::from("WBS-CRANE-2026")), "1.3", "Crane Festoon & Reel Fabrication", WbsPhase::Fabrication, d(fy, 4, 1), d(fy, 7, 31), dec("115000.00")).with_cost_center("CC-US-MFG"),
                WbsElement::new("WBS-CRANE-2026.40", Some(WbsId::from("WBS-CRANE-2026")), "1.4", "Factory Acceptance Test (FAT)", WbsPhase::FactoryAcceptanceTest, d(fy, 8, 1), d(fy, 10, 15), dec("35000.00")).with_cost_center("CC-US-MFG"),
                WbsElement::new("WBS-CRANE-2026.50", Some(WbsId::from("WBS-CRANE-2026")), "1.5", "Port Site Commissioning & Handover", WbsPhase::Commissioning, d(fy, 10, 16), d(fy, 12, 20), dec("40000.00")).with_cost_center("CC-US-ENG"),
            ],
            milestones: vec![
                BillingMilestone::new("MS-01-DEPOSIT", "WBS-CRANE-2026.10", "30% Mobilization & Long-Lead Deposit", dec("30"), dec("145500.00"), d(fy, 2, 15), RevenueRecognitionMode::DeferredBilling),
                BillingMilestone::new("MS-02-FAB", "WBS-CRANE-2026.30", "40% Fabrication & FAT Readiness", dec("40"), dec("194000.00"), d(fy, 6, 20), RevenueRecognitionMode::DirectRevenue),
                BillingMilestone::new("MS-03-COMM", "WBS-CRANE-2026.50", "30% Final Port Commissioning & Deferred Release", dec("30"), dec("145500.00"), d(fy, 12, 10), RevenueRecognitionMode::BillAndReleaseDeferred),
            ],
            progressive_bom: eto_bom,
            git_commit: Some("b71d0e4f39a1c52098ab12e47d3f9c6018e54a10".into()),
        },
        &actor,
        &store,
        WRITER,
    )?;

    run_month_end_close(&finance, &store, &actor, &fx_table, fy, 1)?;

    // =========================================================================
    // MONTH 2 (February 2026): Realized FX Payment, ETO Provisional PO & Deposit,
    // Quality NCR/Quarantine/Scrap/CAPA, US-01 & DE-01 Shop-Floor Work Orders
    // =========================================================================
    let eur_usd_m2 = fx_table.rate(Currency::EUR, Currency::USD, d(fy, 2, 10))?;
    let fx_settlement = finance.post_ap_payment(
        &store,
        &actor,
        &ApPaymentRequest {
            payment_id: "PAY-US-ND-2026-001".into(),
            company: CompanyCode::from("US01"),
            invoice_id: "AP-US-ND-2026-001".into(),
            payment_date: d(fy, 2, 10),
            amount: eur_ap_total,
            currency: Currency::EUR,
            fx_rate_to_functional: eur_usd_m2,
            cash_account: None,
            reference: "EUR wire NordDrive motors".into(),
        },
    )?;
    ensure!(!fx_settlement.realized_fx_gain_loss.is_zero());

    let prov_rel = release_provisional_procurement(
        &mut eto_project,
        Some(&sourcing),
        Some(&fx_table),
        d(fy, 2, 5),
        "PO-ETO-LL",
        &actor,
        &store,
        WRITER,
    )?;
    ensure!(prov_rel.held_engineering_lines.contains(&3));
    let mut eto_ll_pos = prov_rel.purchase_orders;
    for po in &mut eto_ll_pos {
        po.approve(&actor, &store, WRITER)?;
    }

    let tacoma_buyer = sales_catalog
        .customers
        .get(&CustomerId::from("CUST-US-TACOMA-PORT"))
        .unwrap()
        .tax_info
        .clone();
    let ms1 = bill_milestone(
        &mut eto_project,
        MilestoneBillingInput {
            milestone_id: "MS-01-DEPOSIT".into(),
            invoice_id: "INV-ETO-2026-MS1".into(),
            series: "ETO".into(),
            folio: "001".into(),
            billing_date: d(fy, 2, 15),
            due_date: d(fy, 3, 15),
            seller: us_seller_tax_info(),
            buyer: tacoma_buyer.clone(),
            payment_terms: "Net 30".into(),
            payment_method: "WIRE".into(),
            payment_form: "03".into(),
            buyer_reference: Some("PORT-TACOMA-PO-2026".into()),
            commodity_code: None,
            tax_category: "EXEMPT".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            deferred_release_amount: None,
        },
        &finance,
        &actor,
        &store,
        WRITER,
    )?;
    finance.post_ar_receipt(
        &store,
        &actor,
        &ArReceiptRequest {
            receipt_id: "RCPT-ETO-MS1".into(),
            company: CompanyCode::from("US01"),
            invoice_id: ms1.invoice.invoice_id.clone(),
            receipt_date: d(fy, 2, 22),
            amount: dec("145500.00"),
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            cash_account: None,
            reference: "Port of Tacoma MS1 Deposit".into(),
        },
    )?;

    // Quality Workflow at DE-01: bad incoming copper lot -> Inspection Fail -> NCR -> Quarantine (322) -> Scrap (551) -> CAPA!
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_po(
            "DE01", "DE-01", "RAW1", "VT-CU-BUSBAR",
            Qty::new(dec("30"), Unit::M), dec("36.00"), d(fy, 2, 12), "GR-DE-CU-BAD-02",
        )
        .with_currency(Currency::EUR)
        .with_lot("LOT-CU-BAD-02"),
    )?;
    finance.post_journal(
        &store,
        &actor,
        JournalEntry {
            id: "JE-PAY-DE-CU-BAD".into(),
            company: CompanyCode::from("DE01"),
            posting_date: d(fy, 2, 13),
            document_date: d(fy, 2, 13),
            period: FiscalPeriod::new(fy, 2)?,
            reference: "GR-DE-CU-BAD-02".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::GR_IR_CLEARING, dec("1080.00"), Currency::EUR, "Clear copper lot GR/IR"),
                JournalLine::credit(accounts::CASH, dec("1080.00"), Currency::EUR, "Settle copper shipment"),
            ],
            posted_by: actor.id.clone(),
        },
    )?;

    let insp = quality.record_inspection(
        &store,
        &actor,
        RecordInspectionInput {
            id: "INSP-DE-2026-001".into(),
            company: CompanyCode::from("DE01"),
            plant: PlantId::from("DE-01"),
            plan_id: InspectionPlanId::new("QP-DE-CU-BUSBAR"),
            lot_id: Some(LotId::from("LOT-CU-BAD-02")),
            serial_no: None,
            work_order_id: None,
            purchase_order_id: Some("GR-DE-CU-BAD-02".into()),
            wbs_id: None,
            inspected_at: d(fy, 2, 12),
            git_commit: Some("b71d0e4f39a1c52098ab12e47d3f9c6018e54a10".into()),
            digital_checks: vec![DigitalCheckEvidence {
                check_id: "FIT-SHROUD-CU".into(),
                kind: DigitalCheckKind::Fit,
                name: "Copper bar to PVC shroud clearance".into(),
                verdict: CheckVerdict::Pass,
                git_commit: None,
                measured_value: Some(dec("1.20")),
                limit_min: Some(dec("0.50")),
                limit_max: Some(dec("2.50")),
                unit: Some(Unit::Mm),
                linked_characteristic_id: Some("CH-WIDTH".into()),
                artifact_ref: Some("cad/vt-conductor-rail.mesh".into()),
                notes: "Nominal CAD clearance passes".into(),
            }],
            measurements: vec![
                PhysicalMeasurement {
                    characteristic_id: "CH-WIDTH".into(),
                    sample_no: 1,
                    measured: Qty::new(dec("40.42"), Unit::Mm), // Out of spec (+0.42 > +0.15)!
                    is_coupon: false,
                    gauge_id: Some("CMM-DE-01".into()),
                    notes: Some("Oversized extrusion width".into()),
                },
                PhysicalMeasurement {
                    characteristic_id: "CH-THICK".into(),
                    sample_no: 1,
                    measured: Qty::new(dec("10.02"), Unit::Mm),
                    is_coupon: false,
                    gauge_id: Some("MIC-DE-02".into()),
                    notes: None,
                },
            ],
        },
    )?;
    ensure!(insp.record.verdict == InspectionVerdict::Fail);

    let ncr_out = quality.open_ncr(
        &store,
        &actor,
        OpenNcrInput {
            id: bomcad_quality::NcrId::new("NCR-DE-2026-001"),
            company: CompanyCode::from("DE01"),
            plant: PlantId::from("DE-01"),
            inspection_record_id: Some(insp.record.id.clone()),
            part_id: PartId::from("VT-CU-BUSBAR"),
            revision: Revision::new("A"),
            lot_id: Some(LotId::from("LOT-CU-BAD-02")),
            serial_no: None,
            affected_qty: Qty::new(dec("30"), Unit::M),
            unit_cost: dec("36.00"),
            currency: Currency::EUR,
            source_inventory_account: accounts::INVENTORY_RAW.into(),
            severity: NcrSeverity::Major,
            description: "Oversized busbar profile width (40.42 mm vs 40.00 +/-0.15 mm)".into(),
            defect_codes: vec!["DIM-WIDTH-OOT".into()],
            opened_at: d(fy, 2, 13),
            wbs_id: None,
        },
    )?;
    let quality_ncr_id = ncr_out.ncr.id.to_string();

    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::move_to_quarantine(
            "DE01", "DE-01", "RAW1", "VT-CU-BUSBAR",
            Qty::new(dec("30"), Unit::M), d(fy, 2, 13), "NCR-DE-2026-001-QUAR",
        )
        .with_lot("LOT-CU-BAD-02"),
    )?;
    quality.disposition_ncr(
        &store,
        &actor,
        &ncr_out.ncr.id,
        DispositionDecision {
            disposition: Disposition::Scrap,
            decided_by: actor.id.clone(),
            decided_at: d(fy, 2, 14),
            rationale: "Extrusion width exceeds shroud envelope; scrap lot".into(),
            concession_approver: None,
            rework_routing_id: None,
            vendor_rma_ref: None,
            financial_impact: Some(Money::new(dec("1080.00"), Currency::EUR)),
        },
    )?;
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::scrap(
            "DE01", "DE-01", "RAW1", "VT-CU-BUSBAR",
            Qty::new(dec("30"), Unit::M), d(fy, 2, 14), "NCR-DE-2026-001-SCRAP",
        )
        .with_bucket(StockBucket::Quarantine)
        .with_lot("LOT-CU-BAD-02"),
    )?;
    let capa_out = quality.open_capa(
        &store,
        &actor,
        OpenCapaInput {
            id: bomcad_quality::CapaId::new("CAPA-DE-2026-001"),
            company: CompanyCode::from("DE01"),
            plant: PlantId::from("DE-01"),
            ncr_ids: vec![ncr_out.ncr.id.clone()],
            root_cause: "Mill die wear not detected before dispatch due to skipped laser gauge check".into(),
            containment_action: Some("Quarantine & scrap heat #882; 100% check incoming bars".into()),
            corrective_actions: vec![CorrectiveAction {
                action_id: "CA-01".into(),
                description: "Require EN 10204 3.1 dimensional laser-gauge certificate per copper heat".into(),
                owner: "quality-lead-de".into(),
                due_date: d(fy, 2, 22),
                completed_at: None,
                linked_eco_id: None,
            }],
            preventive_actions: vec!["Add SPC width control chart to DE-01 incoming gate".into()],
            opened_at: d(fy, 2, 15),
        },
    )?;
    let quality_capa_id = capa_out.capa.id.to_string();
    quality.complete_corrective_action(&store, &actor, &capa_out.capa.id, "CA-01", d(fy, 2, 20), None)?;
    quality.verify_and_close_capa(
        &store,
        &actor,
        &capa_out.capa.id,
        EffectivenessVerification {
            verified_by: actor.id.clone(),
            verified_at: d(fy, 2, 24),
            method: "Audit of 3 consecutive incoming copper mill heats".into(),
            effective: true,
            evidence_inspection_ids: vec![insp.record.id.clone()],
            notes: "All subsequent heats measured within 40.00 +/- 0.06 mm".into(),
        },
    )?;

    // Shop-floor Work Orders across DE-01 & US-01
    run_full_work_order(
        &mut ops, &store, &finance, &actor, &policy, &mut all_wos,
        "WO-DE-2026-001", "DE01", "DE-01", "VT-SLIPRING-8P", "RTG-DE-SLIPRING",
        dec("24"), dec("0"), Currency::EUR, d(fy, 2, 10), d(fy, 2, 20), None,
        &[
            ("VT-CU-BUSBAR", "RAW1", dec("96"), Unit::M, dec("36.00"), None),
            ("VT-BRUSH-V4", "RAW1", dec("192"), Unit::Ea, dec("21.50"), None),
        ],
        "FG01", dec("520.00"), None,
    )?;
    run_full_work_order(
        &mut ops, &store, &finance, &actor, &policy, &mut all_wos,
        "WO-DE-2026-002", "DE01", "DE-01", "VT-CR-4P-400A", "RTG-DE-RAIL",
        dec("30"), dec("0"), Currency::EUR, d(fy, 2, 14), d(fy, 2, 24), None,
        &[
            ("VT-CU-BUSBAR", "RAW1", dec("120"), Unit::M, dec("36.00"), None),
            ("VT-BRUSH-V4", "RAW1", dec("120"), Unit::Ea, dec("21.50"), None),
        ],
        "FG01", dec("390.00"), None,
    )?;
    run_full_work_order(
        &mut ops, &store, &finance, &actor, &policy, &mut all_wos,
        "WO-US-2026-001", "US01", "US-01", "VT-MCR-600-ATEX", "RTG-US-MCR600",
        dec("8"), dec("0"), Currency::USD, d(fy, 2, 12), d(fy, 2, 22), None,
        &[
            ("VT-MOTOR-IEC100", "RAW1", dec("8"), Unit::Ea, dec("1166.40"), Some("LOT-M100-01")),
            ("VT-DRUM-600", "RAW1", dec("8"), Unit::Ea, dec("534.00"), Some("LOT-DRUM600-01")),
            ("VT-SLIPRING-8P", "RAW1", dec("8"), Unit::Ea, dec("880.00"), None),
            ("VT-CABLE-400V", "RAW1", dec("480"), Unit::M, dec("19.50"), None),
        ],
        "FG01", dec("3800.00"),
        Some(&[
            "VT-MCR-2026-0001",
            "VT-MCR-2026-0002",
            "VT-MCR-2026-0003",
            "VT-MCR-2026-0004",
            "VT-MCR-2026-0005",
            "VT-MCR-2026-0006",
            "VT-MCR-2026-0007",
            "VT-MCR-2026-0008",
        ]),
    )?;
    run_full_work_order(
        &mut ops, &store, &finance, &actor, &policy, &mut all_wos,
        "WO-US-2026-002", "US01", "US-01", "VT-MCR-800-ATEX", "RTG-US-MCR800",
        dec("4"), dec("0"), Currency::USD, d(fy, 2, 16), d(fy, 2, 25), None,
        &[
            ("VT-MOTOR-IEC132", "RAW1", dec("4"), Unit::Ea, dec("1641.60"), Some("LOT-M132-01")),
            ("VT-DRUM-800", "RAW1", dec("4"), Unit::Ea, dec("790.00"), Some("LOT-DRUM800-01")),
            ("VT-SLIPRING-8P", "RAW1", dec("4"), Unit::Ea, dec("880.00"), None),
            ("VT-CABLE-400V", "RAW1", dec("520"), Unit::M, dec("19.50"), None),
        ],
        "FG01", dec("5600.00"),
        Some(&[
            "VT-MCR-800-2026-0001",
            "VT-MCR-800-2026-0002",
            "VT-MCR-800-2026-0003",
            "VT-MCR-800-2026-0004",
        ]),
    )?;

    run_month_end_close(&finance, &store, &actor, &fx_table, fy, 2)?;

    // =========================================================================
    // MONTH 3 (March 2026): ETO Q-Stock Receipt (1330), Intercompany DE01->US01,
    // CPQ Verified ATEX Reel #1 -> SO-US-2026-001 (Omaha NE Taxable 7.0%)
    // =========================================================================
    for (pidx, po) in eto_ll_pos.iter_mut().enumerate() {
        for lidx in 0..po.lines.len() {
            let line_no = po.lines[lidx].line_no;
            let qty = po.lines[lidx].ordered_qty;
            let val = round2(qty * po.lines[lidx].unit_price);
            receive_q_stock_from_po(
                &mut eto_project,
                po,
                QStockReceiptInput {
                    gr_id: format!("GR-ETO-Q-{pidx}-{line_no}"),
                    po_line_no: line_no,
                    quantity: qty,
                    receipt_date: d(fy, 3, 10),
                    storage_location: Some(StorageLocation::from("Q-PROJ")),
                    lot_id: Some(LotId::from(format!("LOT-ETO-Q-{pidx}-{line_no}"))),
                    serial_no: None,
                    delivery_note: Some(format!("DN-ETO-LL-{pidx}")),
                },
                &policy,
                &actor,
                &store,
                WRITER,
            )?;
            finance.post_journal(
                &store,
                &actor,
                JournalEntry {
                    id: format!("JE-ETO-Q-PAY-{pidx}-{line_no}"),
                    company: CompanyCode::from("US01"),
                    posting_date: d(fy, 3, 20),
                    document_date: d(fy, 3, 20),
                    period: FiscalPeriod::new(fy, 3)?,
                    reference: po.id.clone(),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(accounts::GR_IR_CLEARING, val, Currency::USD, "Clear ETO Q-stock GR/IR"),
                        JournalLine::credit(accounts::CASH, val, Currency::USD, "Pay ETO long-lead vendor"),
                    ],
                    posted_by: actor.id.clone(),
                },
            )?;
        }
    }
    all_pos.extend(eto_ll_pos);

    execute_physical_intercompany_sto(
        &store, &finance, &actor, &policy,
        "STO-DE-US-01",
        "DE01", "DE-01", "FG01",
        "US01", "US-01", "RAW1",
        "VT-SLIPRING-8P", dec("8"), Unit::Ea,
        dec("680.00"), Currency::EUR, None,
        d(fy, 3, 8), d(fy, 3, 15),
    )?;
    let de_export_us_invoice = post_matched_intercompany_pair(
        &finance, &store, &actor, &fx_table,
        "DE-US-Q1",
        "DE01", Currency::EUR, de_seller_tax_info(),
        "US01", Currency::USD, us_seller_tax_info(),
        "VT-SLIPRING-8P",
        "Intercompany Engineering & Slip-Ring Core Allocation DE->US Q1",
        dec("18000.00"),
        d(fy, 3, 18),
        Some(d(fy, 3, 26)),
    )?;
    let mut de_export_us_for_comp = de_export_us_invoice;
    let de_pack = build_de_eu_pack();
    de_pack.calculate_tax(&mut de_export_us_for_comp)?;

    // CPQ Verified ATEX Reel #1 -> SO-US-2026-001 (Omaha NE Taxable 7.0%)
    let us_tax_pack = build_us_tax_pack()?;
    let cust_us_tax = sales_catalog.customers.get(&CustomerId::from("CUST-US-OMAHA-TAX")).unwrap().clone();
    let pl_us = sales_catalog.price_lists.get("PL-US-2026").unwrap().clone();
    let atp_net_m3 = build_live_atp_network(&store, &transfer_lanes)?;
    let mut q_us_1 = SalesQuote::configure(
        "QT-US-2026-001",
        &cust_us_tax,
        &pl_us,
        d(fy, 3, 12),
        d(fy, 4, 12),
        d(fy, 3, 20),
        &[QuoteLineRequest { line_no: 1, part_id: PartId::from("VT-MCR-600-ATEX"), quantity: dec("3"), wbs_id: None }],
        Some(&fx_table),
        Some(&atp_net_m3),
        &actor,
        &store,
        WRITER,
    )?;
    let mut so_us_1 = SalesOrder::from_quote(
        "SO-US-2026-001",
        &mut q_us_1,
        Some("PO-MIDWEST-8821".into()),
        Currency::USD,
        Decimal::ONE,
        d(fy, 3, 14),
        d(fy, 3, 20),
        None,
        &actor,
        &store,
        WRITER,
    )?;
    allocate_sales_order(&mut so_us_1, &atp_net_m3, d(fy, 3, 14), true, true, &actor, &store, WRITER)?;
    ship_sales_order(
        &mut so_us_1,
        ShipmentRequest {
            shipment_id: "SHP-US-2026-001".into(),
            ship_date: d(fy, 3, 18),
            ship_from_plant: Some(PlantId::from("US-01")),
            carrier: "Midwest Freight Flatbed".into(),
            tracking_no: Some("MWF-2026-8821".into()),
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("3"),
                storage_location: StorageLocation::from("FG01"),
                source_bucket: Some(StockBucket::Unrestricted),
                lot_id: None,
                serial_nos: vec![
                    SerialNo::from("VT-MCR-2026-0001"),
                    SerialNo::from("VT-MCR-2026-0002"),
                    SerialNo::from("VT-MCR-2026-0003"),
                ],
                consume_reservation: false,
            }],
        },
        &policy,
        &actor,
        &store,
        WRITER,
    )?;
    let inv_us_1_out = invoice_sales_order(
        &mut so_us_1,
        &cust_us_tax,
        SalesInvoiceRequest {
            invoice_id: "US-INV-2026-0001".into(),
            series: "US".into(),
            folio: "0001".into(),
            invoice_date: d(fy, 3, 19),
            seller: us_seller_tax_info(),
            tax_category: Some("TAXABLE".into()),
            fallback_tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            export_code: None,
            revenue_account: None,
            shipped_only: true,
        },
        Some(&us_tax_pack),
        Some(&finance),
        &actor,
        &store,
        WRITER,
    )?;
    let us_taxable_invoice = inv_us_1_out.invoice.clone();
    ensure!(us_taxable_invoice.tax_total > Decimal::ZERO, "Omaha NE taxable sale must accrue 7% tax");
    finance.post_ar_receipt(
        &store,
        &actor,
        &ArReceiptRequest {
            receipt_id: "RCPT-US-0001".into(),
            company: CompanyCode::from("US01"),
            invoice_id: us_taxable_invoice.invoice_id.clone(),
            receipt_date: d(fy, 3, 27),
            amount: us_taxable_invoice.grand_total,
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            cash_account: None,
            reference: "ACH Midwest Intermodal".into(),
        },
    )?;
    all_sos.push(so_us_1);

    run_month_end_close(&finance, &store, &actor, &fx_table, fy, 3)?;

    // =========================================================================
    // MONTH 4 (April 2026): ETO Progressive BOM Freeze + Bracket PO + Partial
    // Q-Stock Receipt + Start ETO Fab WO (so May ECO hits Q-Stock, PO & WIP!),
    // IC US01->MX01, DE Domestic XRechnung & DE->FR Peppol Sales, Cycle Count
    // =========================================================================
    freeze_progressive_bom(
        &mut eto_project,
        Revision::new("B"),
        "a4f9c21d8b703e52f1c94a86e2017d3b95c41f02",
        Some(&[3]),
        &[],
        &actor,
        &store,
        WRITER,
    )?;
    let frz_rel = release_frozen_procurement(
        &mut eto_project,
        Some(&sourcing),
        Some(&fx_table),
        d(fy, 4, 4),
        "PO-ETO-FRZ",
        &actor,
        &store,
        WRITER,
    )?;
    let mut eto_frz_pos = frz_rel.purchase_orders;
    for po in &mut eto_frz_pos {
        po.approve(&actor, &store, WRITER)?;
    }
    if let Some(po) = eto_frz_pos.first_mut() {
        let partial_val = round2(dec("10") * po.lines[0].unit_price);
        receive_q_stock_from_po(
            &mut eto_project,
            po,
            QStockReceiptInput {
                gr_id: "GR-ETO-BRK-PARTIAL".into(),
                po_line_no: 1,
                quantity: dec("10"),
                receipt_date: d(fy, 4, 14),
                storage_location: Some(StorageLocation::from("Q-PROJ")),
                lot_id: Some(LotId::from("LOT-ETO-BRK-A")),
                serial_no: None,
                delivery_note: Some("DN-HSS-BRK-01".into()),
            },
            &policy,
            &actor,
            &store,
            WRITER,
        )?;
        finance.post_journal(
            &store,
            &actor,
            JournalEntry {
                id: "JE-ETO-BRK-PARTIAL-PAY".into(),
                company: CompanyCode::from("US01"),
                posting_date: d(fy, 4, 20),
                document_date: d(fy, 4, 20),
                period: FiscalPeriod::new(fy, 4)?,
                reference: po.id.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(accounts::GR_IR_CLEARING, partial_val, Currency::USD, "Clear partial crane bracket GR/IR"),
                    JournalLine::credit(accounts::CASH, partial_val, Currency::USD, "Pay partial crane brackets"),
                ],
                posted_by: actor.id.clone(),
            },
        )?;
    }
    all_pos.extend(eto_frz_pos);

    // Start ETO Fabrication WO issuing 4 brackets + copper + slip rings from Q-Stock into WIP
    let mut wo_eto = ops
        .create_work_order(
            &store,
            &actor,
            CreateWorkOrderInput {
                id: WorkOrderId::new("WO-ETO-CRANE-01"),
                company: CompanyCode::from("US01"),
                plant: PlantId::from("US-01"),
                part_id: PartId::from("VT-PORT-CRANE-SYS"),
                revision: Revision::new("A"),
                planned_qty: Qty::new(Decimal::ONE, Unit::Ea),
                routing_id: RoutingId::new("RTG-US-ETO-CRANE"),
                wbs_id: Some(WbsId::from("WBS-CRANE-2026.30")),
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: None,
                planned_start: d(fy, 4, 16),
                planned_due: d(fy, 6, 15),
                git_commit: Some("a4f9c21d8b703e52f1c94a86e2017d3b95c41f02".into()),
                reservations: vec![
                    ComponentReservation { part_id: PartId::from("VT-CRANE-BRACKET"), required_qty: Qty::new(dec("4"), Unit::Ea), issued_qty: Decimal::ZERO, unit_standard_cost: dec("310.00"), storage_location: StorageLocation::from("Q-PROJ"), backflush: false },
                    ComponentReservation { part_id: PartId::from("VT-CU-BUSBAR"), required_qty: Qty::new(dec("200"), Unit::M), issued_qty: Decimal::ZERO, unit_standard_cost: dec("38.00"), storage_location: StorageLocation::from("Q-PROJ"), backflush: false },
                    ComponentReservation { part_id: PartId::from("VT-SLIPRING-8P"), required_qty: Qty::new(dec("8"), Unit::Ea), issued_qty: Decimal::ZERO, unit_standard_cost: dec("860.00"), storage_location: StorageLocation::from("Q-PROJ"), backflush: false },
                ],
            },
        )?
        .order;
    ops.release_work_order(&store, &actor, &wo_eto.id, d(fy, 4, 16))?;
    let mut eto_kit_lines = Vec::new();
    for (p, q, u, lot) in [
        ("VT-CRANE-BRACKET", dec("4"), Unit::Ea, "LOT-ETO-BRK-A"),
        ("VT-CU-BUSBAR", dec("200"), Unit::M, "LOT-ETO-Q-0-1"),
        ("VT-SLIPRING-8P", dec("8"), Unit::Ea, "LOT-ETO-Q-1-1"),
    ] {
        let wbs_src = if p == "VT-CRANE-BRACKET" { "WBS-CRANE-2026.30" } else { "WBS-CRANE-2026.20" };
        let res = LedgerService::post_movement(
            &store,
            &actor,
            &policy,
            MovementRequest::goods_issue_to_order(
                "US01", "US-01", "Q-PROJ", p,
                Qty::new(q, u), d(fy, 4, 18), "WO-ETO-CRANE-01",
            )
            .with_bucket(StockBucket::ProjectQStock(WbsId::from(wbs_src)))
            .with_lot(lot)
            .with_wbs(wbs_src),
        )?;
        let uc = if q.is_zero() { Decimal::ZERO } else { (res.total_value.amount / q).round_dp(4) };
        eto_kit_lines.push(KitIssueLine {
            part_id: PartId::from(p),
            qty: q,
            actual_unit_cost: Some(uc),
        });
    }
    wo_eto = ops
        .issue_kit(&store, &actor, &wo_eto.id, d(fy, 4, 18), Some(eto_kit_lines))?
        .order;

    // Intercompany US01 -> MX01 physical STO + matched IC invoice
    execute_physical_intercompany_sto(
        &store, &finance, &actor, &policy,
        "STO-US-MX-01",
        "US01", "US-01", "RAW1",
        "MX01", "MX-01", "RAW1",
        "VT-MOTOR-IEC100", dec("4"), Unit::Ea,
        dec("1250.00"), Currency::USD, Some("LOT-M100-01"),
        d(fy, 4, 5), d(fy, 4, 12),
    )?;
    post_matched_intercompany_pair(
        &finance, &store, &actor, &fx_table,
        "US-MX-Q2",
        "US01", Currency::USD, us_seller_tax_info(),
        "MX01", Currency::MXN, mx_seller_tax_info(),
        "VT-MOTOR-IEC100",
        "Intercompany Drive Kit & Licensing US->MX Q2",
        dec("14000.00"),
        d(fy, 4, 15),
        Some(d(fy, 4, 24)),
    )?;

    // DE01 Domestic Sale (19% USt + 7% reduced manual -> XRechnung 3.0)
    let cust_de = sales_catalog.customers.get(&CustomerId::from("CUST-DE-STUTTGART")).unwrap().clone();
    let cust_fr = sales_catalog.customers.get(&CustomerId::from("CUST-FR-LYON")).unwrap().clone();
    let pl_de = sales_catalog.price_lists.get("PL-DE-2026").unwrap().clone();
    let atp_net_m4 = build_live_atp_network(&store, &transfer_lanes)?;

    let mut q_de_dom = SalesQuote::configure(
        "QT-DE-2026-001",
        &cust_de,
        &pl_de,
        d(fy, 4, 10),
        d(fy, 5, 10),
        d(fy, 4, 18),
        &[
            QuoteLineRequest { line_no: 1, part_id: PartId::from("VT-CR-4P-400A"), quantity: dec("10"), wbs_id: None },
            QuoteLineRequest { line_no: 2, part_id: PartId::from("DOC-MANUAL-DE"), quantity: dec("2"), wbs_id: None },
        ],
        Some(&fx_table),
        Some(&atp_net_m4),
        &actor,
        &store,
        WRITER,
    )?;
    let mut so_de_dom = SalesOrder::from_quote(
        "SO-DE-2026-001",
        &mut q_de_dom,
        Some("BEST-2026-771".into()),
        Currency::EUR,
        Decimal::ONE,
        d(fy, 4, 11),
        d(fy, 4, 18),
        None,
        &actor,
        &store,
        WRITER,
    )?;
    ship_sales_order(
        &mut so_de_dom,
        ShipmentRequest {
            shipment_id: "SHP-DE-2026-001".into(),
            ship_date: d(fy, 4, 16),
            ship_from_plant: Some(PlantId::from("DE-01")),
            carrier: "DHL Freight DE".into(),
            tracking_no: Some("DHL-DE-4401".into()),
            lines: vec![
                ShipmentLineInput { so_line_no: 1, quantity: dec("10"), storage_location: StorageLocation::from("FG01"), source_bucket: Some(StockBucket::Unrestricted), lot_id: None, serial_nos: Vec::new(), consume_reservation: false },
                ShipmentLineInput { so_line_no: 2, quantity: dec("2"), storage_location: StorageLocation::from("FG01"), source_bucket: Some(StockBucket::Unrestricted), lot_id: None, serial_nos: Vec::new(), consume_reservation: false },
            ],
        },
        &policy,
        &actor,
        &store,
        WRITER,
    )?;
    let inv_de_dom_out = invoice_sales_order(
        &mut so_de_dom,
        &cust_de,
        SalesInvoiceRequest {
            invoice_id: "DE-2026-000101".into(),
            series: "RE".into(),
            folio: "000101".into(),
            invoice_date: d(fy, 4, 17),
            seller: de_seller_tax_info(),
            tax_category: Some("S".into()),
            fallback_tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            export_code: None,
            revenue_account: None,
            shipped_only: true,
        },
        Some(&de_pack),
        Some(&finance),
        &actor,
        &store,
        WRITER,
    )?;
    let de_domestic_invoice = inv_de_dom_out.invoice.clone();
    ensure!(de_domestic_invoice.tax_total > Decimal::ZERO);
    finance.post_ar_receipt(
        &store,
        &actor,
        &ArReceiptRequest {
            receipt_id: "RCPT-DE-000101".into(),
            company: CompanyCode::from("DE01"),
            invoice_id: de_domestic_invoice.invoice_id.clone(),
            receipt_date: d(fy, 4, 26),
            amount: de_domestic_invoice.grand_total,
            currency: Currency::EUR,
            fx_rate_to_functional: Decimal::ONE,
            cash_account: None,
            reference: "SEPA Stuttgart Kranbau".into(),
        },
    )?;
    all_sos.push(so_de_dom);

    // DE -> FR EU Intra-Community Reverse-Charge (AE, 0% VAT -> Peppol BIS 3.0)
    let mut q_de_fr = SalesQuote::configure(
        "QT-DE-FR-2026-002",
        &cust_fr,
        &pl_de,
        d(fy, 4, 12),
        d(fy, 5, 12),
        d(fy, 4, 22),
        &[QuoteLineRequest { line_no: 1, part_id: PartId::from("VT-SLIPRING-8P"), quantity: dec("6"), wbs_id: None }],
        Some(&fx_table),
        Some(&atp_net_m4),
        &actor,
        &store,
        WRITER,
    )?;
    let mut so_de_fr = SalesOrder::from_quote(
        "SO-DE-2026-002",
        &mut q_de_fr,
        Some("PO-FR-LYON-9001".into()),
        Currency::EUR,
        Decimal::ONE,
        d(fy, 4, 13),
        d(fy, 4, 22),
        None,
        &actor,
        &store,
        WRITER,
    )?;
    ship_sales_order(
        &mut so_de_fr,
        ShipmentRequest {
            shipment_id: "SHP-DE-2026-002".into(),
            ship_date: d(fy, 4, 19),
            ship_from_plant: Some(PlantId::from("DE-01")),
            carrier: "DB Schenker EU".into(),
            tracking_no: Some("DBS-FR-9001".into()),
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("6"),
                storage_location: StorageLocation::from("FG01"),
                source_bucket: Some(StockBucket::Unrestricted),
                lot_id: None,
                serial_nos: Vec::new(),
                consume_reservation: false,
            }],
        },
        &policy,
        &actor,
        &store,
        WRITER,
    )?;
    let inv_de_fr_out = invoice_sales_order(
        &mut so_de_fr,
        &cust_fr,
        SalesInvoiceRequest {
            invoice_id: "DE-EU-FR-2026-001".into(),
            series: "EU".into(),
            folio: "0001".into(),
            invoice_date: d(fy, 4, 20),
            seller: de_seller_tax_info(),
            tax_category: Some("S".into()),
            fallback_tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            export_code: None,
            revenue_account: None,
            shipped_only: true,
        },
        Some(&de_pack),
        Some(&finance),
        &actor,
        &store,
        WRITER,
    )?;
    let de_eu_fr_invoice = inv_de_fr_out.invoice.clone();
    ensure!(de_eu_fr_invoice.tax_total.is_zero() && de_eu_fr_invoice.lines[0].tax_category == "AE");
    finance.post_ar_receipt(
        &store,
        &actor,
        &ArReceiptRequest {
            receipt_id: "RCPT-DE-FR-001".into(),
            company: CompanyCode::from("DE01"),
            invoice_id: de_eu_fr_invoice.invoice_id.clone(),
            receipt_date: d(fy, 4, 27),
            amount: de_eu_fr_invoice.grand_total,
            currency: Currency::EUR,
            fx_rate_to_functional: Decimal::ONE,
            cash_account: None,
            reference: "SEPA Lyon Port Systems".into(),
        },
    )?;
    all_sos.push(so_de_fr);

    // Cycle Count Adjustments (SAP 701/702) at US-01 and MX-01
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::cycle_count(
            "US01", "US-01", "RAW1", "VT-BRUSH-V4",
            Qty::new(dec("-2"), Unit::Ea), d(fy, 4, 25), "CC-US-2026-Q2",
        ),
    )?;
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::cycle_count(
            "MX01", "MX-01", "RAW1", "VT-CU-BUSBAR",
            Qty::new(dec("3"), Unit::M), d(fy, 4, 25), "CC-MX-2026-Q2",
        ),
    )?;

    run_month_end_close(&finance, &store, &actor, &fx_table, fy, 4)?;

    // =========================================================================
    // MONTH 5 (May 2026): Mid-Project 3D CAD ECO (`ECO-2026-001`) with REAL
    // `bomcad-compare` & Q-Stock/PO/WIP Blast Radius! + MX-01 Shop-Floor WO
    // + MX Domestic CFDI 4.0 & MX->US Export CFDI 4.0 Sales!
    // =========================================================================
    let eco_id = EcoId::new("ECO-2026-001");
    ecm.draft_eco(
        &store,
        &actor,
        DraftEcoInput {
            id: eco_id.clone(),
            company: CompanyCode::from("US01"),
            plant: PlantId::from("US-01"),
            part_id: PartId::from("VT-CRANE-BRACKET"),
            from_rev: Revision::new("A"),
            to_rev: Revision::new("B"),
            title: "STS Port-Crane Wind-Load Gusset Reinforcement (Rev A -> Rev B)".into(),
            description: "Thicken bracket web 12->20mm and add dual welded wind-load gusset ribs for Tacoma 140 km/h gust spec.".into(),
            reason: EcoReason::Safety,
            interchangeability: EcmInterchangeability::NonInterchangeable,
            wbs_id: Some(WbsId::from("WBS-CRANE-2026.30")),
            effective_date: d(fy, 5, 15),
            serial_from: None,
            git_commit: Some("e91c4a805fb392017d6e22a9c408b153f72d91e4".into()),
            currency: Currency::USD,
            before_bom: vec![RevisionBomLine::new(
                1,
                "VT-BRACKET-STEEL-BLANK",
                Qty::new(Decimal::ONE, Unit::Ea),
                dec("310.00"),
            )],
            after_bom: vec![
                RevisionBomLine::new(
                    1,
                    "VT-BRACKET-STEEL-BLANK",
                    Qty::new(Decimal::ONE, Unit::Ea),
                    dec("385.00"),
                ),
                RevisionBomLine::new(2, "VT-CU-BUSBAR", Qty::new(dec("0.5"), Unit::M), dec("38.00")),
            ],
            before_unit_cost: Some(dec("310.00")),
            after_unit_cost: Some(dec("404.00")),
            before_scene: Some(SceneRef::from_scene(
                "cad/vt-eco-bracket-before.mesh",
                &cad.eco_bracket_before,
                Some("a4f9c21d8b703e52f1c94a86e2017d3b95c41f02".into()),
            )),
            after_scene: Some(SceneRef::from_scene(
                "cad/vt-eco-bracket-after.mesh",
                &cad.eco_bracket_after,
                Some("e91c4a805fb392017d6e22a9c408b153f72d91e4".into()),
            )),
            rework_cost_per_unit: Some(dec("125.00")),
        },
    )?;

    let live_us_ledger_m5 = StockLedger::project(&store, &CompanyCode::from("US01"))?;
    let mut live_wos_for_eco = all_wos.clone();
    live_wos_for_eco.push(wo_eto.clone());

    let eco_analyzed = ecm.analyze_blast_radius(
        &store,
        &actor,
        &eco_id,
        &BlastRadiusInput {
            before_scene: Some(&cad.eco_bracket_before),
            after_scene: Some(&cad.eco_bracket_after),
            stock_ledger: &live_us_ledger_m5,
            purchase_orders: &all_pos,
            work_orders: &live_wos_for_eco,
            options: BlastRadiusOptions::default(),
        },
    )?;
    let blast_report: BlastRadiusReport = eco_analyzed
        .eco
        .blast_radius
        .clone()
        .context("ECO blast radius report")?;
    ensure!(
        blast_report
            .geometry
            .as_ref()
            .is_some_and(|g| g.shape_changed && g.added_count >= 2),
        "REAL bomcad-compare MUST detect Rev A -> Rev B bracket geometry change + gussets"
    );
    ensure!(
        !blast_report.affected_stock.is_empty()
            && !blast_report.affected_po_lines.is_empty()
            && !blast_report.affected_work_orders.is_empty(),
        "May ECO blast radius MUST hit Q-Stock, open PO, and in-flight WIP WO simultaneously"
    );

    ecm.submit_for_approval(&store, &actor, &eco_id)?;
    ecm.approve_eco(&store, &actor, &eco_id)?;
    ecm.implement_eco(&store, &actor, &eco_id, &mut rev_registry)?;

    // MX-01 Shop-Floor Work Order (20 x VT-FESTOON-TROLLEY)
    run_full_work_order(
        &mut ops, &store, &finance, &actor, &policy, &mut all_wos,
        "WO-MX-2026-001", "MX01", "MX-01", "VT-FESTOON-TROLLEY", "RTG-MX-TROLLEY",
        dec("20"), dec("0"), Currency::MXN, d(fy, 5, 5), d(fy, 5, 14), None,
        &[
            ("VT-CABLE-400V", "RAW1", dec("240"), Unit::M, dec("310.00"), None),
            ("VT-CU-BUSBAR", "RAW1", dec("20"), Unit::M, dec("720.00"), None),
        ],
        "FG01", dec("4600.00"), None,
    )?;

    // MX01 Domestic Customer Sale (16% IVA + retenciones -> SAT CFDI 4.0)
    let mx_pack = bomcad_compliance::MxCfdiPack::new();
    let cust_mx_dom = sales_catalog.customers.get(&CustomerId::from("CUST-MX-MONTERREY")).unwrap().clone();
    let pl_mx = sales_catalog.price_lists.get("PL-MX-2026").unwrap().clone();
    let atp_net_m5 = build_live_atp_network(&store, &transfer_lanes)?;

    let mut q_mx_dom = SalesQuote::configure(
        "QT-MX-2026-001",
        &cust_mx_dom,
        &pl_mx,
        d(fy, 5, 16),
        d(fy, 6, 16),
        d(fy, 5, 22),
        &[QuoteLineRequest { line_no: 1, part_id: PartId::from("VT-FESTOON-TROLLEY"), quantity: dec("8"), wbs_id: None }],
        Some(&fx_table),
        Some(&atp_net_m5),
        &actor,
        &store,
        WRITER,
    )?;
    let mut so_mx_dom = SalesOrder::from_quote(
        "SO-MX-2026-001",
        &mut q_mx_dom,
        Some("OC-GPN-2026-501".into()),
        Currency::MXN,
        Decimal::ONE,
        d(fy, 5, 17),
        d(fy, 5, 22),
        None,
        &actor,
        &store,
        WRITER,
    )?;
    ship_sales_order(
        &mut so_mx_dom,
        ShipmentRequest {
            shipment_id: "SHP-MX-2026-001".into(),
            ship_date: d(fy, 5, 19),
            ship_from_plant: Some(PlantId::from("MX-01")),
            carrier: "Transportes Regiomontanos".into(),
            tracking_no: Some("TRM-2026-501".into()),
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("8"),
                storage_location: StorageLocation::from("FG01"),
                source_bucket: Some(StockBucket::Unrestricted),
                lot_id: None,
                serial_nos: Vec::new(),
                consume_reservation: false,
            }],
        },
        &policy,
        &actor,
        &store,
        WRITER,
    )?;
    let mut mx_domestic_invoice = TaxInvoice {
        invoice_id: "MX-CFDI-2026-0001".into(),
        company: CompanyCode::from("MX01"),
        series: "A".into(),
        folio: "1001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(fy, 5, 20).and_time(NaiveTime::from_hms_opt(13, 30, 0).unwrap()).and_utc(),
        due_date: d(fy, 6, 19),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: mx_seller_tax_info(),
        buyer: cust_mx_dom.tax_info.clone(),
        payment_terms: "Contado 30 dias".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G03".into()),
        export_code: Some("01".into()),
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::from("VT-FESTOON-TROLLEY"),
                description: "Carro portacable festoon industrial para grua portuaria".into(),
                quantity: dec("8"),
                unit: Unit::Ea,
                unit_price: dec("18500.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("26121600".into()),
                tax_category: "02".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: dec("0.04"),
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::from("SVC-MX-COMMISSION"),
                description: "Servicio de instalacion y calibracion de sistema festoon".into(),
                quantity: dec("6"),
                unit: Unit::Hr,
                unit_price: dec("1200.00"),
                line_total: Decimal::ZERO,
                commodity_code: Some("73152100".into()),
                tax_category: "02".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: dec("0.10"),
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("OC-GPN-2026-501".into()),
        reference_so: Some(so_mx_dom.id.clone()),
        wbs_id: None,
        partner_company: None,
    };
    mx_pack.calculate_tax(&mut mx_domestic_invoice)?;
    ensure!(mx_domestic_invoice.tax_total > Decimal::ZERO && mx_domestic_invoice.withholding_total > Decimal::ZERO);
    finance.post_ar_invoice(&store, &actor, &mx_domestic_invoice, Currency::MXN, None)?;
    finance.post_ar_receipt(
        &store,
        &actor,
        &ArReceiptRequest {
            receipt_id: "RCPT-MX-0001".into(),
            company: CompanyCode::from("MX01"),
            invoice_id: mx_domestic_invoice.invoice_id.clone(),
            receipt_date: d(fy, 5, 27),
            amount: mx_domestic_invoice.grand_total,
            currency: Currency::MXN,
            fx_rate_to_functional: Decimal::ONE,
            cash_account: None,
            reference: "SPEI Gruas Portuarias del Noreste".into(),
        },
    )?;
    so_mx_dom.status = bomcad_sales::SalesOrderStatus::Invoiced;
    all_sos.push(so_mx_dom);

    // MX01 -> US Export Customer Sale (Exportacion="02", 0% IVA, USD -> SAT CFDI 4.0!)
    let cust_mx_exp = sales_catalog.customers.get(&CustomerId::from("CUST-MX-EXPORT-US")).unwrap().clone();
    let usd_mxn_m5 = fx_table.rate(Currency::USD, Currency::MXN, d(fy, 5, 22))?;
    let mut so_mx_exp = SalesOrder::create(
        "SO-MX-2026-002",
        CompanyCode::from("MX01"),
        PlantId::from("MX-01"),
        cust_mx_exp.id.clone(),
        None,
        Some("PO-GULF-2026-07".into()),
        Currency::USD,
        Currency::MXN,
        usd_mxn_m5,
        d(fy, 5, 21),
        d(fy, 5, 28),
        vec![bomcad_sales::SalesOrderLine {
            line_no: 1,
            part_id: PartId::from("VT-FESTOON-TROLLEY"),
            description: "Heavy Port-Crane Festoon Trolley Assembly (Export)".into(),
            ordered_qty: dec("6"),
            allocated_qty: dec("6"),
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: dec("1150.00"),
            discount_pct: Decimal::ZERO,
            net_unit_price: dec("1150.00"),
            line_total: dec("6900.00"),
            commodity_code: Some("26121600".into()),
            wbs_id: None,
            source_plant: Some(PlantId::from("MX-01")),
            fulfillment_path: None,
            promised_date: Some(d(fy, 5, 26)),
        }],
        None,
        &actor,
        &store,
        WRITER,
    )?;
    ship_sales_order(
        &mut so_mx_exp,
        ShipmentRequest {
            shipment_id: "SHP-MX-2026-002".into(),
            ship_date: d(fy, 5, 22),
            ship_from_plant: Some(PlantId::from("MX-01")),
            carrier: "Laredo Cross-Border Logistics".into(),
            tracking_no: Some("LCB-2026-007".into()),
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("6"),
                storage_location: StorageLocation::from("FG01"),
                source_bucket: Some(StockBucket::Unrestricted),
                lot_id: None,
                serial_nos: Vec::new(),
                consume_reservation: false,
            }],
        },
        &policy,
        &actor,
        &store,
        WRITER,
    )?;
    let mut mx_export_us_invoice = TaxInvoice {
        invoice_id: "MX-EXP-US-2026-0007".into(),
        company: CompanyCode::from("MX01"),
        series: "EX".into(),
        folio: "7".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(fy, 5, 22).and_time(NaiveTime::from_hms_opt(15, 0, 0).unwrap()).and_utc(),
        due_date: d(fy, 6, 21),
        currency: Currency::USD,
        fx_rate_to_functional: usd_mxn_m5,
        seller: mx_seller_tax_info(),
        buyer: cust_mx_exp.tax_info.clone(),
        payment_terms: "Export Net 30 USD Wire".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("S01".into()),
        export_code: Some("02".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::from("VT-FESTOON-TROLLEY"),
            description: "Carro portacable festoon industrial exportacion definitiva".into(),
            quantity: dec("6"),
            unit: Unit::Ea,
            unit_price: dec("1150.00"),
            line_total: Decimal::ZERO,
            commodity_code: Some("26121600".into()),
            tax_category: "02".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: Decimal::ZERO,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: Decimal::ZERO,
        reference_po: Some("PO-GULF-2026-07".into()),
        reference_so: Some(so_mx_exp.id.clone()),
        wbs_id: None,
        partner_company: None,
    };
    mx_pack.calculate_tax(&mut mx_export_us_invoice)?;
    ensure!(mx_export_us_invoice.tax_total.is_zero());
    finance.post_ar_invoice(&store, &actor, &mx_export_us_invoice, Currency::MXN, None)?;
    so_mx_exp.status = bomcad_sales::SalesOrderStatus::Invoiced;
    all_sos.push(so_mx_exp);

    run_month_end_close(&finance, &store, &actor, &fx_table, fy, 5)?;

    // =========================================================================
    // MONTH 6 (June 2026): Collect MX Export USD AR (Realized FX!), IC DE01->MX01,
    // Complete ETO Fab WO + Milestone #2, Field 3D-Pick Spare Order (12-yr asset),
    // CPQ Heavy ATEX Reel #2 -> US Manufacturing-Exempt Sale (Form 13, 0% tax)
    // =========================================================================
    let usd_mxn_m6 = fx_table.rate(Currency::USD, Currency::MXN, d(fy, 6, 12))?;
    finance.post_ar_receipt(
        &store,
        &actor,
        &ArReceiptRequest {
            receipt_id: "RCPT-MX-EXP-0007".into(),
            company: CompanyCode::from("MX01"),
            invoice_id: mx_export_us_invoice.invoice_id.clone(),
            receipt_date: d(fy, 6, 12),
            amount: mx_export_us_invoice.grand_total,
            currency: Currency::USD,
            fx_rate_to_functional: usd_mxn_m6,
            cash_account: None,
            reference: "USD wire Gulf Coast Crane".into(),
        },
    )?;

    execute_physical_intercompany_sto(
        &store, &finance, &actor, &policy,
        "STO-DE-MX-01",
        "DE01", "DE-01", "FG01",
        "MX01", "MX-01", "RAW1",
        "VT-CR-4P-400A", dec("4"), Unit::Ea,
        dec("580.00"), Currency::EUR, None,
        d(fy, 6, 4), d(fy, 6, 15),
    )?;
    post_matched_intercompany_pair(
        &finance, &store, &actor, &fx_table,
        "DE-MX-Q2",
        "DE01", Currency::EUR, de_seller_tax_info(),
        "MX01", Currency::MXN, mx_seller_tax_info(),
        "VT-CR-4P-400A",
        "Intercompany Conductor Rail Engineering & Supply DE->MX Q2",
        dec("12500.00"),
        d(fy, 6, 16),
        Some(d(fy, 6, 25)),
    )?;

    // Complete ETO Fabrication WO + update WBS progress + bill Milestone #2 ($194,000 DirectRevenue)!
    ops.confirm_operation(
        &store,
        &actor,
        &wo_eto.id,
        OperationConfirmationInput {
            seq: 10,
            actual_setup_minutes: dec("60"),
            actual_run_minutes: dec("260"),
            actual_labor_minutes: dec("320"),
            actual_machine_minutes: dec("260"),
            good_qty: Decimal::ONE,
            scrap_qty: Decimal::ZERO,
            scrap_reason: None,
            confirmed_at: d(fy, 6, 10),
        },
    )?;
    wo_eto = ops
        .confirm_operation(
            &store,
            &actor,
            &wo_eto.id,
            OperationConfirmationInput {
                seq: 20,
                actual_setup_minutes: dec("45"),
                actual_run_minutes: dec("130"),
                actual_labor_minutes: dec("175"),
                actual_machine_minutes: dec("130"),
                good_qty: Decimal::ONE,
                scrap_qty: Decimal::ZERO,
                scrap_reason: None,
                confirmed_at: d(fy, 6, 15),
            },
        )?
        .order;
    post_wo_conversion_absorption(&finance, &store, &actor, &wo_eto, d(fy, 6, 15), Currency::USD, "ETO")?;
    let eto_fg_cost = round2(wo_eto.wip_material_cost);
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::goods_receipt_from_order(
            "US01", "US-01", "FG01", "VT-PORT-CRANE-SYS",
            Qty::new(Decimal::ONE, Unit::Ea), eto_fg_cost, d(fy, 6, 16), "WO-ETO-CRANE-01",
        )
        .with_wbs("WBS-CRANE-2026.30"),
    )?;
    ops.complete_order(
        &store,
        &actor,
        &wo_eto.id,
        CompleteOrderInput {
            good_qty: Decimal::ONE,
            completion_date: d(fy, 6, 16),
            backflush_remaining: false,
        },
    )?;
    wo_eto = ops.close_order(&store, &actor, &wo_eto.id, d(fy, 6, 17))?.order;
    all_wos.push(wo_eto);

    eto_project.update_wbs_progress(&WbsId::from("WBS-CRANE-2026.10"), dec("100"), WbsStatus::Completed, d(fy, 6, 18), &actor, &store, WRITER)?;
    eto_project.update_wbs_progress(&WbsId::from("WBS-CRANE-2026.20"), dec("100"), WbsStatus::Completed, d(fy, 6, 18), &actor, &store, WRITER)?;
    eto_project.update_wbs_progress(&WbsId::from("WBS-CRANE-2026.30"), dec("100"), WbsStatus::Completed, d(fy, 6, 18), &actor, &store, WRITER)?;
    eto_project.record_actual_cost(&WbsId::from("WBS-CRANE-2026.10"), dec("62000.00"), "ENG-HOURS-H1", d(fy, 6, 18), &actor, &store, WRITER)?;
    eto_project.record_actual_cost(&WbsId::from("WBS-CRANE-2026.30"), dec("104000.00"), "FAB-COST-H1", d(fy, 6, 18), &actor, &store, WRITER)?;

    let ms2 = bill_milestone(
        &mut eto_project,
        MilestoneBillingInput {
            milestone_id: "MS-02-FAB".into(),
            invoice_id: "INV-ETO-2026-MS2".into(),
            series: "ETO".into(),
            folio: "002".into(),
            billing_date: d(fy, 6, 20),
            due_date: d(fy, 7, 20),
            seller: us_seller_tax_info(),
            buyer: tacoma_buyer.clone(),
            payment_terms: "Net 30".into(),
            payment_method: "WIRE".into(),
            payment_form: "03".into(),
            buyer_reference: Some("PORT-TACOMA-PO-2026".into()),
            commodity_code: None,
            tax_category: "EXEMPT".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            deferred_release_amount: None,
        },
        &finance,
        &actor,
        &store,
        WRITER,
    )?;
    finance.post_ar_receipt(
        &store,
        &actor,
        &ArReceiptRequest {
            receipt_id: "RCPT-ETO-MS2".into(),
            company: CompanyCode::from("US01"),
            invoice_id: ms2.invoice.invoice_id.clone(),
            receipt_date: d(fy, 6, 27),
            amount: dec("194000.00"),
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            cash_account: None,
            reference: "Port of Tacoma MS2 Fabrication".into(),
        },
    )?;

    // As-Built 3D Field Digital Twin Pick on 12-year-old `VT-MCR-2014-0042`!
    let pick_res = resolve_spare_from_3d_pick(
        &mut field_asset,
        "slip_ring_brush_block",
        &supersessions,
        &spare_catalog,
        d(fy, 6, 18),
        &actor,
        &store,
        WRITER,
    )?;
    ensure!(
        pick_res.supersession_chain.len() == 3
            && pick_res.resolved_part.as_str() == "VT-BRUSH-V4"
            && !pick_res.required_adapter_kits.is_empty(),
        "3D pick on 12-year-old asset MUST traverse 3 ECO hops + attach adapter kit"
    );
    let field_pick_summary = FieldPickSummary {
        asset_serial_no: field_asset.serial_no.to_string(),
        picked_solid: pick_res.picked_input.clone(),
        original_part_id: pick_res.as_built_part.to_string(),
        resolved_part_id: pick_res.resolved_part.to_string(),
        supersession_hops: pick_res.supersession_chain.len(),
        adapter_kits: pick_res
            .required_adapter_kits
            .iter()
            .map(|k| k.resolved_kit_part.to_string())
            .collect(),
        quote_id: pick_res.quote.quote_id.clone(),
        quote_total: pick_res.quote.subtotal,
    };
    let spare_je = pick_res.quote.build_revenue_journal_entry(
        "JE-SPARE-2026-001",
        d(fy, 6, 19),
        Decimal::ZERO,
        Currency::USD,
        Decimal::ONE,
        &actor.id,
    )?;
    finance.post_journal(&store, &actor, spare_je)?;
    finance.post_journal(
        &store,
        &actor,
        JournalEntry {
            id: "JE-SPARE-RCPT-001".into(),
            company: CompanyCode::from("US01"),
            posting_date: d(fy, 6, 25),
            document_date: d(fy, 6, 25),
            period: FiscalPeriod::new(fy, 6)?,
            reference: pick_res.quote.quote_id.clone(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(accounts::CASH, pick_res.quote.subtotal.amount, Currency::USD, "Spare parts ACH receipt"),
                JournalLine::credit(accounts::ACCOUNTS_RECEIVABLE, pick_res.quote.subtotal.amount, Currency::USD, "Clear spare parts AR"),
            ],
            posted_by: actor.id.clone(),
        },
    )?;
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::sales_delivery(
            "US01", "US-01", "RAW1", "VT-BRUSH-V4",
            Qty::new(dec("8"), Unit::Ea), d(fy, 6, 19), "SHP-SPARE-BRUSH",
        ),
    )?;
    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::sales_delivery(
            "US01", "US-01", "RAW1", "VT-ADAPT-KIT-MCR4",
            Qty::new(Decimal::ONE, Unit::Ea), d(fy, 6, 19), "SHP-SPARE-ADAPT",
        ),
    )?;

    // CPQ Verified Heavy ATEX Reel #2 -> SO-US-2026-002 (Heartland Crane Form 13 Manufacturing-Exempt -> 0% tax!)
    let cust_us_exempt = sales_catalog.customers.get(&CustomerId::from("CUST-US-HEARTLAND-EX")).unwrap().clone();
    let atp_net_m6 = build_live_atp_network(&store, &transfer_lanes)?;
    let mut q_us_2 = SalesQuote::configure(
        "QT-US-2026-002",
        &cust_us_exempt,
        &pl_us,
        d(fy, 6, 14),
        d(fy, 7, 14),
        d(fy, 6, 22),
        &[QuoteLineRequest { line_no: 1, part_id: PartId::from("VT-MCR-800-ATEX"), quantity: dec("2"), wbs_id: None }],
        Some(&fx_table),
        Some(&atp_net_m6),
        &actor,
        &store,
        WRITER,
    )?;
    let mut so_us_2 = SalesOrder::from_quote(
        "SO-US-2026-002",
        &mut q_us_2,
        Some("PO-HEARTLAND-992".into()),
        Currency::USD,
        Decimal::ONE,
        d(fy, 6, 15),
        d(fy, 6, 22),
        None,
        &actor,
        &store,
        WRITER,
    )?;
    ship_sales_order(
        &mut so_us_2,
        ShipmentRequest {
            shipment_id: "SHP-US-2026-002".into(),
            ship_date: d(fy, 6, 20),
            ship_from_plant: Some(PlantId::from("US-01")),
            carrier: "Omaha Heavy Haul".into(),
            tracking_no: Some("OHH-2026-992".into()),
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("2"),
                storage_location: StorageLocation::from("FG01"),
                source_bucket: Some(StockBucket::Unrestricted),
                lot_id: None,
                serial_nos: vec![
                    SerialNo::from("VT-MCR-800-2026-0001"),
                    SerialNo::from("VT-MCR-800-2026-0002"),
                ],
                consume_reservation: false,
            }],
        },
        &policy,
        &actor,
        &store,
        WRITER,
    )?;
    let inv_us_2_out = invoice_sales_order(
        &mut so_us_2,
        &cust_us_exempt,
        SalesInvoiceRequest {
            invoice_id: "US-INV-2026-0002".into(),
            series: "US".into(),
            folio: "0002".into(),
            invoice_date: d(fy, 6, 21),
            seller: us_seller_tax_info(),
            tax_category: Some("TAXABLE".into()),
            fallback_tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            export_code: None,
            revenue_account: None,
            shipped_only: true,
        },
        Some(&us_tax_pack),
        Some(&finance),
        &actor,
        &store,
        WRITER,
    )?;
    let us_exempt_invoice = inv_us_2_out.invoice.clone();
    ensure!(us_exempt_invoice.tax_total.is_zero(), "Form 13 manufacturing-exempt sale must have $0.00 tax");
    finance.post_ar_receipt(
        &store,
        &actor,
        &ArReceiptRequest {
            receipt_id: "RCPT-US-0002".into(),
            company: CompanyCode::from("US01"),
            invoice_id: us_exempt_invoice.invoice_id.clone(),
            receipt_date: d(fy, 6, 28),
            amount: us_exempt_invoice.grand_total,
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            cash_account: None,
            reference: "ACH Heartland Crane".into(),
        },
    )?;
    all_sos.push(so_us_2);

    run_month_end_close(&finance, &store, &actor, &fx_table, fy, 6)?;

    // =========================================================================
    // MONTHS 7..=11 (July - November 2026): Multi-Plant Cross-Plant ATP Proof,
    // Q3/Q4 Manufacturing, Domestic/Export Sales, ETO FAT Progress & Closes
    // =========================================================================
    let mut us_invoices_for_return = vec![us_taxable_invoice, us_exempt_invoice];

    for month in 7..=11u32 {
        if month == 7 {
            let atp_net = build_live_atp_network(&store, &transfer_lanes)?;
            let promise = evaluate_atp_ctp(
                &atp_net,
                &AtpQuery {
                    request_id: "ATP-MX-CROSS-01".into(),
                    part_id: PartId::from("VT-MCR-600-ATEX"),
                    requesting_company: CompanyCode::from("MX01"),
                    requesting_plant: PlantId::from("MX-01"),
                    qty: dec("2"),
                    request_date: d(fy, 7, 10),
                    requested_delivery_date: d(fy, 7, 25),
                    allow_split: true,
                    allow_ctp: true,
                },
            )?;
            ensure!(
                promise.shortage_qty.is_zero(),
                "US-01 surplus reels MUST satisfy MX-01 cross-plant ATP"
            );
        }

        if month == 8 {
            run_full_work_order(
                &mut ops, &store, &finance, &actor, &policy, &mut all_wos,
                "WO-US-2026-003", "US01", "US-01", "VT-MCR-600-ATEX", "RTG-US-MCR600",
                dec("4"), dec("0"), Currency::USD, d(fy, 8, 5), d(fy, 8, 15), None,
                &[
                    ("VT-MOTOR-IEC100", "RAW1", dec("4"), Unit::Ea, dec("1166.40"), Some("LOT-M100-01")),
                    ("VT-DRUM-600", "RAW1", dec("4"), Unit::Ea, dec("490.00"), Some("LOT-DRUM600-01")),
                    ("VT-SLIPRING-8P", "RAW1", dec("4"), Unit::Ea, dec("880.00"), None),
                    ("VT-CABLE-400V", "RAW1", dec("240"), Unit::M, dec("19.50"), None),
                ],
                "FG01", dec("3800.00"),
                Some(&[
                    "VT-MCR-2026-0009",
                    "VT-MCR-2026-0010",
                    "VT-MCR-2026-0011",
                    "VT-MCR-2026-0012",
                ]),
            )?;

            let mut so_us_q3 = SalesOrder::create(
                "SO-US-2026-003",
                CompanyCode::from("US01"),
                PlantId::from("US-01"),
                cust_us_tax.id.clone(),
                None,
                Some("PO-MIDWEST-Q3".into()),
                Currency::USD,
                Currency::USD,
                Decimal::ONE,
                d(fy, 8, 16),
                d(fy, 8, 24),
                vec![bomcad_sales::SalesOrderLine {
                    line_no: 1,
                    part_id: PartId::from("VT-MCR-600-ATEX"),
                    description: "VoltTrack ATEX Motorized Cable Reel 600mm".into(),
                    ordered_qty: dec("4"),
                    allocated_qty: dec("4"),
                    shipped_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: Unit::Ea,
                    list_unit_price: dec("9850.00"),
                    discount_pct: dec("5.00"),
                    net_unit_price: dec("9357.50"),
                    line_total: dec("37430.00"),
                    commodity_code: Some("26121600".into()),
                    wbs_id: None,
                    source_plant: Some(PlantId::from("US-01")),
                    fulfillment_path: None,
                    promised_date: Some(d(fy, 8, 24)),
                }],
                None,
                &actor,
                &store,
                WRITER,
            )?;
            ship_sales_order(
                &mut so_us_q3,
                ShipmentRequest {
                    shipment_id: "SHP-US-2026-003".into(),
                    ship_date: d(fy, 8, 20),
                    ship_from_plant: Some(PlantId::from("US-01")),
                    carrier: "Midwest Freight Flatbed".into(),
                    tracking_no: Some("MWF-2026-Q3".into()),
                    lines: vec![ShipmentLineInput {
                        so_line_no: 1,
                        quantity: dec("4"),
                        storage_location: StorageLocation::from("FG01"),
                        source_bucket: Some(StockBucket::Unrestricted),
                        lot_id: None,
                        serial_nos: vec![
                            SerialNo::from("VT-MCR-2026-0004"),
                            SerialNo::from("VT-MCR-2026-0005"),
                            SerialNo::from("VT-MCR-2026-0006"),
                            SerialNo::from("VT-MCR-2026-0007"),
                        ],
                        consume_reservation: false,
                    }],
                },
                &policy,
                &actor,
                &store,
                WRITER,
            )?;
            let inv_q3 = invoice_sales_order(
                &mut so_us_q3,
                &cust_us_tax,
                SalesInvoiceRequest {
                    invoice_id: "US-INV-2026-0003".into(),
                    series: "US".into(),
                    folio: "0003".into(),
                    invoice_date: d(fy, 8, 21),
                    seller: us_seller_tax_info(),
                    tax_category: Some("TAXABLE".into()),
                    fallback_tax_rate: Decimal::ZERO,
                    fx_rate_to_functional: None,
                    export_code: None,
                    revenue_account: None,
                    shipped_only: true,
                },
                Some(&us_tax_pack),
                Some(&finance),
                &actor,
                &store,
                WRITER,
            )?;
            us_invoices_for_return.push(inv_q3.invoice.clone());
            finance.post_ar_receipt(
                &store,
                &actor,
                &ArReceiptRequest {
                    receipt_id: "RCPT-US-0003".into(),
                    company: CompanyCode::from("US01"),
                    invoice_id: inv_q3.invoice.invoice_id.clone(),
                    receipt_date: d(fy, 8, 27),
                    amount: inv_q3.invoice.grand_total,
                    currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    cash_account: None,
                    reference: "ACH Midwest Q3".into(),
                },
            )?;
            all_sos.push(so_us_q3);
        }

        if month == 9 {
            eto_project.update_wbs_progress(&WbsId::from("WBS-CRANE-2026.40"), dec("100"), WbsStatus::Completed, d(fy, 9, 20), &actor, &store, WRITER)?;
            eto_project.record_actual_cost(&WbsId::from("WBS-CRANE-2026.40"), dec("31500.00"), "FAT-TEST-COSTS", d(fy, 9, 20), &actor, &store, WRITER)?;

            let mut so_de_q3 = SalesOrder::create(
                "SO-DE-2026-003",
                CompanyCode::from("DE01"),
                PlantId::from("DE-01"),
                cust_de.id.clone(),
                None,
                Some("BEST-2026-Q3".into()),
                Currency::EUR,
                Currency::EUR,
                Decimal::ONE,
                d(fy, 9, 10),
                d(fy, 9, 20),
                vec![bomcad_sales::SalesOrderLine {
                    line_no: 1,
                    part_id: PartId::from("VT-CR-4P-400A"),
                    description: "4-Pole 400A Enclosed Copper Conductor Rail Assembly".into(),
                    ordered_qty: dec("12"),
                    allocated_qty: dec("12"),
                    shipped_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit: Unit::Ea,
                    list_unit_price: dec("1550.00"),
                    discount_pct: Decimal::ZERO,
                    net_unit_price: dec("1550.00"),
                    line_total: dec("18600.00"),
                    commodity_code: Some("26121600".into()),
                    wbs_id: None,
                    source_plant: Some(PlantId::from("DE-01")),
                    fulfillment_path: None,
                    promised_date: Some(d(fy, 9, 20)),
                }],
                None,
                &actor,
                &store,
                WRITER,
            )?;
            ship_sales_order(
                &mut so_de_q3,
                ShipmentRequest {
                    shipment_id: "SHP-DE-2026-003".into(),
                    ship_date: d(fy, 9, 16),
                    ship_from_plant: Some(PlantId::from("DE-01")),
                    carrier: "DHL Freight DE".into(),
                    tracking_no: Some("DHL-DE-Q3".into()),
                    lines: vec![ShipmentLineInput {
                        so_line_no: 1,
                        quantity: dec("12"),
                        storage_location: StorageLocation::from("FG01"),
                        source_bucket: Some(StockBucket::Unrestricted),
                        lot_id: None,
                        serial_nos: Vec::new(),
                        consume_reservation: false,
                    }],
                },
                &policy,
                &actor,
                &store,
                WRITER,
            )?;
            let inv_de_q3 = invoice_sales_order(
                &mut so_de_q3,
                &cust_de,
                SalesInvoiceRequest {
                    invoice_id: "DE-2026-000201".into(),
                    series: "RE".into(),
                    folio: "000201".into(),
                    invoice_date: d(fy, 9, 17),
                    seller: de_seller_tax_info(),
                    tax_category: Some("S".into()),
                    fallback_tax_rate: Decimal::ZERO,
                    fx_rate_to_functional: None,
                    export_code: None,
                    revenue_account: None,
                    shipped_only: true,
                },
                Some(&de_pack),
                Some(&finance),
                &actor,
                &store,
                WRITER,
            )?;
            finance.post_ar_receipt(
                &store,
                &actor,
                &ArReceiptRequest {
                    receipt_id: "RCPT-DE-000201".into(),
                    company: CompanyCode::from("DE01"),
                    invoice_id: inv_de_q3.invoice.invoice_id.clone(),
                    receipt_date: d(fy, 9, 26),
                    amount: inv_de_q3.invoice.grand_total,
                    currency: Currency::EUR,
                    fx_rate_to_functional: Decimal::ONE,
                    cash_account: None,
                    reference: "SEPA Stuttgart Q3".into(),
                },
            )?;
            all_sos.push(so_de_q3);
        }

        if month == 10 {
            run_full_work_order(
                &mut ops, &store, &finance, &actor, &policy, &mut all_wos,
                "WO-MX-2026-002", "MX01", "MX-01", "VT-FESTOON-TROLLEY", "RTG-MX-TROLLEY",
                dec("15"), dec("0"), Currency::MXN, d(fy, 10, 6), d(fy, 10, 16), None,
                &[
                    ("VT-CABLE-400V", "RAW1", dec("180"), Unit::M, dec("310.00"), None),
                    ("VT-CU-BUSBAR", "RAW1", dec("15"), Unit::M, dec("720.00"), None),
                ],
                "FG01", dec("4600.00"), None,
            )?;
        }

        if month == 11 {
            post_matched_intercompany_pair(
                &finance, &store, &actor, &fx_table,
                "DE-US-Q4-ENG",
                "DE01", Currency::EUR, de_seller_tax_info(),
                "US01", Currency::USD, us_seller_tax_info(),
                "VT-SLIPRING-8P",
                "Intercompany Q4 ATEX Certification & Engineering Support",
                dec("15000.00"),
                d(fy, 11, 10),
                Some(d(fy, 11, 22)),
            )?;
        }

        run_month_end_close(&finance, &store, &actor, &fx_table, fy, month)?;
    }

    // =========================================================================
    // MONTH 12 (December 2026): ETO Milestone #3 Commissioning + Deferred Rev
    // Release, Year-End Open Matched Intercompany AR/AP Pairs (all 3 lanes!),
    // Final Period Close (2026-12), Consolidation, MRP, Compliance & SAP Audit
    // =========================================================================
    eto_project.update_wbs_progress(&WbsId::from("WBS-CRANE-2026"), dec("100"), WbsStatus::Completed, d(fy, 12, 8), &actor, &store, WRITER)?;
    eto_project.update_wbs_progress(&WbsId::from("WBS-CRANE-2026.50"), dec("100"), WbsStatus::Completed, d(fy, 12, 8), &actor, &store, WRITER)?;
    eto_project.record_actual_cost(&WbsId::from("WBS-CRANE-2026.50"), dec("37500.00"), "COMMISSIONING-SITE", d(fy, 12, 8), &actor, &store, WRITER)?;

    LedgerService::post_movement(
        &store,
        &actor,
        &policy,
        MovementRequest::sales_delivery(
            "US01", "US-01", "FG01", "VT-PORT-CRANE-SYS",
            Qty::new(Decimal::ONE, Unit::Ea), d(fy, 12, 9), "SHP-ETO-CRANE-2026",
        )
        .with_wbs("WBS-CRANE-2026.50"),
    )?;

    let ms3 = bill_milestone(
        &mut eto_project,
        MilestoneBillingInput {
            milestone_id: "MS-03-COMM".into(),
            invoice_id: "INV-ETO-2026-MS3".into(),
            series: "ETO".into(),
            folio: "003".into(),
            billing_date: d(fy, 12, 10),
            due_date: d(fy, 12, 30),
            seller: us_seller_tax_info(),
            buyer: tacoma_buyer,
            payment_terms: "Net 20".into(),
            payment_method: "WIRE".into(),
            payment_form: "03".into(),
            buyer_reference: Some("PORT-TACOMA-PO-2026".into()),
            commodity_code: None,
            tax_category: "EXEMPT".into(),
            tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            deferred_release_amount: Some(dec("145500.00")),
        },
        &finance,
        &actor,
        &store,
        WRITER,
    )?;
    finance.post_ar_receipt(
        &store,
        &actor,
        &ArReceiptRequest {
            receipt_id: "RCPT-ETO-MS3".into(),
            company: CompanyCode::from("US01"),
            invoice_id: ms3.invoice.invoice_id.clone(),
            receipt_date: d(fy, 12, 22),
            amount: dec("145500.00"),
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            cash_account: None,
            reference: "Port of Tacoma Final Commissioning".into(),
        },
    )?;

    let eto_evm = earned_value(&eto_project, d(fy, 12, 31));
    ensure!(
        eto_evm.cpi.is_some_and(|v| v > Decimal::ZERO)
            && eto_evm.spi.is_some_and(|v| v > Decimal::ZERO)
            && eto_evm.eac > Decimal::ZERO,
        "ETO ANSI/EIA-748 EVM metrics must be positive"
    );

    // Year-End Open Matched Intercompany Invoices across ALL 3 entity pairs (left open at Dec 31!)
    post_matched_intercompany_pair(
        &finance, &store, &actor, &fx_table,
        "DE-US-YE",
        "DE01", Currency::EUR, de_seller_tax_info(),
        "US01", Currency::USD, us_seller_tax_info(),
        "VT-SLIPRING-8P",
        "Year-End Intercompany Master Engineering & Slip-Ring Supply DE->US",
        dec("24000.00"),
        d(fy, 12, 20),
        None,
    )?;
    post_matched_intercompany_pair(
        &finance, &store, &actor, &fx_table,
        "US-MX-YE",
        "US01", Currency::USD, us_seller_tax_info(),
        "MX01", Currency::MXN, mx_seller_tax_info(),
        "VT-MOTOR-IEC100",
        "Year-End Intercompany Drive Kit Allocation US->MX",
        dec("16000.00"),
        d(fy, 12, 20),
        None,
    )?;
    post_matched_intercompany_pair(
        &finance, &store, &actor, &fx_table,
        "DE-MX-YE",
        "DE01", Currency::EUR, de_seller_tax_info(),
        "MX01", Currency::MXN, mx_seller_tax_info(),
        "VT-CR-4P-400A",
        "Year-End Intercompany Conductor Rail Licensing DE->MX",
        dec("10000.00"),
        d(fy, 12, 20),
        None,
    )?;

    run_month_end_close(&finance, &store, &actor, &fx_table, fy, 12)?;

    // =========================================================================
    // PHASE 3: Hard Accounting, Subledger & Multi-Currency Group Consolidation Invariants
    // =========================================================================
    let fy_start = d(fy, 1, 1);
    let fy_end = d(fy, 12, 31);
    let mut entity_summaries = Vec::new();

    for (co_code, ccy) in [
        ("US01", Currency::USD),
        ("DE01", Currency::EUR),
        ("MX01", Currency::MXN),
    ] {
        let co = CompanyCode::from(co_code);
        let tb = finance.trial_balance(&store, &co, fy_end)?;
        ensure!(
            tb.is_balanced && tb.total_debits == tb.total_credits,
            "{co_code} Trial Balance out of balance: DR={} CR={}",
            tb.total_debits,
            tb.total_credits
        );

        let bs = finance.balance_sheet(&store, &co, fy_end)?;
        ensure!(
            bs.is_balanced && bs.total_assets == bs.total_liabilities + bs.total_equity,
            "{co_code} Balance Sheet out of balance: A={} L={} E={}",
            bs.total_assets,
            bs.total_liabilities,
            bs.total_equity
        );

        let is = finance.income_statement(&store, &co, fy_start, fy_end)?;
        let cf = finance.cash_flow_statement(&store, &co, fy_start, fy_end)?;
        ensure!(cf.reconciles_to_gl, "{co_code} Cash Flow statement did not reconcile to GL Cash 1100");

        let ledger = StockLedger::project(&store, &co)?;
        let rec = ledger.reconcile();
        ensure!(
            rec.is_reconciled && rec.difference.is_zero(),
            "{co_code} StockLedger subledger ({}) != GL inventory ({}) — diff={}",
            rec.subledger_total_value,
            rec.gl_inventory_total,
            rec.difference
        );

        entity_summaries.push(EntityCloseSummary {
            company: co,
            functional_currency: ccy,
            trial_balance_debits: tb.total_debits,
            trial_balance_credits: tb.total_credits,
            trial_balance_balanced: tb.is_balanced,
            total_assets: bs.total_assets,
            total_liabilities: bs.total_liabilities,
            total_equity: bs.total_equity,
            balance_sheet_balanced: bs.is_balanced,
            net_income: is.net_income,
            stock_subledger_value: rec.subledger_total_value,
            stock_gl_value: rec.gl_inventory_total,
            stock_reconciled: rec.is_reconciled,
            cash_flow_reconciles_to_gl: cf.reconciles_to_gl,
            closed_periods: 12,
        });
    }

    let consolidation_report = finance.consolidate_group(
        &store,
        &[
            CompanyCode::from("US01"),
            CompanyCode::from("DE01"),
            CompanyCode::from("MX01"),
        ],
        Currency::USD,
        &fx_table,
        fy_start,
        fy_end,
    )?;
    ensure!(
        consolidation_report.balance_sheet.is_balanced
            && consolidation_report.balance_sheet.balance_difference.is_zero(),
        "Consolidated Group Balance Sheet out of balance: diff={}",
        consolidation_report.balance_sheet.balance_difference
    );
    ensure!(
        !consolidation_report.eliminations.is_empty()
            && consolidation_report.balance_sheet.intercompany_arap_eliminated > Decimal::ZERO
            && consolidation_report.income_statement.intercompany_revenue_eliminated > Decimal::ZERO,
        "Expected matched ArAp & RevenueCogs intercompany eliminations in consolidation"
    );

    // =========================================================================
    // PHASE 4: Build Live MrpInput (verified with live `run_mrp` for MD04 & What-If!)
    // =========================================================================
    let mrp_input = build_live_mrp_input(&store, fy)?;
    let mrp_output = run_mrp(&mrp_input).context("run live MRP check on generated MrpInput")?;
    ensure!(
        !mrp_output.planned_orders.is_empty(),
        "MRP run on VoltTrack workspace must produce planned orders for live MD04"
    );

    // =========================================================================
    // PHASE 5: 7-Country Statutory Compliance Artifacts (17/17 Real Validators)
    // =========================================================================
    let us_inv_001_for_wire = us_invoices_for_return
        .first()
        .cloned()
        .context("missing US-INV-2026-0001 for EDI X12 810")?;
    let de_dom_inv_for_wire = de_domestic_invoice.clone();
    let compliance_bundle = generate_and_validate_compliance_bundle(
        out_dir,
        &store,
        &FiscalYearComplianceInput {
            us_invoices: us_invoices_for_return,
            de_domestic_invoice,
            de_eu_fr_invoice,
            de_export_us_invoice: de_export_us_for_comp,
            mx_domestic_invoice,
            mx_export_us_invoice,
            fiscal_year: fy,
        },
    )?;
    let compliance_records = compliance_bundle.records;

    // =========================================================================
    // PHASE 6: SAP S/4HANA + SAP Business One Federation & 6-Category Shadow Audit
    // =========================================================================
    let sap_audit = generate_sap_federation_and_audit(out_dir, &fx_table)?;

    // =========================================================================
    // PHASE 6B: Wave 5 & Wave 6 Expansion — WMS, 3D MES, Plant Maintenance,
    //           Enterprise Wire (EDI X12 + SAP IDocs) & 6 Real Printable PDFs
    // =========================================================================
    let work_centers_vec: Vec<WorkCenter> = ops.work_centers().values().cloned().collect();
    let routings_vec: Vec<Routing> = ops.routings().values().cloned().collect();
    let po_us_001 = all_pos
        .iter()
        .find(|p| p.id == "PO-US-2026-001")
        .context("missing PO-US-2026-001 for docs & wire generation")?;
    let wo_us_001 = all_wos
        .iter()
        .find(|w| w.id.as_str() == "WO-US-2026-001")
        .context("missing WO-US-2026-001 for traveler PDF")?;
    let rtg_us_mcr600 = routings_vec
        .iter()
        .find(|r| r.id == RoutingId::new("RTG-US-MCR600"))
        .context("missing RTG-US-MCR600 for traveler PDF")?;

    let phase2_core = populate_wms_mes_pm_and_wire(
        out_dir,
        &store,
        &actor,
        &Phase2GenerationInput {
            fiscal_year: fy,
            po_us_001,
            us_invoice_001: &us_inv_001_for_wire,
            de_domestic_invoice: &de_dom_inv_for_wire,
            work_orders: &all_wos,
            routings: &routings_vec,
            vt_valid_quote: &cad.vt_valid_quote,
            conductor_rail_scene: &cad.conductor_rail_scene,
            festoon_trolley_scene: &cad.festoon_trolley_scene,
        },
    )?;

    let generated_pdfs = generate_and_verify_pdf_docs(
        out_dir,
        &store,
        &mut quality,
        &actor,
        &DocsGenerationInput {
            fiscal_year: fy,
            po_us_001,
            wo_us_001,
            rtg_us_mcr600,
            work_centers: &work_centers_vec,
            vt_valid_quote: &cad.vt_valid_quote,
            fx_table: &fx_table,
            fr_facturx_invoice: &compliance_bundle.fr_facturx_invoice,
            fr_facturx_xml: &compliance_bundle.fr_facturx_xml,
            fr_seller_config: &compliance_bundle.fr_seller_config,
            wms_sscc18: &phase2_core.primary_sscc18,
        },
    )?;

    let phase2_snapshot = Phase2StateSnapshot {
        schema_version: 1,
        workspace_name: "VoltTrack Motion Systems".into(),
        fiscal_year: fy,
        docs: generated_pdfs.clone(),
        wms: phase2_core.wms,
        mes: phase2_core.mes,
        maintenance: phase2_core.maintenance,
        wire: phase2_core.wire,
    };
    write_phase2_state_snapshot(out_dir, &phase2_snapshot)?;

    let pdf_docs_list: Vec<String> = generated_pdfs.iter().map(|d| d.filename.clone()).collect();
    let wire_files_list: Vec<String> = phase2_snapshot
        .wire
        .files
        .iter()
        .map(|f| f.filename.clone())
        .collect();
    let wms_bins_count = phase2_snapshot.wms.bins.len();
    let mes_stations_count = phase2_snapshot.mes.stations.len();
    let pm_equipment_count = phase2_snapshot.maintenance.equipment.len();
    let pm_due_orders_count = phase2_snapshot.maintenance.orders.len();

    // =========================================================================
    // PHASE 7: Persist Canonical `<out>/state/erp_state.json` (SERVER-API-CONTRACT §3)
    // =========================================================================
    let total_events = store.latest_seq()? as usize;
    let compliance_passed = compliance_records.iter().filter(|r| r.valid).count();
    let compliance_total = compliance_records.len();

    let fiscal_year_summary = FiscalYearSummary {
        months_closed: 12,
        total_events,
        consolidation_currency: "USD".into(),
        consolidation_balanced: consolidation_report.balance_sheet.is_balanced
            && consolidation_report.balance_sheet.balance_difference.is_zero(),
        intercompany_eliminations_count: consolidation_report.eliminations.len(),
        compliance_passed,
        compliance_total,
        sap_anomalies_detected: sap_audit.anomalies.len(),
        cpq_verified_quotes: cad.cpq_verified_quotes,
        cpq_blocked_clashes: cad.cpq_blocked_clashes,
    };

    let mut valuation_policies = BTreeMap::new();
    for co in ["US01", "DE01", "MX01"] {
        valuation_policies.insert(co.to_string(), policy.clone());
    }

    let mut eco_meshes = BTreeMap::new();
    eco_meshes.insert(
        eco_id.to_string(),
        EcoMeshPair {
            before_mesh: "cad/vt-eco-bracket-before.mesh".into(),
            after_mesh: "cad/vt-eco-bracket-after.mesh".into(),
        },
    );

    let spare_prices: BTreeMap<String, Money> = spare_catalog
        .prices
        .iter()
        .map(|(k, v)| (k.to_string(), v.unit_price))
        .collect();

    let snapshot = ErpStateSnapshot {
        schema_version: 1,
        workspace_name: "VoltTrack Motion Systems".into(),
        fiscal_year: fy,
        companies,
        plants,
        fx_table,
        valuation_policies,
        work_centers: work_centers_vec,
        routings: routings_vec,
        work_orders: all_wos,
        vendors: sourcing.vendors.values().cloned().collect(),
        purchase_orders: all_pos,
        mrp_input,
        eto_projects: vec![eto_project],
        sales_orders: all_sos,
        transfer_lanes,
        ecos: ecm.ecos().values().cloned().collect(),
        eco_blast_reports: vec![blast_report],
        eco_meshes,
        field_assets: vec![field_asset],
        supersessions,
        spare_prices,
        sap_audit: sap_audit.clone(),
        compliance_records: compliance_records.clone(),
        fiscal_year_summary: fiscal_year_summary.clone(),
    };

    let state_dir = out_dir.join("state");
    fs::create_dir_all(&state_dir).with_context(|| format!("create {}", state_dir.display()))?;
    let state_path = state_dir.join("erp_state.json");
    let state_json =
        serde_json::to_string_pretty(&snapshot).context("serialize state/erp_state.json")?;
    fs::write(&state_path, state_json)
        .with_context(|| format!("write {}", state_path.display()))?;

    Ok(SimulationReport {
        out_dir: out_dir.clone(),
        workspace_name: "VoltTrack Motion Systems".into(),
        fiscal_year: fy,
        summary: fiscal_year_summary,
        entity_summaries,
        consolidation_report,
        mesh_files: cad.mesh_files,
        compliance_records,
        sap_anomalies_by_category: sap_audit.summary.by_category,
        sap_rescue_plans_count: sap_audit.rescue_plans.len(),
        eto_evm,
        field_pick: field_pick_summary,
        overbilled_invoice_blocked,
        quality_ncr_id,
        quality_capa_id,
        mrp_planned_orders_count: mrp_output.planned_orders.len(),
        pdf_docs: pdf_docs_list,
        wire_files: wire_files_list,
        wms_bins_count,
        mes_stations_count,
        pm_equipment_count,
        pm_due_orders_count,
    })
}

type WoComponentSpec<'a> = (&'a str, &'a str, Decimal, Unit, Decimal, Option<&'a str>);

#[allow(clippy::too_many_arguments)]
fn run_full_work_order(
    ops: &mut OpsEngine,
    store: &dyn EventStore,
    finance: &FinanceEngine,
    actor: &Actor,
    policy: &LedgerPolicy,
    all_wos: &mut Vec<WorkOrder>,
    wo_id_str: &str,
    company: &str,
    plant: &str,
    fg_part: &str,
    routing_id: &str,
    good_qty: Decimal,
    scrap_qty: Decimal,
    currency: Currency,
    start_date: NaiveDate,
    finish_date: NaiveDate,
    wbs_id: Option<WbsId>,
    components: &[WoComponentSpec<'_>],
    fg_loc: &str,
    standard_unit_cost: Decimal,
    serial_nos: Option<&[&str]>,
) -> Result<()> {
    let wo_id = WorkOrderId::new(wo_id_str);
    let reservations: Vec<ComponentReservation> = components
        .iter()
        .map(|&(p, loc, q, u, std_uc, _)| ComponentReservation {
            part_id: PartId::from(p),
            required_qty: Qty::new(q, u),
            issued_qty: Decimal::ZERO,
            unit_standard_cost: std_uc,
            storage_location: StorageLocation::from(loc),
            backflush: false,
        })
        .collect();

    ops.create_work_order(
        store,
        actor,
        CreateWorkOrderInput {
            id: wo_id.clone(),
            company: CompanyCode::from(company),
            plant: PlantId::from(plant),
            part_id: PartId::from(fg_part),
            revision: Revision::new("A"),
            planned_qty: Qty::new(good_qty + scrap_qty, Unit::Ea),
            routing_id: RoutingId::new(routing_id),
            wbs_id: wbs_id.clone(),
            currency,
            functional_currency: currency,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(standard_unit_cost),
            planned_start: start_date,
            planned_due: finish_date,
            git_commit: None,
            reservations,
        },
    )?;
    ops.release_work_order(store, actor, &wo_id, start_date)?;

    // Issue raw components via LedgerService (SAP 261 -> DR 1310 / CR 1300) AND mirror into OpsEngine
    let mut total_mat_cost = Decimal::ZERO;
    let mut kit_lines = Vec::new();
    for &(part, loc, q, u, _, lot_opt) in components {
        let mut mov = MovementRequest::goods_issue_to_order(
            company, plant, loc, part, Qty::new(q, u), start_date, wo_id_str,
        );
        if let Some(ref wbs) = wbs_id {
            mov = mov.with_wbs(wbs.clone());
        }
        if let Some(lot) = lot_opt {
            mov = mov.with_lot(lot);
        }
        let res = LedgerService::post_movement(store, actor, policy, mov)?;
        let uc = if q.is_zero() { Decimal::ZERO } else { (res.total_value.amount / q).round_dp(4) };
        total_mat_cost += res.total_value.amount;
        kit_lines.push(KitIssueLine {
            part_id: PartId::from(part),
            qty: q,
            actual_unit_cost: Some(uc),
        });
    }
    ops.issue_kit(store, actor, &wo_id, start_date, Some(kit_lines))?;

    // Confirm all operations on the routing
    let op_seqs: Vec<(u32, Decimal, Decimal)> = ops
        .routings()
        .get(&RoutingId::new(routing_id))
        .expect("registered routing")
        .operations
        .iter()
        .map(|o| (o.seq, o.setup_minutes, o.run_minutes_per_unit))
        .collect();
    let mut wo = ops.work_orders().get(&wo_id).unwrap().clone();
    for (idx, (seq, setup_m, run_per_u)) in op_seqs.iter().enumerate() {
        let sc = if idx == 0 { scrap_qty } else { Decimal::ZERO };
        let run_tot = *run_per_u * good_qty;
        wo = ops
            .confirm_operation(
                store,
                actor,
                &wo_id,
                OperationConfirmationInput {
                    seq: *seq,
                    actual_setup_minutes: *setup_m,
                    actual_run_minutes: run_tot,
                    actual_labor_minutes: *setup_m + run_tot,
                    actual_machine_minutes: run_tot,
                    good_qty,
                    scrap_qty: sc,
                    scrap_reason: if sc > Decimal::ZERO { Some("Setup trim".into()) } else { None },
                    confirmed_at: finish_date,
                },
            )?
            .order;
    }

    // Post labor & machine overhead absorption cleanly into 5110 / 5200 / 5210
    post_wo_conversion_absorption(finance, store, actor, &wo, finish_date, currency, "RUN")?;

    // Receive finished goods into FG01 via LedgerService (SAP 101-WO -> DR 1320 / CR 1310)
    if let Some(serials) = serial_nos {
        let base_unit = round2(total_mat_cost / good_qty);
        let mut posted_so_far = Decimal::ZERO;
        for (i, &sn) in serials.iter().enumerate() {
            let uc = if i + 1 == serials.len() {
                total_mat_cost - posted_so_far
            } else {
                base_unit
            };
            posted_so_far += uc;
            let mut gr_mov = MovementRequest::goods_receipt_from_order(
                company, plant, fg_loc, fg_part, Qty::new(Decimal::ONE, Unit::Ea), uc, finish_date, wo_id_str,
            )
            .with_serial(sn);
            if let Some(ref wbs) = wbs_id {
                gr_mov = gr_mov.with_wbs(wbs.clone());
            }
            LedgerService::post_movement(store, actor, policy, gr_mov)?;
        }
    } else {
        let actual_unit_mat = (total_mat_cost / good_qty).round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven);
        let mut gr_mov = MovementRequest::goods_receipt_from_order(
            company, plant, fg_loc, fg_part, Qty::new(good_qty, Unit::Ea), actual_unit_mat, finish_date, wo_id_str,
        );
        if let Some(ref wbs) = wbs_id {
            gr_mov = gr_mov.with_wbs(wbs.clone());
        }
        LedgerService::post_movement(store, actor, policy, gr_mov)?;
    }

    ops.complete_order(
        store,
        actor,
        &wo_id,
        CompleteOrderInput {
            good_qty,
            completion_date: finish_date,
            backflush_remaining: false,
        },
    )?;
    let closed_wo = ops.close_order(store, actor, &wo_id, finish_date)?.order;
    all_wos.push(closed_wo);
    Ok(())
}

fn build_live_atp_network(
    store: &dyn EventStore,
    lanes: &[TransferLane],
) -> Result<GlobalAtpNetwork> {
    let mut net = GlobalAtpNetwork::new();
    for (co, pl) in [("US01", "US-01"), ("DE01", "DE-01"), ("MX01", "MX-01")] {
        let ledger = StockLedger::project(store, &CompanyCode::from(co))?;
        net.add_plant(PlantInventorySnapshot::from_ledger(
            &ledger,
            pl,
            BusinessCalendar::standard_mon_fri(pl),
        ));
    }
    for lane in lanes {
        net.add_lane(lane.clone());
    }
    Ok(net)
}

/// Builds a rich multi-level `MrpInput` snapshot from live ending stock so `bomcad serve`
/// can execute real-time `MD04` Stock/Requirements Lists and `POST /api/mrp/what-if` scenarios!
fn build_live_mrp_input(store: &dyn EventStore, fy: i32) -> Result<MrpInput> {
    let planning_date = d(fy + 1, 1, 5);
    let mut initial_stock: BTreeMap<PartId, Decimal> = BTreeMap::new();

    for co_code in ["US01", "DE01", "MX01"] {
        let ledger = StockLedger::project(store, &CompanyCode::from(co_code))?;
        for pos in ledger.positions() {
            if matches!(pos.key.bucket, StockBucket::Unrestricted) && pos.on_hand > Decimal::ZERO {
                *initial_stock
                    .entry(pos.key.part_id.clone())
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
        }
    }

    let parts = vec![
        MrpPart { part_id: PartId::from("VT-MCR-600-ATEX"), plant: PlantId::from("US-01"), lead_days: 5, safety_stock: dec("2"), lot_sizing: LotSizingRule::LotForLot, make_or_buy: MakeOrBuy::Make, unit_cost: dec("3800.00") },
        MrpPart { part_id: PartId::from("VT-MCR-800-ATEX"), plant: PlantId::from("US-01"), lead_days: 7, safety_stock: dec("1"), lot_sizing: LotSizingRule::LotForLot, make_or_buy: MakeOrBuy::Make, unit_cost: dec("5600.00") },
        MrpPart { part_id: PartId::from("VT-CR-4P-400A"), plant: PlantId::from("DE-01"), lead_days: 4, safety_stock: dec("6"), lot_sizing: LotSizingRule::FixedOrderQty(dec("10")), make_or_buy: MakeOrBuy::Make, unit_cost: dec("390.00") },
        MrpPart { part_id: PartId::from("VT-SLIPRING-8P"), plant: PlantId::from("DE-01"), lead_days: 6, safety_stock: dec("4"), lot_sizing: LotSizingRule::FixedOrderQty(dec("8")), make_or_buy: MakeOrBuy::Make, unit_cost: dec("520.00") },
        MrpPart { part_id: PartId::from("VT-FESTOON-TROLLEY"), plant: PlantId::from("MX-01"), lead_days: 4, safety_stock: dec("5"), lot_sizing: LotSizingRule::FixedOrderQty(dec("10")), make_or_buy: MakeOrBuy::Make, unit_cost: dec("260.00") },
        MrpPart { part_id: PartId::from("VT-MOTOR-IEC100"), plant: PlantId::from("US-01"), lead_days: 14, safety_stock: dec("4"), lot_sizing: LotSizingRule::LotForLot, make_or_buy: MakeOrBuy::Buy, unit_cost: dec("1180.00") },
        MrpPart { part_id: PartId::from("VT-MOTOR-IEC132"), plant: PlantId::from("US-01"), lead_days: 18, safety_stock: dec("2"), lot_sizing: LotSizingRule::LotForLot, make_or_buy: MakeOrBuy::Buy, unit_cost: dec("1650.00") },
        MrpPart { part_id: PartId::from("VT-DRUM-600"), plant: PlantId::from("US-01"), lead_days: 12, safety_stock: dec("3"), lot_sizing: LotSizingRule::LotForLot, make_or_buy: MakeOrBuy::Buy, unit_cost: dec("490.00") },
        MrpPart { part_id: PartId::from("VT-DRUM-800"), plant: PlantId::from("US-01"), lead_days: 14, safety_stock: dec("2"), lot_sizing: LotSizingRule::LotForLot, make_or_buy: MakeOrBuy::Buy, unit_cost: dec("720.00") },
        MrpPart { part_id: PartId::from("VT-CU-BUSBAR"), plant: PlantId::from("DE-01"), lead_days: 10, safety_stock: dec("40"), lot_sizing: LotSizingRule::PackMultiple(dec("20")), make_or_buy: MakeOrBuy::Buy, unit_cost: dec("38.00") },
        MrpPart { part_id: PartId::from("VT-CABLE-400V"), plant: PlantId::from("US-01"), lead_days: 10, safety_stock: dec("200"), lot_sizing: LotSizingRule::PackMultiple(dec("100")), make_or_buy: MakeOrBuy::Buy, unit_cost: dec("19.50") },
        MrpPart { part_id: PartId::from("VT-BRUSH-V4"), plant: PlantId::from("DE-01"), lead_days: 7, safety_stock: dec("40"), lot_sizing: LotSizingRule::PackMultiple(dec("20")), make_or_buy: MakeOrBuy::Buy, unit_cost: dec("23.50") },
    ];

    let bom_edges = vec![
        BomEdge::new("VT-MCR-600-ATEX", "VT-MOTOR-IEC100", dec("1")),
        BomEdge::new("VT-MCR-600-ATEX", "VT-DRUM-600", dec("1")),
        BomEdge::new("VT-MCR-600-ATEX", "VT-SLIPRING-8P", dec("1")),
        BomEdge::new("VT-MCR-600-ATEX", "VT-CABLE-400V", dec("60")).with_scrap_rate(dec("0.02")),
        BomEdge::new("VT-MCR-800-ATEX", "VT-MOTOR-IEC132", dec("1")),
        BomEdge::new("VT-MCR-800-ATEX", "VT-DRUM-800", dec("1")),
        BomEdge::new("VT-MCR-800-ATEX", "VT-SLIPRING-8P", dec("1")),
        BomEdge::new("VT-MCR-800-ATEX", "VT-CABLE-400V", dec("130")).with_scrap_rate(dec("0.02")),
        BomEdge::new("VT-SLIPRING-8P", "VT-CU-BUSBAR", dec("4")).with_scrap_rate(dec("0.05")),
        BomEdge::new("VT-SLIPRING-8P", "VT-BRUSH-V4", dec("8")),
        BomEdge::new("VT-CR-4P-400A", "VT-CU-BUSBAR", dec("4")).with_scrap_rate(dec("0.03")),
        BomEdge::new("VT-CR-4P-400A", "VT-BRUSH-V4", dec("4")),
        BomEdge::new("VT-FESTOON-TROLLEY", "VT-CABLE-400V", dec("12")),
    ];

    let scheduled_receipts = vec![
        ScheduledReceipt {
            id: "PO-OPEN-M100-Q1".into(),
            part_id: PartId::from("VT-MOTOR-IEC100"),
            plant: PlantId::from("US-01"),
            source: SupplySource::PurchaseOrder,
            due_date: d(fy + 1, 1, 22),
            qty: dec("10"),
        },
        ScheduledReceipt {
            id: "PO-OPEN-CU-Q1".into(),
            part_id: PartId::from("VT-CU-BUSBAR"),
            plant: PlantId::from("DE-01"),
            source: SupplySource::PurchaseOrder,
            due_date: d(fy + 1, 1, 19),
            qty: dec("200"),
        },
    ];

    let independent_demands = vec![
        IndependentDemand {
            id: "SO-Q1-US-MCR600".into(),
            part_id: PartId::from("VT-MCR-600-ATEX"),
            plant: PlantId::from("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(fy + 1, 2, 10),
            qty: dec("12"),
        },
        IndependentDemand {
            id: "SO-Q1-US-MCR800".into(),
            part_id: PartId::from("VT-MCR-800-ATEX"),
            plant: PlantId::from("US-01"),
            source: DemandSource::Wbs(WbsId::from("WBS-CRANE-2027")),
            due_date: d(fy + 1, 2, 18),
            qty: dec("6"),
        },
        IndependentDemand {
            id: "SO-Q1-DE-RAIL".into(),
            part_id: PartId::from("VT-CR-4P-400A"),
            plant: PlantId::from("DE-01"),
            source: DemandSource::SalesOrder,
            due_date: d(fy + 1, 2, 6),
            qty: dec("25"),
        },
        IndependentDemand {
            id: "FC-Q1-MX-TROLLEY".into(),
            part_id: PartId::from("VT-FESTOON-TROLLEY"),
            plant: PlantId::from("MX-01"),
            source: DemandSource::Forecast,
            due_date: d(fy + 1, 2, 12),
            qty: dec("30"),
        },
    ];

    Ok(MrpInput {
        planning_date,
        calendar: BusinessCalendar::standard_mon_fri("VOLTTRACK-GLOBAL"),
        parts,
        bom_edges,
        initial_stock,
        scheduled_receipts,
        independent_demands,
    })
}
