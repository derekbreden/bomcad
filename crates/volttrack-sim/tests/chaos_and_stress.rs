use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use bomcad_compliance::xml_util::{schemas_dir, validate_dtd, validate_schematron, validate_xsd};
use bomcad_compliance::{
    EuEInvoiceProfile, GobdAccountRow, GobdExportRequest, GobdPartnerRow, MockPacTransport,
    MxCfdiPack, verify_csd_signature,
};
use bomcad_erp_core::{
    Actor, CompanyCode, ComplianceArtifact, CompliancePack, Currency, EInvoiceTransport, ErpError,
    EventEnvelope, EventFilter, EventStore, FiscalPeriod, FxRate, InMemoryEventStore, InvoiceKind,
    JournalEntry, JournalLine, JsonlSqliteStore, PartId, PartyTaxInfo, PlantId, Qty,
    SqliteWalServerStore, TaxInvoice, TaxInvoiceLine, Unit, accounts,
};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig, StockLedger,
    ValuationMethod,
};
use bomcad_mrp::{ApsConfig, DemandSource, IndependentDemand, WhatIfScenario};
use bomcad_platform_db::TenantDb;
use bomcad_volttrack_sim::compliance_gen::{
    build_de_eu_pack, de_seller_tax_info, mx_seller_tax_info, us_seller_tax_info,
};
use bomcad_volttrack_sim::{ErpStateSnapshot, SimulationConfig, run_simulation};
use chrono::{NaiveDate, NaiveTime, TimeZone, Utc};
use rust_decimal::Decimal;
use serde_json::json;
use tempfile::TempDir;

fn live_volttrack_workspace() -> Option<PathBuf> {
    std::env::var_os("BOMCAD_VOLTTRACK_WORKSPACE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn dec(v: i64) -> Decimal {
    Decimal::from(v)
}

fn utc(y: i32, m: u32, day: u32, h: u32, min: u32, s: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, day, h, min, s)
        .single()
        .expect("valid utc timestamp")
}

fn build_multi_plant_policy(writer: &str) -> LedgerPolicy {
    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_writer(writer)
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("DE01", Currency::EUR)
        .with_company_currency("MX01", Currency::MXN);

    policy.register_part(PartValuationConfig::new(
        "VT-DRUM-600",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    policy.register_part(PartValuationConfig::new(
        "VT-MTR-IEC132",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(900),
        },
        InventoryClass::Raw,
        Currency::USD,
    ));
    policy.register_part(PartValuationConfig::new(
        "VT-MCR-600-ATEX",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::USD,
    ));
    policy.register_part(PartValuationConfig::new(
        "VT-SLIPRING-8P",
        Unit::Ea,
        ValuationMethod::MovingAverage,
        InventoryClass::Raw,
        Currency::EUR,
    ));
    policy.register_part(PartValuationConfig::new(
        "VT-FESTOON-TROLLEY",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::MXN,
    ));
    policy
}

#[derive(Debug, PartialEq)]
struct EntityReplaySnapshot {
    ledger: StockLedger,
    positions_bytes: Vec<u8>,
    reconciliation_bytes: Vec<u8>,
    journals_bytes: Vec<u8>,
    trial_balance_bytes: Vec<u8>,
    balance_sheet_bytes: Vec<u8>,
    checkpoint_bytes: Vec<u8>,
}

fn capture_entity_snapshot(
    store: &dyn EventStore,
    finance: &FinanceEngine,
    co: &CompanyCode,
    as_of: NaiveDate,
) -> EntityReplaySnapshot {
    let ledger = StockLedger::project(store, co).expect("project StockLedger");
    let rec = ledger.reconcile();
    assert!(
        rec.is_reconciled && rec.difference.is_zero(),
        "{co} stock-to-GL reconciliation failed: subledger={} gl={} diff={}",
        rec.subledger_total_value,
        rec.gl_inventory_total,
        rec.difference
    );

    let tb = finance
        .trial_balance(store, co, as_of)
        .expect("compute TrialBalance");
    assert!(tb.is_balanced && tb.total_debits == tb.total_credits);

    let bs = finance
        .balance_sheet(store, co, as_of)
        .expect("compute BalanceSheet");
    assert!(bs.is_balanced && bs.total_assets == bs.total_liabilities + bs.total_equity);

    let cp = store
        .latest_checkpoint(co)
        .expect("load latest_checkpoint")
        .unwrap_or_else(|| panic!("expected persisted checkpoint for {co}"));

    let positions: Vec<_> = ledger.positions().cloned().collect();
    EntityReplaySnapshot {
        positions_bytes: serde_json::to_vec(&positions).unwrap(),
        reconciliation_bytes: serde_json::to_vec(&rec).unwrap(),
        journals_bytes: serde_json::to_vec(ledger.journal_entries()).unwrap(),
        trial_balance_bytes: serde_json::to_vec(&tb).unwrap(),
        balance_sheet_bytes: serde_json::to_vec(&bs).unwrap(),
        checkpoint_bytes: serde_json::to_vec(&cp).unwrap(),
        ledger,
    }
}

// ============================================================================
// Test 1 — Crash-Recovery & Out-of-Order Multi-Writer Git JSONL Replay Equivalence
// ============================================================================

#[test]
fn test1_crash_recovery_out_of_order_multi_writer_jsonl_replay_equivalence() {
    let tier1_dir = TempDir::new().expect("temp tier1 repo");
    let server_dir = TempDir::new().expect("temp server dir");
    let admin = Actor::system_admin("chaos-admin");

    let jsonl = JsonlSqliteStore::open(tier1_dir.path()).expect("open JsonlSqliteStore");

    let policy_us = build_multi_plant_policy("macbook-us");
    let policy_de = build_multi_plant_policy("plant-de");
    let policy_mx = build_multi_plant_policy("plant-mx");

    let fin_us = FinanceEngine::new("macbook-us");
    let fin_de = FinanceEngine::new("plant-de");
    let fin_mx = FinanceEngine::new("plant-mx");

    // Deliberately write stock & journal events OUT OF CHRONOLOGICAL ORDER across 3 offline
    // writer shards (`macbook-us`, `plant-de`, `plant-mx`) — including multiple writers hitting
    // the same company (`US01`) with earlier timestamps appended AFTER later timestamps!

    // 1. Writer `plant-mx` writes LATE January (Jan 24) stock + journal first
    let mut gr_mx_late = MovementRequest::goods_receipt_po(
        "MX01",
        "MX-01",
        "FG",
        "VT-FESTOON-TROLLEY",
        Qty::new(dec(20), Unit::Ea),
        dec(4_200),
        d(2026, 1, 24),
        "PO-MX-101",
    );
    gr_mx_late.occurred_at = Some(utc(2026, 1, 24, 16, 30, 0));
    LedgerService::post_movement(&jsonl, &admin, &policy_mx, gr_mx_late).unwrap();

    // `plant-mx` also posts a late-January US01 intercompany accrual journal BEFORE `macbook-us` posts Jan 05!
    fin_mx
        .post_journal(
            &jsonl,
            &admin,
            JournalEntry {
                id: "JE-US-LATE-MXSHARD".into(),
                company: CompanyCode::new("US01"),
                posting_date: d(2026, 1, 25),
                document_date: d(2026, 1, 25),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "IC-ACCRUAL-2026-01".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(
                        accounts::CASH,
                        dec(18_500),
                        Currency::USD,
                        "US01 late-Jan receipt recorded on MX shard",
                    ),
                    JournalLine::credit(
                        accounts::PRODUCT_REVENUE,
                        dec(18_500),
                        Currency::USD,
                        "US01 product revenue",
                    ),
                ],
            },
        )
        .unwrap();

    // 2. Writer `plant-de` writes MID January (Jan 16) DE01 stock + US01 StandardCost receipt (with PPV!)
    let mut gr_de = MovementRequest::goods_receipt_po(
        "DE01",
        "DE-01",
        "RAW",
        "VT-SLIPRING-8P",
        Qty::new(dec(15), Unit::Ea),
        dec(320),
        d(2026, 1, 16),
        "PO-DE-201",
    );
    gr_de.occurred_at = Some(utc(2026, 1, 16, 11, 15, 0));
    LedgerService::post_movement(&jsonl, &admin, &policy_de, gr_de).unwrap();

    let mut gr_us_std = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "RAW",
        "VT-MTR-IEC132",
        Qty::new(dec(10), Unit::Ea),
        dec(940), // $40/unit unfavorable PPV vs $900 standard cost -> books 5100 PPV!
        d(2026, 1, 18),
        "PO-US-STD-01",
    );
    gr_us_std.occurred_at = Some(utc(2026, 1, 18, 9, 45, 0));
    LedgerService::post_movement(&jsonl, &admin, &policy_de, gr_us_std).unwrap();

    fin_de
        .post_journal(
            &jsonl,
            &admin,
            JournalEntry {
                id: "JE-DE-CAP-01".into(),
                company: CompanyCode::new("DE01"),
                posting_date: d(2026, 1, 10),
                document_date: d(2026, 1, 10),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "OPEN-DE-2026".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec(120_000), Currency::EUR, "DE opening cash"),
                    JournalLine::credit(
                        accounts::COMMON_STOCK,
                        dec(120_000),
                        Currency::EUR,
                        "DE paid-in capital",
                    ),
                ],
            },
        )
        .unwrap();

    // 3. Writer `macbook-us` writes EARLY January (Jan 05 - Jan 12) events LAST (maximally out of order!)
    fin_us
        .post_journal(
            &jsonl,
            &admin,
            JournalEntry {
                id: "JE-US-OPEN-01".into(),
                company: CompanyCode::new("US01"),
                posting_date: d(2026, 1, 5),
                document_date: d(2026, 1, 5),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "OPEN-US-2026".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(accounts::CASH, dec(250_000), Currency::USD, "US opening cash"),
                    JournalLine::credit(
                        accounts::COMMON_STOCK,
                        dec(250_000),
                        Currency::USD,
                        "US common stock",
                    ),
                ],
            },
        )
        .unwrap();

    let mut gr_us_early = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "RAW",
        "VT-DRUM-600",
        Qty::new(dec(12), Unit::Ea),
        dec(650),
        d(2026, 1, 6),
        "PO-US-DRUM-01",
    );
    gr_us_early.occurred_at = Some(utc(2026, 1, 6, 8, 0, 0));
    LedgerService::post_movement(&jsonl, &admin, &policy_us, gr_us_early).unwrap();

    let mut gi_us_wo = MovementRequest::goods_issue_to_order(
        "US01",
        "US-01",
        "RAW",
        "VT-DRUM-600",
        Qty::new(dec(4), Unit::Ea),
        d(2026, 1, 12),
        "WO-US-001",
    );
    gi_us_wo.occurred_at = Some(utc(2026, 1, 12, 14, 0, 0));
    LedgerService::post_movement(&jsonl, &admin, &policy_us, gi_us_wo).unwrap();

    // MX01 opening capitalization written last on `plant-mx` with early Jan 03 date!
    fin_mx
        .post_journal(
            &jsonl,
            &admin,
            JournalEntry {
                id: "JE-MX-OPEN-01".into(),
                company: CompanyCode::new("MX01"),
                posting_date: d(2026, 1, 3),
                document_date: d(2026, 1, 3),
                period: FiscalPeriod::new(2026, 1).unwrap(),
                reference: "OPEN-MX-2026".into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: admin.id.clone(),
                lines: vec![
                    JournalLine::debit(
                        accounts::CASH,
                        dec(1_500_000),
                        Currency::MXN,
                        "MX opening cash",
                    ),
                    JournalLine::credit(
                        accounts::COMMON_STOCK,
                        dec(1_500_000),
                        Currency::MXN,
                        "MX equity",
                    ),
                ],
            },
        )
        .unwrap();

    // Verify all 3 writer shards exist on disk under ledger/events/2026-01/
    let bucket_dir = tier1_dir.path().join("ledger/events/2026-01");
    for shard in ["macbook-us.jsonl", "plant-de.jsonl", "plant-mx.jsonl"] {
        let p = bucket_dir.join(shard);
        assert!(p.is_file(), "expected writer shard JSONL at {}", p.display());
        assert!(fs::metadata(&p).unwrap().len() > 50);
    }

    // Save period-close Checkpoints for 2026-01 across all 3 companies!
    let p1 = FiscalPeriod::new(2026, 1).unwrap();
    for (co_str, eng) in [("US01", &fin_us), ("DE01", &fin_de), ("MX01", &fin_mx)] {
        let co = CompanyCode::new(co_str);
        let cp = eng.close_period(&jsonl, &admin, &co, p1).unwrap();
        assert!(cp.event_count > 0);
        let cp_file = tier1_dir
            .path()
            .join("ledger/checkpoints")
            .join(format!("{co_str}-2026-01.checkpoint.json"));
        assert!(cp_file.is_file(), "expected checkpoint file {}", cp_file.display());
    }

    // Also append a February movement after January close to verify multi-bucket JSONL replay
    let mut deliv_mx = MovementRequest::sales_delivery(
        "MX01",
        "MX-01",
        "FG",
        "VT-FESTOON-TROLLEY",
        Qty::new(dec(5), Unit::Ea),
        d(2026, 2, 10),
        "SO-MX-201",
    );
    deliv_mx.occurred_at = Some(utc(2026, 2, 10, 15, 0, 0));
    LedgerService::post_movement(&jsonl, &admin, &policy_mx, deliv_mx).unwrap();

    let verifier = FinanceEngine::new("verifier");
    let as_of = d(2026, 3, 31);
    let companies = [
        CompanyCode::new("US01"),
        CompanyCode::new("DE01"),
        CompanyCode::new("MX01"),
    ];
    let total_events_before = jsonl.export_snapshot().unwrap().len();
    assert!(total_events_before >= 15);

    // Stage 1: Snapshot BEFORE deleting .bomcad/ledger.sqlite
    let before: BTreeMap<CompanyCode, EntityReplaySnapshot> = companies
        .iter()
        .map(|co| (co.clone(), capture_entity_snapshot(&jsonl, &verifier, co, as_of)))
        .collect();

    // Crash / fresh `git clone`: drop handle & DELETE `.bomcad/ledger.sqlite` (+ WAL/SHM sidecars)
    drop(jsonl);
    let sqlite_idx = tier1_dir.path().join(".bomcad/ledger.sqlite");
    assert!(sqlite_idx.is_file(), "ledger.sqlite must exist before delete");
    for suffix in ["", "-wal", "-shm"] {
        let p = tier1_dir.path().join(format!(".bomcad/ledger.sqlite{suffix}"));
        if p.exists() {
            fs::remove_file(&p).expect("delete local sqlite index");
        }
    }
    assert!(!sqlite_idx.exists(), "ledger.sqlite must be completely deleted");

    // Stage 2: Reopen JsonlSqliteStore -> rebuilds index strictly from Git JSONL + checkpoints
    let rebuilt = JsonlSqliteStore::open(tier1_dir.path()).expect("reopen & rebuild JsonlSqliteStore");
    assert_eq!(rebuilt.export_snapshot().unwrap().len(), total_events_before);

    let after_rebuild: BTreeMap<CompanyCode, EntityReplaySnapshot> = companies
        .iter()
        .map(|co| (co.clone(), capture_entity_snapshot(&rebuilt, &verifier, co, as_of)))
        .collect();

    // Stage 3: One-way graduation into SqliteWalServerStore
    let server_db = server_dir.path().join("server.sqlite");
    let server = SqliteWalServerStore::open(&server_db).expect("open SqliteWalServerStore");
    let migrated_first = server.graduate_from_jsonl(&rebuilt).expect("graduate_from_jsonl");
    assert_eq!(migrated_first, total_events_before);
    // Idempotency check: re-running graduation migrates 0 duplicate events
    let migrated_second = server.graduate_from_jsonl(&rebuilt).expect("idempotent re-graduation");
    assert_eq!(migrated_second, 0);

    let after_graduation: BTreeMap<CompanyCode, EntityReplaySnapshot> = companies
        .iter()
        .map(|co| (co.clone(), capture_entity_snapshot(&server, &verifier, co, as_of)))
        .collect();

    // Assert BYTE-EXACT equality across ALL THREE stages for ALL 3 companies!
    for co in &companies {
        let s1 = &before[co];
        let s2 = &after_rebuild[co];
        let s3 = &after_graduation[co];

        assert_eq!(s1.ledger, s2.ledger, "{co} StockLedger struct mismatch after SQLite rebuild");
        assert_eq!(s1.ledger, s3.ledger, "{co} StockLedger struct mismatch after server graduation");

        assert_eq!(s1.positions_bytes, s2.positions_bytes, "{co} stock positions bytes diverged on rebuild");
        assert_eq!(s1.positions_bytes, s3.positions_bytes, "{co} stock positions bytes diverged on graduation");

        assert_eq!(s1.reconciliation_bytes, s2.reconciliation_bytes, "{co} reconciliation bytes diverged on rebuild");
        assert_eq!(s1.reconciliation_bytes, s3.reconciliation_bytes, "{co} reconciliation bytes diverged on graduation");

        assert_eq!(s1.journals_bytes, s2.journals_bytes, "{co} journal bytes diverged on rebuild");
        assert_eq!(s1.journals_bytes, s3.journals_bytes, "{co} journal bytes diverged on graduation");

        assert_eq!(s1.trial_balance_bytes, s2.trial_balance_bytes, "{co} TrialBalance bytes diverged on rebuild");
        assert_eq!(s1.trial_balance_bytes, s3.trial_balance_bytes, "{co} TrialBalance bytes diverged on graduation");

        assert_eq!(s1.balance_sheet_bytes, s2.balance_sheet_bytes, "{co} BalanceSheet bytes diverged on rebuild");
        assert_eq!(s1.balance_sheet_bytes, s3.balance_sheet_bytes, "{co} BalanceSheet bytes diverged on graduation");

        assert_eq!(s1.checkpoint_bytes, s2.checkpoint_bytes, "{co} Checkpoint bytes diverged on rebuild");
        assert_eq!(s1.checkpoint_bytes, s3.checkpoint_bytes, "{co} Checkpoint bytes diverged on graduation");
    }

    println!(
        "[TEST 1 PASS] Crash-Recovery & 3-Shard Out-of-Order JSONL Replay Equivalence: {} events across 3 shards (macbook-us, plant-de, plant-mx) + 3 checkpoints byte-exact before delete == after SQLite rebuild == after server graduation",
        total_events_before
    );
}

// ============================================================================
// Test 2 — Adversarial Statutory Compliance Tampering Rejection
// ============================================================================

fn extract_xml_attr<'a>(xml: &'a str, attr: &str) -> &'a str {
    let needle = format!(" {attr}=\"");
    let start = xml
        .find(&needle)
        .unwrap_or_else(|| panic!("missing attribute '{attr}' in XML"))
        + needle.len();
    let end = start + xml[start..].find('"').expect("unterminated attribute value");
    &xml[start..end]
}

#[test]
fn test2_adversarial_statutory_compliance_tampering_rejection() {
    // ------------------------------------------------------------------------
    // A. Mexico SAT CFDI 4.0 (Real OpenSSL RSA-2048 CSD + PAC TimbreFiscalDigital 1.1)
    // ------------------------------------------------------------------------
    let mx_pack = MxCfdiPack::new();
    let pac = MockPacTransport::new();

    let mut mx_inv = TaxInvoice {
        invoice_id: "CFDI-ADV-2026-001".into(),
        company: CompanyCode::new("MX01"),
        series: "VT".into(),
        folio: "9001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 6, 15)
            .and_time(NaiveTime::from_hms_opt(13, 30, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 7, 15),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: mx_seller_tax_info(),
        buyer: PartyTaxInfo {
            legal_name: "ACEROS DEL NORTE SA DE CV".into(),
            tax_id: "ADN150505CD2".into(),
            country_iso2: "MX".into(),
            postal_code: "64010".into(),
            state: "NL".into(),
            city: "Monterrey".into(),
            street: "Blvd. Acero 120".into(),
            tax_regime: Some("601".into()),
            email: Some("cxp@aceros.mx".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Contado".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G01".into()),
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-FESTOON-TROLLEY"),
            description: "Carro Portacable VoltTrack Festoon".into(),
            quantity: dec(2),
            unit: Unit::Ea,
            unit_price: dec(50_000),
            line_total: dec(100_000),
            commodity_code: Some("26121600".into()),
            tax_category: "02".into(),
            tax_rate: Decimal::new(16, 2),
            tax_amount: dec(16_000),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec(100_000),
        tax_total: dec(16_000),
        withholding_total: Decimal::ZERO,
        grand_total: dec(116_000),
        reference_po: Some("PO-ADN-88".into()),
        reference_so: Some("SO-MX-901".into()),
        wbs_id: None,
        partner_company: None,
    };
    mx_pack.calculate_tax(&mut mx_inv).unwrap();
    let mx_signed = mx_pack.generate_einvoice(&mx_inv).unwrap();
    let mx_stamped = pac.submit(mx_signed).expect("PAC timbrado succeeds on valid CFDI");
    let mx_xml = String::from_utf8(mx_stamped.content.clone()).unwrap();

    // Verify clean baseline passes BOTH real xmllint SAT XSD AND real OpenSSL CSD + PAC verification!
    let mx_base_rep = mx_pack.validate_artifact(&mx_stamped).unwrap();
    assert!(mx_base_rep.valid, "baseline CFDI must pass: {:?}", mx_base_rep.errors);
    let base_cadena = MxCfdiPack::build_cadena_original_from_xml(&mx_xml).unwrap();
    let base_sello = extract_xml_attr(&mx_xml, "Sello");
    let base_cert = extract_xml_attr(&mx_xml, "Certificado");
    assert!(
        verify_csd_signature(&base_cadena, base_sello, base_cert).unwrap(),
        "baseline OpenSSL CSD signature must verify"
    );
    assert!(
        pac.verify_timbre_signature(&mx_xml).unwrap(),
        "baseline PAC TFD OpenSSL signature must verify"
    );

    // Tamper A1: Alter 1 cent in CFDI Total (`116000.00` -> `116000.01`) -> OpenSSL signature MUST FAIL!
    let cfdi_tamper_1cent = mx_xml.replacen("Total=\"116000.00\"", "Total=\"116000.01\"", 1);
    assert_ne!(cfdi_tamper_1cent, mx_xml, "1-cent replacement must modify XML");
    let tampered_cadena = MxCfdiPack::build_cadena_original_from_xml(&cfdi_tamper_1cent).unwrap();
    assert!(
        !verify_csd_signature(&tampered_cadena, base_sello, base_cert).unwrap(),
        "OpenSSL RSA-SHA256 verification MUST FAIL after 1-cent Total tamper"
    );
    let tamper_1cent_art = ComplianceArtifact {
        content: cfdi_tamper_1cent.into_bytes(),
        ..mx_stamped.clone()
    };
    let rep_1cent = mx_pack.validate_artifact(&tamper_1cent_art).unwrap();
    assert!(!rep_1cent.valid, "1-cent tampered CFDI must be rejected");
    assert!(
        rep_1cent.errors.iter().any(|e| e.contains("[CFDI-Signature]")),
        "expected [CFDI-Signature] rejection, got: {:?}",
        rep_1cent.errors
    );

    // Tamper A2: Subtle arithmetically-consistent tamper (alter Folio="9001" -> Folio="9002" so all
    // totals still balance and SAT XSD still passes, isolating pure OpenSSL signature defense!)
    let cfdi_tamper_folio = mx_xml.replacen("Folio=\"9001\"", "Folio=\"9002\"", 1);
    assert_ne!(cfdi_tamper_folio, mx_xml);
    let folio_cadena = MxCfdiPack::build_cadena_original_from_xml(&cfdi_tamper_folio).unwrap();
    assert!(
        !verify_csd_signature(&folio_cadena, base_sello, base_cert).unwrap(),
        "OpenSSL RSA-SHA256 MUST reject Folio alteration even when math & XSD pass"
    );
    let rep_folio = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: cfdi_tamper_folio.into_bytes(),
            ..mx_stamped.clone()
        })
        .unwrap();
    assert!(!rep_folio.valid);
    assert!(rep_folio.errors.iter().any(|e| e.contains("[CFDI-Signature]")));

    // Tamper A3: Tamper PAC TimbreFiscalDigital UUID -> PAC OpenSSL timbre signature MUST FAIL!
    let orig_uuid = mx_stamped.fiscal_uuid.as_deref().expect("stamped UUID");
    let flipped_first = if orig_uuid.starts_with('0') { '1' } else { '0' };
    let bad_uuid = format!("{flipped_first}{}", &orig_uuid[1..]);
    let cfdi_tamper_uuid = mx_xml.replacen(orig_uuid, &bad_uuid, 1);
    assert!(
        !pac.verify_timbre_signature(&cfdi_tamper_uuid).unwrap(),
        "PAC OpenSSL TFD signature MUST FAIL after UUID tamper"
    );

    // Tamper A4: Remove mandatory CFDI attribute (`LugarExpedicion="64000"`) -> direct xmllint cfdv40.xsd MUST FAIL!
    let cfdi_missing_attr = mx_xml.replacen(" LugarExpedicion=\"64000\"", "", 1);
    assert_ne!(cfdi_missing_attr, mx_xml);
    let mx_dir = schemas_dir().join("mx");
    let mx_catalog = mx_dir.join("catalog.xml");
    let xsd_res = validate_xsd(
        cfdi_missing_attr.as_bytes(),
        &mx_dir.join("cfdv40.xsd"),
        &mx_catalog,
    )
    .unwrap();
    assert!(
        !xsd_res.valid,
        "direct xmllint --schema cfdv40.xsd MUST FAIL when mandatory LugarExpedicion is removed"
    );
    let rep_missing = mx_pack
        .validate_artifact(&ComplianceArtifact {
            content: cfdi_missing_attr.into_bytes(),
            ..mx_stamped.clone()
        })
        .unwrap();
    assert!(!rep_missing.valid);
    assert!(
        rep_missing.errors.iter().any(|e| e.contains("[SAT-XSD]")),
        "expected [SAT-XSD] error, got: {:?}",
        rep_missing.errors
    );

    // ------------------------------------------------------------------------
    // B. Germany XRechnung 3.0 OASIS UBL 2.1 XML (Real xmllint XSD + EN 16931 Schematron)
    // ------------------------------------------------------------------------
    let de_pack = build_de_eu_pack();
    let de_inv = TaxInvoice {
        invoice_id: "XR-ADV-2026-001".into(),
        company: CompanyCode::new("DE01"),
        series: "DE".into(),
        folio: "401".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: d(2026, 6, 15)
            .and_time(NaiveTime::from_hms_opt(10, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2026, 7, 15),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: de_seller_tax_info(),
        buyer: PartyTaxInfo {
            legal_name: "Stuttgart Kranbau Automation AG".into(),
            tax_id: "DE987654321".into(),
            country_iso2: "DE".into(),
            postal_code: "70173".into(),
            state: "BW".into(),
            city: "Stuttgart".into(),
            street: "Koenigstrasse 42".into(),
            tax_regime: None,
            email: Some("ap@kranbau.example".into()),
            electronic_address: Some("04011000-12345-03".into()),
            electronic_scheme: Some("0204".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some("04011000-12345-03".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-CR-4P-400A"),
            description: "4-Pole 400A Conductor Rail Assembly".into(),
            quantity: dec(4),
            unit: Unit::Ea,
            unit_price: dec(2_500),
            line_total: dec(10_000),
            commodity_code: Some("26121600".into()),
            tax_category: "S".into(),
            tax_rate: Decimal::new(19, 2),
            tax_amount: dec(1_900),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec(10_000),
        tax_total: dec(1_900),
        withholding_total: Decimal::ZERO,
        grand_total: dec(11_900),
        reference_po: Some("PO-STG-77".into()),
        reference_so: Some("SO-DE-401".into()),
        wbs_id: None,
        partner_company: None,
    };

    let de_art = de_pack
        .generate_einvoice_with_profile(&de_inv, EuEInvoiceProfile::XRechnung30)
        .unwrap();
    let de_xml = String::from_utf8(de_art.content.clone()).unwrap();
    let de_dir = schemas_dir().join("de");
    let de_catalog = de_dir.join("catalog.xml");
    let ubl_xsd = de_dir.join("ubl/maindoc/UBL-Invoice-2.1.xsd");
    let en16931_sch = de_dir.join("schematron/en16931-ubl-xpath1.sch");

    // Verify clean baseline passes xmllint XSD + EN 16931 Schematron + validate_artifact
    assert!(validate_xsd(de_xml.as_bytes(), &ubl_xsd, &de_catalog).unwrap().valid);
    assert!(validate_schematron(de_xml.as_bytes(), &en16931_sch, &de_catalog).unwrap().valid);
    let de_base_rep = de_pack.validate_artifact(&de_art).unwrap();
    assert!(de_base_rep.valid, "baseline XRechnung must pass: {:?}", de_base_rep.errors);

    // Tamper B1: Swap UBL 2.1 element order (`<cbc:ID>` and `<cbc:IssueDate>`) -> xmllint UBL XSD MUST FAIL!
    let id_el = "<cbc:ID>XR-ADV-2026-001</cbc:ID>";
    let date_el = "<cbc:IssueDate>2026-06-15</cbc:IssueDate>";
    let id_pos = de_xml.find(id_el).expect("find cbc:ID");
    let date_pos = de_xml.find(date_el).expect("find cbc:IssueDate");
    assert!(id_pos < date_pos);
    let ubl_swapped = de_xml
        .replacen(id_el, "__PLACEHOLDER_DATE__", 1)
        .replacen(date_el, id_el, 1)
        .replacen("__PLACEHOLDER_DATE__", date_el, 1);
    let ubl_xsd_fail = validate_xsd(ubl_swapped.as_bytes(), &ubl_xsd, &de_catalog).unwrap();
    assert!(
        !ubl_xsd_fail.valid,
        "direct xmllint --schema UBL-Invoice-2.1.xsd MUST FAIL when element order is swapped"
    );
    let de_swap_rep = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: ubl_swapped.into_bytes(),
            ..de_art.clone()
        })
        .unwrap();
    assert!(!de_swap_rep.valid);
    assert!(
        de_swap_rep.errors.iter().any(|e| e.contains("[XSD]")),
        "expected [XSD] error for swapped UBL elements, got: {:?}",
        de_swap_rep.errors
    );

    // Tamper B2a: Bad non-ISO-4217 currency code (`EUR` -> `EURO`) -> direct xmllint EN 16931 Schematron [BR-05] MUST FAIL!
    let ubl_bad_ccy_len = de_xml.replacen(
        "<cbc:DocumentCurrencyCode>EUR</cbc:DocumentCurrencyCode>",
        "<cbc:DocumentCurrencyCode>EURO</cbc:DocumentCurrencyCode>",
        1,
    );
    assert_ne!(ubl_bad_ccy_len, de_xml);
    let sch_ccy_fail =
        validate_schematron(ubl_bad_ccy_len.as_bytes(), &en16931_sch, &de_catalog).unwrap();
    assert!(
        !sch_ccy_fail.valid,
        "direct xmllint --schematron EN 16931 MUST FAIL [BR-05] on bad currency code 'EURO'"
    );
    let de_ccy_rep = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: ubl_bad_ccy_len.into_bytes(),
            ..de_art.clone()
        })
        .unwrap();
    assert!(!de_ccy_rep.valid);
    assert!(
        de_ccy_rep.errors.iter().any(|e| e.contains("[Schematron]")),
        "expected [Schematron] error on bad currency 'EURO', got: {:?}",
        de_ccy_rep.errors
    );

    // Tamper B2b: Mismatched 3-letter currency (`EUR` -> `USD` in DocumentCurrencyCode only) ->
    // EN 16931 semantic validator MUST FAIL [PEPPOL-EN16931-R051]!
    let ubl_mismatch_ccy = de_xml.replacen(
        "<cbc:DocumentCurrencyCode>EUR</cbc:DocumentCurrencyCode>",
        "<cbc:DocumentCurrencyCode>USD</cbc:DocumentCurrencyCode>",
        1,
    );
    let de_mismatch_rep = de_pack
        .validate_artifact(&ComplianceArtifact {
            content: ubl_mismatch_ccy.into_bytes(),
            ..de_art.clone()
        })
        .unwrap();
    assert!(!de_mismatch_rep.valid);
    assert!(
        de_mismatch_rep
            .errors
            .iter()
            .any(|e| e.contains("PEPPOL-EN16931-R051")),
        "expected PEPPOL-EN16931-R051 mismatch error, got: {:?}",
        de_mismatch_rep.errors
    );

    // Tamper B2c: Strip XRechnung mandatory <cbc:BuyerReference> (passes UBL XSD, fails EN 16931 Schematron [BR-DE-15]!)
    let ubl_no_leitweg = de_xml.replacen(
        "<cbc:BuyerReference>04011000-12345-03</cbc:BuyerReference>",
        "",
        1,
    );
    assert_ne!(ubl_no_leitweg, de_xml);
    let sch_br_de_15 =
        validate_schematron(ubl_no_leitweg.as_bytes(), &en16931_sch, &de_catalog).unwrap();
    assert!(
        !sch_br_de_15.valid,
        "direct xmllint --schematron MUST FAIL [BR-DE-15] when XRechnung BuyerReference is stripped"
    );

    // ------------------------------------------------------------------------
    // C. Germany GoBD / GDPdU `index.xml` (Real xmllint --dtdvalid gdpdu-01-08-2002.dtd)
    // ------------------------------------------------------------------------
    let gobd_req = GobdExportRequest {
        company: CompanyCode::new("DE01"),
        supplier_name: "VoltTrack Motion Systems GmbH".into(),
        supplier_location: "Weil am Rhein, DE".into(),
        comment: "Adversarial DTD Compliance Check".into(),
        period_from: d(2026, 1, 1),
        period_to: d(2026, 12, 31),
        journal_entries: vec![JournalEntry {
            id: "JE-GOBD-01".into(),
            company: CompanyCode::new("DE01"),
            posting_date: d(2026, 6, 15),
            document_date: d(2026, 6, 15),
            period: FiscalPeriod::new(2026, 6).unwrap(),
            reference: "XR-ADV-2026-001".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: "accountant-de".into(),
            lines: vec![
                JournalLine::debit(accounts::ACCOUNTS_RECEIVABLE, dec(11_900), Currency::EUR, "AR"),
                JournalLine::credit(accounts::PRODUCT_REVENUE, dec(10_000), Currency::EUR, "Rev"),
                JournalLine::credit(accounts::TAX_PAYABLE, dec(1_900), Currency::EUR, "USt 19%"),
            ],
        }],
        accounts: vec![GobdAccountRow {
            account_code: accounts::ACCOUNTS_RECEIVABLE.into(),
            account_name: "Forderungen".into(),
            account_type: "asset".into(),
            skr_class: "1400".into(),
        }],
        customers: vec![GobdPartnerRow {
            id: "CUST-DE-01".into(),
            legal_name: "Stuttgart Kranbau Automation AG".into(),
            vat_id: "DE987654321".into(),
            country_iso2: "DE".into(),
            postal_code: "70173".into(),
            city: "Stuttgart".into(),
            street: "Koenigstrasse 42".into(),
        }],
        vendors: vec![],
        stock_movements: vec![],
    };

    let gobd_bundle = de_pack.generate_gobd_export(&gobd_req).unwrap();
    let gobd_dtd = de_dir.join("gobd/gdpdu-01-08-2002.dtd");
    assert!(
        gobd_bundle.validation.valid,
        "baseline GoBD index.xml must pass DTD: {:?}",
        gobd_bundle.validation.errors
    );
    assert!(
        validate_dtd(gobd_bundle.index_xml.as_bytes(), &gobd_dtd, &de_catalog)
            .unwrap()
            .valid
    );

    // Tamper C1: Corrupt GoBD `index.xml` by injecting undeclared element -> xmllint --dtdvalid MUST FAIL!
    let gobd_corrupt = gobd_bundle.index_xml.replacen(
        "</DataSet>",
        "  <TamperedAuditOverride>bypass</TamperedAuditOverride>\n</DataSet>",
        1,
    );
    assert_ne!(gobd_corrupt, gobd_bundle.index_xml);
    let dtd_fail = validate_dtd(gobd_corrupt.as_bytes(), &gobd_dtd, &de_catalog).unwrap();
    assert!(
        !dtd_fail.valid,
        "direct xmllint --dtdvalid gdpdu-01-08-2002.dtd MUST FAIL on corrupted GoBD index.xml"
    );
    let gobd_rep_fail = de_pack
        .validate_gobd_index_xml(gobd_corrupt.as_bytes())
        .unwrap();
    assert!(!gobd_rep_fail.valid);

    println!(
        "[TEST 2 PASS] Adversarial Statutory Compliance Tampering Rejection: CFDI 1-cent/Folio OpenSSL CSD + PAC UUID + cfdv40.xsd missing-attr + UBL swapped-order XSD + EN16931 bad-currency Schematron + GoBD DTD corruption ALL cleanly rejected"
    );
}

// ============================================================================
// Test 3 — 16-Thread Concurrent Workspace Store Hammer
// ============================================================================

#[test]
fn test3_concurrent_16_thread_tenant_db_hammer() {
    const NUM_THREADS: usize = 16;
    const JOURNALS_PER_THREAD: usize = 10;
    const CAS_UPDATES_PER_THREAD: usize = 3;

    let tmp = TempDir::new().expect("temp dir for sqlite hammer");
    let db_path = tmp.path().join("workspace.sqlite");
    let store = Arc::new(TenantDb::open(&db_path).expect("open TenantDb"));
    let admin = Arc::new(Actor::system_admin("hammer-admin"));

    // Build shared LedgerPolicy with 16 dedicated per-thread parts + 1 shared pool part
    let mut base_policy = LedgerPolicy::new(Currency::USD)
        .with_writer("hammer-writer")
        .with_company_currency("US01", Currency::USD);
    base_policy.register_part(PartValuationConfig::new(
        "VT-SHARED-POOL",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    for t in 0..NUM_THREADS {
        let method = match t % 3 {
            0 => ValuationMethod::Fifo,
            1 => ValuationMethod::MovingAverage,
            _ => ValuationMethod::StandardCost {
                standard_unit_cost: dec(100),
            },
        };
        base_policy.register_part(PartValuationConfig::new(
            format!("VT-STRESS-{t:02}"),
            Unit::Ea,
            method,
            InventoryClass::Raw,
            Currency::USD,
        ));
    }
    let policy = Arc::new(base_policy);

    let start_barrier = Arc::new(Barrier::new(NUM_THREADS));
    let race_barrier = Arc::new(Barrier::new(NUM_THREADS));
    let race_wins = Arc::new(AtomicUsize::new(0));
    let race_conflicts = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::with_capacity(NUM_THREADS);
    for t in 0..NUM_THREADS {
        let store = Arc::clone(&store);
        let admin = Arc::clone(&admin);
        let policy = Arc::clone(&policy);
        let start_barrier = Arc::clone(&start_barrier);
        let race_barrier = Arc::clone(&race_barrier);
        let race_wins = Arc::clone(&race_wins);
        let race_conflicts = Arc::clone(&race_conflicts);

        handles.push(thread::spawn(move || {
            let fin = FinanceEngine::new(format!("thread-{t:02}"));
            let part_id = format!("VT-STRESS-{t:02}");
            let wo_id = format!("WO-HAMMER-{t:02}");

            // Synchronize all 16 OS threads so contention hits at exact peak!
            start_barrier.wait();

            // 1. Concurrent balanced Universal Journal postings (10 per thread = 160 total)
            for k in 0..JOURNALS_PER_THREAD {
                let amount = Decimal::new((1000 + (t * 37 + k * 13)) as i64 * 100 + 25, 2);
                let je = JournalEntry {
                    id: format!("JE-HAMMER-T{t:02}-{k:02}"),
                    company: CompanyCode::new("US01"),
                    posting_date: d(2026, 4, ((k % 25) + 1) as u32),
                    document_date: d(2026, 4, ((k % 25) + 1) as u32),
                    period: FiscalPeriod::new(2026, 4).unwrap(),
                    reference: format!("REF-T{t:02}-{k:02}"),
                    source_event_id: None,
                    reverses_entry_id: None,
                    posted_by: admin.id.clone(),
                    lines: vec![
                        JournalLine::debit(
                            accounts::CASH,
                            amount,
                            Currency::USD,
                            format!("Thread {t} cash inflow #{k}"),
                        ),
                        JournalLine::credit(
                            accounts::PRODUCT_REVENUE,
                            amount,
                            Currency::USD,
                            format!("Thread {t} revenue #{k}"),
                        ),
                    ],
                };
                fin.post_journal(&*store, &admin, je)
                    .unwrap_or_else(|e| panic!("thread {t} post_journal {k} failed: {e}"));
            }

            // 2. Concurrent stock movements (receipt -> WO issue -> sales delivery on thread part
            //    + concurrent receipt onto shared part VT-SHARED-POOL)
            let gr = MovementRequest::goods_receipt_po(
                "US01",
                "US-01",
                "RAW",
                part_id.as_str(),
                Qty::new(dec(50), Unit::Ea),
                dec(105), // triggers PPV on StandardCost threads!
                d(2026, 4, 2),
                format!("PO-HAMMER-T{t:02}"),
            );
            LedgerService::post_movement(&*store, &admin, &policy, gr)
                .unwrap_or_else(|e| panic!("thread {t} GR failed: {e}"));

            let gi = MovementRequest::goods_issue_to_order(
                "US01",
                "US-01",
                "RAW",
                part_id.as_str(),
                Qty::new(dec(20), Unit::Ea),
                d(2026, 4, 5),
                wo_id.as_str(),
            );
            LedgerService::post_movement(&*store, &admin, &policy, gi)
                .unwrap_or_else(|e| panic!("thread {t} GI failed: {e}"));

            let deliv = MovementRequest::sales_delivery(
                "US01",
                "US-01",
                "RAW",
                part_id.as_str(),
                Qty::new(dec(10), Unit::Ea),
                d(2026, 4, 8),
                format!("SO-HAMMER-T{t:02}"),
            );
            LedgerService::post_movement(&*store, &admin, &policy, deliv)
                .unwrap_or_else(|e| panic!("thread {t} delivery failed: {e}"));

            // All 16 threads concurrently receive into the exact same shared part. A receipt can
            // lose the race more times than the ledger's own retries cover; it then gets a
            // ConcurrencyConflict, nothing is written, and it posts again.
            loop {
                let shared_gr = MovementRequest::goods_receipt_po(
                    "US01",
                    "US-01",
                    "RAW",
                    "VT-SHARED-POOL",
                    Qty::new(dec(5), Unit::Ea),
                    dec(42),
                    d(2026, 4, 10),
                    format!("PO-SHARED-T{t:02}"),
                );
                match LedgerService::post_movement(&*store, &admin, &policy, shared_gr) {
                    Ok(_) => break,
                    Err(ErpError::ConcurrencyConflict { .. }) => continue,
                    Err(other) => panic!("thread {t} shared GR failed: {other}"),
                }
            }

            // 3. Exact 16-way optimistic-concurrency race on the SAME aggregate version 0!
            race_barrier.wait();
            let race_ev = EventEnvelope::new(
                "US01",
                Some(PlantId::new("US-01")),
                &admin.id,
                format!("thread-{t:02}"),
                "eco",
                "ECO-RACE-001",
                "eco.approved",
                json!({ "winner_thread": t }),
            );
            match store.append_expected("eco", "ECO-RACE-001", 0, &[race_ev]) {
                Ok(appended) => {
                    assert_eq!(appended.len(), 1);
                    race_wins.fetch_add(1, Ordering::SeqCst);
                }
                Err(ErpError::ConcurrencyConflict {
                    aggregate,
                    expected,
                    actual,
                }) => {
                    assert_eq!(aggregate, "eco:ECO-RACE-001");
                    assert_eq!(expected, 0);
                    assert_eq!(actual, 1);
                    race_conflicts.fetch_add(1, Ordering::SeqCst);
                }
                Err(other) => panic!("unexpected error in append_expected race on thread {t}: {other}"),
            }

            // 4. Multi-round optimistic-concurrency CAS retry loop (16 threads x 3 commits = 48)
            for round in 0..CAS_UPDATES_PER_THREAD {
                loop {
                    let cur_ver = store
                        .query(&EventFilter {
                            aggregate_type: Some("counter".into()),
                            aggregate_id: Some("CAS-HAMMER".into()),
                            ..Default::default()
                        })
                        .expect("query CAS version")
                        .len() as u64;
                    let ev = EventEnvelope::new(
                        "US01",
                        Some(PlantId::new("US-01")),
                        &admin.id,
                        format!("thread-{t:02}"),
                        "counter",
                        "CAS-HAMMER",
                        "counter.incremented",
                        json!({ "thread": t, "round": round, "version": cur_ver + 1 }),
                    );
                    match store.append_expected("counter", "CAS-HAMMER", cur_ver, &[ev]) {
                        Ok(appended) => {
                            assert_eq!(appended.len(), 1);
                            break;
                        }
                        Err(ErpError::ConcurrencyConflict { .. }) => continue,
                        Err(other) => panic!("unexpected CAS error on thread {t}: {other}"),
                    }
                }
            }
        }));
    }

    // Join all 16 OS threads — assert ZERO panics or SQLite lock/busy errors!
    for (idx, h) in handles.into_iter().enumerate() {
        h.join()
            .unwrap_or_else(|e| panic!("worker thread {idx} panicked: {e:?}"));
    }

    // Verify exact optimistic-concurrency conflict detection: 1 winner, 15 conflicts!
    assert_eq!(race_wins.load(Ordering::SeqCst), 1, "exactly 1 thread must win version 0");
    assert_eq!(
        race_conflicts.load(Ordering::SeqCst),
        NUM_THREADS - 1,
        "exactly 15 threads must receive ConcurrencyConflict"
    );

    let eco_events = store
        .query(&EventFilter {
            aggregate_type: Some("eco".into()),
            aggregate_id: Some("ECO-RACE-001".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(eco_events.len(), 1);

    let cas_events = store
        .query(&EventFilter {
            aggregate_type: Some("counter".into()),
            aggregate_id: Some("CAS-HAMMER".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(cas_events.len(), NUM_THREADS * CAS_UPDATES_PER_THREAD);

    // Verify ZERO lost events:
    // Per thread: 10 journals + 4 stock movements * 2 events (stock + paired journal) = 18 events
    // Plus 1 ECO winner + 48 CAS commits = 16*18 + 1 + 48 = 337 events exact!
    let expected_total_events =
        NUM_THREADS * (JOURNALS_PER_THREAD + 4 * 2) + 1 + NUM_THREADS * CAS_UPDATES_PER_THREAD;
    let actual_total_events = store.export_snapshot().unwrap().len();
    assert_eq!(
        actual_total_events, expected_total_events,
        "lost events detected under 16-thread concurrency"
    );
    assert_eq!(store.latest_seq().unwrap() as usize, expected_total_events);

    // Verify exact 0.00 accounting invariants & subledger-to-GL reconciliation!
    let us01 = CompanyCode::new("US01");
    let verifier = FinanceEngine::new("hammer-verifier");
    let tb = verifier
        .trial_balance(&*store, &us01, d(2026, 12, 31))
        .unwrap();
    assert!(tb.is_balanced);
    assert_eq!(
        tb.total_debits, tb.total_credits,
        "TB DR ({}) != CR ({})",
        tb.total_debits, tb.total_credits
    );

    let bs = verifier
        .balance_sheet(&*store, &us01, d(2026, 12, 31))
        .unwrap();
    assert!(bs.is_balanced);
    assert_eq!(bs.total_assets, bs.total_liabilities + bs.total_equity);

    let ledger = StockLedger::project(&*store, &us01).unwrap();
    let rec = ledger.reconcile();
    assert!(
        rec.is_reconciled && rec.difference.is_zero(),
        "subledger ({}) != inventory GL ({}) diff={}",
        rec.subledger_total_value,
        rec.gl_inventory_total,
        rec.difference
    );

    // Shared pool part must reflect exact sum of all 16 concurrent receipts (16 * 5 = 80 EA, $3,360.00)
    let shared_summary = ledger.part_summary(&PartId::new("VT-SHARED-POOL"));
    assert_eq!(shared_summary.unrestricted, dec((NUM_THREADS * 5) as i64));
    assert_eq!(shared_summary.total_value, dec((NUM_THREADS * 5 * 42) as i64));

    println!(
        "[TEST 3 PASS] 16-Thread TenantDb Hammer: {} events committed (0 lost, 0 panics, 1 winner / 15 conflicts on ECO-RACE-001, 48/48 CAS commits), TB DR=CR={} USD, Subledger=GL={} USD (diff=0.00)",
        actual_total_events, tb.total_debits, rec.subledger_total_value
    );
}

// ============================================================================
// Test 4 — Multi-Entity Chaos Shock Replay on Forked Live VoltTrack Workspace
// ============================================================================

#[test]
fn test4_multi_entity_chaos_shock_replay_on_live_volttrack_fork() {
    let fallback_tmp;
    let workspace_dir = if let Some(live) = live_volttrack_workspace()
        && live.join("fiscal-year.sqlite").is_file()
        && live.join("state/erp_state.json").is_file()
    {
        live
    } else {
        fallback_tmp = TempDir::new().expect("fallback VoltTrack temp workspace");
        run_simulation(&SimulationConfig::new(fallback_tmp.path()))
            .expect("generate fallback VoltTrack workspace");
        fallback_tmp.path().to_path_buf()
    };

    let sqlite_path = workspace_dir.join("fiscal-year.sqlite");
    let state_json = fs::read_to_string(workspace_dir.join("state/erp_state.json"))
        .expect("read state/erp_state.json");
    let state: ErpStateSnapshot =
        serde_json::from_str(&state_json).expect("parse ErpStateSnapshot");

    // 1. Open the parent store and capture its full baseline snapshot before the fork
    let parent = TenantDb::open(&sqlite_path).expect("open parent fiscal-year.sqlite");
    let parent_seq_before = parent.latest_seq().unwrap();
    let parent_events_before = parent.export_snapshot().unwrap();
    assert!(
        parent_events_before.len() >= 100,
        "expected full FY2026 event history in parent, got {}",
        parent_events_before.len()
    );

    let fin = FinanceEngine::new("chaos-shock");
    let fy26_start = d(2026, 1, 1);
    let fy26_end = d(2026, 12, 31);
    let companies = [
        CompanyCode::new("US01"),
        CompanyCode::new("DE01"),
        CompanyCode::new("MX01"),
    ];

    let parent_tb_before: BTreeMap<_, _> = companies
        .iter()
        .map(|co| (co.clone(), fin.trial_balance(&parent, co, fy26_end).unwrap()))
        .collect();
    let parent_bs_before: BTreeMap<_, _> = companies
        .iter()
        .map(|co| (co.clone(), fin.balance_sheet(&parent, co, fy26_end).unwrap()))
        .collect();
    let parent_stock_before: BTreeMap<_, _> = companies
        .iter()
        .map(|co| (co.clone(), StockLedger::project(&parent, co).unwrap()))
        .collect();

    let baseline_cons = fin
        .consolidate_group(
            &parent,
            &companies,
            Currency::USD,
            &state.fx_table,
            fy26_start,
            fy26_end,
        )
        .unwrap();
    assert!(baseline_cons.balance_sheet.is_balanced);

    // 2. Fork parent store into an isolated InMemoryEventStore branch
    let forked = InMemoryEventStore::fork_from(&parent).expect("fork_from parent fiscal-year.sqlite");
    assert_eq!(forked.latest_seq().unwrap(), parent_seq_before);
    assert_eq!(forked.export_snapshot().unwrap().len(), parent_events_before.len());

    let admin = Actor::system_admin("chaos-commander");

    // 3. Chaos Shock #1: Emergency Rush Order (+25 VT-MCR-600-ATEX) + 21-day Lead-Time Shock
    //    on VT-MOTOR-IEC132 + WC-US-ASM outage via branchable WhatIfScenario!
    let routings_map = state
        .routings
        .iter()
        .map(|r| (r.part_id.clone(), r.clone()))
        .collect();
    let open_wos = state
        .work_orders
        .iter()
        .filter(|wo| wo.status.is_open_for_scheduling())
        .cloned()
        .collect();
    let aps_cfg = ApsConfig::new(state.work_centers.clone(), routings_map, open_wos);

    let rush_due = state.mrp_input.planning_date + chrono::Duration::days(7);
    let what_if = WhatIfScenario::new("FY2027 Emergency Rush + 21d Motor Lead Shock", state.mrp_input.clone())
        .with_aps(aps_cfg)
        .add_rush_order(IndependentDemand {
            id: "SO-CHAOS-RUSH-999".into(),
            part_id: PartId::new("VT-MCR-600-ATEX"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: rush_due,
            qty: dec(25),
        })
        .spike_lead_time("VT-MOTOR-IEC132", 21)
        .add_work_center_outage(
            "WC-US-ASM",
            state.mrp_input.planning_date + chrono::Duration::days(1),
            state.mrp_input.planning_date + chrono::Duration::days(5),
            0,
        )
        .run_with_store_fork(&forked)
        .expect("run chaos WhatIfScenario on forked store");

    assert!(
        what_if.diff.delta_spend > Decimal::ZERO,
        "emergency rush + lead-time shock must increase planned spend"
    );
    assert!(
        !what_if.diff.new_shortages.is_empty() || !what_if.diff.delayed_root_orders.is_empty(),
        "expected shortage or delayed root order under emergency rush + 21d lead shock"
    );

    // 4. Chaos Shock #2: Expedited emergency air-freight receipt & EUR vendor invoice on forked branch
    let shock_date = d(2027, 1, 15);
    let mut shock_policy = LedgerPolicy::new(Currency::USD)
        .with_writer("chaos-branch")
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("DE01", Currency::EUR)
        .with_company_currency("MX01", Currency::MXN);
    shock_policy.register_part(PartValuationConfig::new(
        "VT-MOTOR-IEC132-AIR",
        Unit::Ea,
        ValuationMethod::StandardCost {
            standard_unit_cost: dec(1_150),
        },
        InventoryClass::Raw,
        Currency::USD,
    ));

    let rush_gr = MovementRequest::goods_receipt_po(
        "US01",
        "US-01",
        "RAW",
        "VT-MOTOR-IEC132-AIR",
        Qty::new(dec(10), Unit::Ea),
        dec(1_450), // emergency air-freight premium -> $3,000 unfavorable PPV
        shock_date,
        "PO-CHAOS-AIR-01",
    );
    let rush_posted = LedgerService::post_movement(&forked, &admin, &shock_policy, rush_gr)
        .expect("post expedited air-freight receipt on fork");

    // Post an open foreign-currency (EUR) rush vendor AP invoice on US01 at 1 EUR = 1.10 USD
    let eur_ap_inv = TaxInvoice {
        invoice_id: "AP-CHAOS-EUR-01".into(),
        company: CompanyCode::new("US01"),
        series: "AP".into(),
        folio: "9901".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: shock_date
            .and_time(NaiveTime::from_hms_opt(12, 0, 0).unwrap())
            .and_utc(),
        due_date: d(2027, 2, 14),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::new(110, 2),
        seller: de_seller_tax_info(),
        buyer: us_seller_tax_info(),
        payment_terms: "Net 30".into(),
        payment_method: "WIRE".into(),
        payment_form: "03".into(),
        buyer_reference: None,
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-MOTOR-IEC132"),
            description: "Emergency Expedited IEC132 Motor Batch".into(),
            quantity: dec(10),
            unit: Unit::Ea,
            unit_price: dec(1_200),
            line_total: dec(12_000),
            commodity_code: None,
            tax_category: "E".into(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec(12_000),
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: dec(12_000),
        reference_po: Some("PO-CHAOS-AIR-01".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let ap_posted = fin
        .post_ap_invoice(&forked, &admin, &eur_ap_inv, Currency::USD, None)
        .expect("post EUR AP invoice on fork");

    // 5. Chaos Shock #3: Severe Currency Swing on 2027-01-31 (EUR/USD +20% to 1.32, MXN/USD -24% to 0.044)
    let shock_fx_date = d(2027, 1, 31);
    let mut shocked_fx = state.fx_table.clone();
    shocked_fx
        .insert(FxRate {
            from: Currency::EUR,
            to: Currency::USD,
            rate: Decimal::new(132, 2),
            as_of: shock_fx_date,
            source: "CHAOS-FX-SHOCK".into(),
        })
        .unwrap();
    shocked_fx
        .insert(FxRate {
            from: Currency::USD,
            to: Currency::EUR,
            rate: Decimal::new(7576, 4),
            as_of: shock_fx_date,
            source: "CHAOS-FX-SHOCK".into(),
        })
        .unwrap();
    shocked_fx
        .insert(FxRate {
            from: Currency::MXN,
            to: Currency::USD,
            rate: Decimal::new(44, 3),
            as_of: shock_fx_date,
            source: "CHAOS-FX-SHOCK".into(),
        })
        .unwrap();

    let fx_reval = fin
        .revalue_foreign_balances(
            &forked,
            &admin,
            &CompanyCode::new("US01"),
            shock_fx_date,
            &shocked_fx,
            false,
        )
        .expect("revalue open EUR AP under currency swing");
    assert!(
        fx_reval.net_unrealized_gain_loss < Decimal::ZERO,
        "EUR strengthening 1.10 -> 1.32 on open EUR AP payable must book unrealized FX loss, got {}",
        fx_reval.net_unrealized_gain_loss
    );
    let fx_reval_entry_id = fx_reval
        .revaluation_journal
        .as_ref()
        .expect("expected FX revaluation journal entry")
        .entry
        .id
        .clone();

    let shocked_cons = fin
        .consolidate_group(
            &forked,
            &companies,
            Currency::USD,
            &shocked_fx,
            fy26_start,
            shock_fx_date,
        )
        .expect("consolidated group under chaos currency swing");
    assert!(shocked_cons.balance_sheet.is_balanced);
    assert!(shocked_cons.balance_sheet.balance_difference.is_zero());
    assert_ne!(
        shocked_cons.balance_sheet.cta_total,
        baseline_cons.balance_sheet.cta_total,
        "severe currency swing must move consolidated CTA (3200)"
    );

    // 6. Chaos Shock #4: Full Reversal on forked branch (reverse stock movement + AP & FX journals)
    let rev_date = d(2027, 2, 1);
    LedgerService::reverse_movement(
        &forked,
        &admin,
        rush_posted.stock_event_id,
        "Abort chaos emergency air-freight order",
        rev_date,
    )
    .expect("reverse emergency stock movement on fork");
    fin.reverse_journal(&forked, &admin, &fx_reval_entry_id, rev_date)
        .expect("reverse FX shock revaluation journal on fork");
    fin.reverse_journal(&forked, &admin, &ap_posted.journal.entry.id, rev_date)
        .expect("reverse EUR AP invoice journal on fork");

    // Verify forked branch STILL maintains exact 0.00 invariants AFTER shocks + reversals!
    let fork_seq_after = forked.latest_seq().unwrap();
    assert!(
        fork_seq_after > parent_seq_before + 6,
        "fork must contain shock + reversal events (parent={parent_seq_before}, fork={fork_seq_after})"
    );
    for co in &companies {
        let tb = fin.trial_balance(&forked, co, rev_date).unwrap();
        assert!(tb.is_balanced && tb.total_debits == tb.total_credits);
        let bs = fin.balance_sheet(&forked, co, rev_date).unwrap();
        assert!(bs.is_balanced && bs.total_assets == bs.total_liabilities + bs.total_equity);
        let rec = StockLedger::project(&forked, co).unwrap().reconcile();
        assert!(
            rec.is_reconciled && rec.difference.is_zero(),
            "forked {co} stock-to-GL drifted after shock+reversal: diff={}",
            rec.difference
        );
    }

    // 7. Isolation: the parent `fiscal-year.sqlite` is untouched
    assert_eq!(
        parent.latest_seq().unwrap(),
        parent_seq_before,
        "parent fiscal-year.sqlite latest_seq mutated during forked chaos shock!"
    );
    assert_eq!(
        parent.export_snapshot().unwrap(),
        parent_events_before,
        "parent fiscal-year.sqlite events mutated during forked chaos shock!"
    );
    drop(parent);

    // Reopen fresh from disk and assert byte-exact equality with pre-fork baseline!
    let parent_reopened = TenantDb::open(&sqlite_path).unwrap();
    assert_eq!(parent_reopened.latest_seq().unwrap(), parent_seq_before);
    assert_eq!(parent_reopened.export_snapshot().unwrap(), parent_events_before);
    for co in &companies {
        assert_eq!(
            fin.trial_balance(&parent_reopened, co, fy26_end).unwrap(),
            parent_tb_before[co],
            "parent {co} TrialBalance mutated!"
        );
        assert_eq!(
            fin.balance_sheet(&parent_reopened, co, fy26_end).unwrap(),
            parent_bs_before[co],
            "parent {co} BalanceSheet mutated!"
        );
        assert_eq!(
            StockLedger::project(&parent_reopened, co).unwrap(),
            parent_stock_before[co],
            "parent {co} StockLedger mutated!"
        );
    }

    println!(
        "[TEST 4 PASS] Multi-Entity Chaos Shock Replay on Forked Live VoltTrack Workspace: parent untouched ({} events), fork executed rush+21d-lead-shock (delta_spend=+${}) + EUR->1.32 FX shock (unrealized_fx={} USD, CTA {} -> {}) + full reversal ({} fork events, 0.00 drift)",
        parent_seq_before,
        what_if.diff.delta_spend,
        fx_reval.net_unrealized_gain_loss,
        baseline_cons.balance_sheet.cta_total,
        shocked_cons.balance_sheet.cta_total,
        fork_seq_after
    );
}
