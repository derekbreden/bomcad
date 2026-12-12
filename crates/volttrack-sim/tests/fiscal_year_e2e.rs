use std::fs;

use bomcad_ecm::EcoStatus;
use bomcad_erp_core::{
    CompanyCode, Currency, EventStore, FiscalPeriod, PeriodStatus, SqliteWalServerStore, accounts,
};
use bomcad_eto::MilestoneStatus;
use bomcad_finance::{FinanceEngine, IntercompanyCategory};
use bomcad_io::LoadOptions;
use bomcad_ledger::StockLedger;
use bomcad_mrp::run_mrp;
use bomcad_sap_bridge::AnomalyCategory;
use bomcad_volttrack_sim::{ErpStateSnapshot, SimulationConfig, run_simulation};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use tempfile::TempDir;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

#[test]
fn volttrack_12_month_fiscal_year_digital_twin_e2e() {
    let tmp = TempDir::new().expect("create temp workspace");
    let out_dir = tmp.path().to_path_buf();

    // 1. Run the complete 12-month 3-plant simulation
    let report = run_simulation(&SimulationConfig::new(&out_dir))
        .expect("VoltTrack 12-month fiscal-year simulation succeeds");

    println!(
        "\n[VOLTTRACK FY2026 E2E] events={} entities={} eliminations={} compliance={}/{} sap_anomalies={}",
        report.summary.total_events,
        report.entity_summaries.len(),
        report.summary.intercompany_eliminations_count,
        report.summary.compliance_passed,
        report.summary.compliance_total,
        report.summary.sap_anomalies_detected,
    );

    // 2. Verify all 7 real watertight 3D .mesh files exist & load cleanly via bomcad-io
    let expected_meshes = [
        "cad/vt-mcr-valid.mesh",
        "cad/vt-mcr-clash.mesh",
        "cad/vt-conductor-rail.mesh",
        "cad/vt-festoon-trolley.mesh",
        "cad/vt-eco-bracket-before.mesh",
        "cad/vt-eco-bracket-after.mesh",
        "cad/hsm-dispenser-valid.mesh",
    ];
    for rel in expected_meshes {
        let full = out_dir.join(rel);
        assert!(full.exists(), "missing required 3D mesh {rel}");
        let meta = fs::metadata(&full).unwrap();
        assert!(meta.len() > 200, "mesh {rel} unexpectedly small ({} bytes)", meta.len());
        let scene = bomcad_io::load(&full, &LoadOptions::default())
            .unwrap_or_else(|e| panic!("bomcad_io failed to load {rel}: {e}"));
        assert!(
            !scene.solids.is_empty(),
            "mesh {rel} loaded with zero solids"
        );
    }

    // 3. Verify bomcad.toml and parts.json open cleanly in native bomcad-project (for bomcad serve + Bomcad.app)
    let project = bomcad_project::Project::open(&out_dir, &bomcad_project::Options::default())
        .expect("bomcad-project must open generated VoltTrack workspace");
    assert!(
        project.problems.is_empty(),
        "bomcad-project reported manifest/catalog problems: {:#?}",
        project.problems
    );
    assert_eq!(project.config.scenes.len(), 7, "expected all 7 scenes registered in bomcad.toml");
    assert!(project.parts.len() >= 10, "expected full catalog in parts.json");

    // 4. Reload state/erp_state.json from disk and verify SERVER-API-CONTRACT §3 canonical schema
    let state_path = out_dir.join("state/erp_state.json");
    assert!(state_path.exists(), "missing state/erp_state.json");
    let raw_state_text = fs::read_to_string(&state_path).unwrap();
    let raw_json: serde_json::Value = serde_json::from_str(&raw_state_text).unwrap();
    for key in [
        "schema_version",
        "workspace_name",
        "fiscal_year",
        "companies",
        "plants",
        "fx_table",
        "valuation_policies",
        "work_centers",
        "routings",
        "work_orders",
        "vendors",
        "purchase_orders",
        "mrp_input",
        "eto_projects",
        "sales_orders",
        "transfer_lanes",
        "ecos",
        "eco_blast_reports",
        "eco_meshes",
        "field_assets",
        "supersessions",
        "spare_prices",
        "sap_audit",
        "compliance_records",
        "fiscal_year_summary",
    ] {
        assert!(
            raw_json.get(key).is_some(),
            "state/erp_state.json missing canonical §3 key '{key}'"
        );
    }
    let state: ErpStateSnapshot =
        serde_json::from_str(&raw_state_text).expect("deserialize ErpStateSnapshot from disk");
    assert_eq!(state.schema_version, 1);
    assert_eq!(state.workspace_name, "VoltTrack Motion Systems");
    assert_eq!(state.fiscal_year, 2026);
    assert_eq!(state.companies.len(), 3);
    assert_eq!(state.plants.len(), 3);

    // 5. Re-open server.sqlite fresh from disk and re-verify EVERY hard accounting & subledger invariant!
    let sqlite_path = out_dir.join("server.sqlite");
    assert!(sqlite_path.exists(), "missing server.sqlite");
    let reloaded = SqliteWalServerStore::open(&sqlite_path)
        .expect("reopen persisted SqliteWalServerStore from disk");
    let latest_seq = reloaded.latest_seq().unwrap() as usize;
    assert_eq!(latest_seq, state.fiscal_year_summary.total_events);
    assert!(latest_seq > 100, "expected rich 12-month event log, got {latest_seq}");

    let finance = FinanceEngine::new("e2e-verifier");
    let fy_start = d(2026, 1, 1);
    let fy_end = d(2026, 12, 31);

    for co_str in ["US01", "DE01", "MX01"] {
        let co = CompanyCode::from(co_str);

        // Trial Balance DR == CR to exact 0.00
        let tb = finance.trial_balance(&reloaded, &co, fy_end).unwrap();
        assert!(tb.is_balanced, "{co_str} TB not balanced");
        assert_eq!(
            tb.total_debits, tb.total_credits,
            "{co_str} TB DR ({}) != CR ({})",
            tb.total_debits, tb.total_credits
        );
        assert!(tb.total_debits > Decimal::ZERO);

        // Balance Sheet Assets == Liabilities + Equity to exact 0.00
        let bs = finance.balance_sheet(&reloaded, &co, fy_end).unwrap();
        assert!(bs.is_balanced, "{co_str} BS not balanced");
        assert_eq!(
            bs.total_assets,
            bs.total_liabilities + bs.total_equity,
            "{co_str} BS A != L + E"
        );

        // Cash Flow Statement reconciles to GL Cash 1100
        let cf = finance.cash_flow_statement(&reloaded, &co, fy_start, fy_end).unwrap();
        assert!(cf.reconciles_to_gl, "{co_str} Cash Flow did not reconcile to GL Cash 1100");

        // StockLedger subledger valuation == Inventory GL (1300..1390) to exact 0.00!
        let ledger = StockLedger::project(&reloaded, &co).unwrap();
        let rec = ledger.reconcile();
        assert!(
            rec.is_reconciled && rec.difference.is_zero(),
            "{co_str} StockLedger subledger ({}) != GL ({}) diff={}",
            rec.subledger_total_value,
            rec.gl_inventory_total,
            rec.difference
        );

        // All 12 periods closed with persisted Checkpoints!
        for m in 1..=12u8 {
            let period = FiscalPeriod::new(2026, m).unwrap();
            let status = finance.period_status(&reloaded, &co, period).unwrap();
            assert_eq!(
                status,
                PeriodStatus::Closed,
                "{co_str} period 2026-{m:02} should be Closed"
            );
        }
        let cp = reloaded
            .latest_checkpoint(&co)
            .unwrap()
            .expect("finance period-close checkpoint must persist in server.sqlite");
        assert!(cp.event_count > 0);
    }

    // Verify US01 booked Spare Parts Revenue (4200), ETO Project Revenue (4100), PPV (5100), and Realized FX (6100)!
    let us_tb = finance.trial_balance(&reloaded, &CompanyCode::from("US01"), fy_end).unwrap();
    assert!(
        us_tb.lines.iter().any(|l| l.account.as_str() == accounts::SPARE_PARTS_REVENUE),
        "US01 must book Spare Parts Revenue (4200) from 12-year field pick"
    );
    assert!(
        us_tb.lines.iter().any(|l| l.account.as_str() == accounts::ETO_PROJECT_REVENUE),
        "US01 must book ETO Project Revenue (4100)"
    );
    assert!(
        us_tb.lines.iter().any(|l| l.account.as_str() == accounts::PURCHASE_PRICE_VARIANCE),
        "US01 must book Purchase Price Variance (5100) from 3-way match"
    );
    assert!(
        us_tb.lines.iter().any(|l| l.account.as_str() == accounts::FX_REALIZED_GAIN_LOSS),
        "US01 must book Realized FX Gain/Loss (6100)"
    );

    // 6. Verify Multi-Currency Group Consolidation in USD balances to exact 0.00 + matched eliminations!
    let cons = finance
        .consolidate_group(
            &reloaded,
            &[
                CompanyCode::from("US01"),
                CompanyCode::from("DE01"),
                CompanyCode::from("MX01"),
            ],
            Currency::USD,
            &state.fx_table,
            fy_start,
            fy_end,
        )
        .unwrap();
    assert!(cons.balance_sheet.is_balanced);
    assert!(cons.balance_sheet.balance_difference.is_zero());
    assert!(cons.balance_sheet.intercompany_arap_eliminated > Decimal::ZERO);
    assert!(cons.income_statement.intercompany_revenue_eliminated > Decimal::ZERO);
    assert!(cons.income_statement.intercompany_cogs_eliminated > Decimal::ZERO);
    assert!(
        cons.eliminations.iter().any(|e| e.category == IntercompanyCategory::ArAp),
        "expected ArAp intercompany eliminations"
    );
    assert!(
        cons.eliminations.iter().any(|e| e.category == IntercompanyCategory::RevenueCogs),
        "expected RevenueCogs intercompany eliminations"
    );

    // 7. Verify 100% of statutory compliance artifacts exist & passed real xmllint/OpenSSL/US validators!
    assert!(state.compliance_records.len() >= 9);
    assert_eq!(
        state.fiscal_year_summary.compliance_passed,
        state.fiscal_year_summary.compliance_total
    );
    for rec in &state.compliance_records {
        assert!(rec.valid, "compliance record {} failed: {:?}", rec.id, rec.errors);
        assert!(rec.errors.is_empty());
        assert!(
            out_dir.join(&rec.filename).exists(),
            "missing compliance artifact file {}",
            rec.filename
        );
    }
    // Check GoBD CSVs + MX TimbreFiscalDigital UUIDs
    for csv_name in ["journal.csv", "accounts.csv", "customers.csv", "vendors.csv", "stock_movements.csv"] {
        assert!(
            out_dir.join("compliance/de-gobd").join(csv_name).exists(),
            "missing GoBD CSV {csv_name}"
        );
    }
    let mx_cfdis: Vec<_> = state
        .compliance_records
        .iter()
        .filter(|r| r.id.starts_with("COMP-MX-CFDI"))
        .collect();
    assert_eq!(mx_cfdis.len(), 2);
    assert!(mx_cfdis.iter().all(|r| r.fiscal_uuid.is_some()));

    // 8. Verify SAP S/4 + B1 CSV extracts & ALL 6 enterprise anomaly categories + rescue plans!
    for s4_file in ["MARA.csv", "MARC.csv", "MARD.csv", "STKO.csv", "STPO.csv", "EKKO.csv", "EKPO.csv", "AFKO.csv", "VBAK.csv", "VBAP.csv", "MB51.csv", "ACDOCA.csv"] {
        let p = out_dir.join("sap/s4").join(s4_file);
        assert!(p.exists() && fs::metadata(&p).unwrap().len() > 10, "missing/empty sap/s4/{s4_file}");
    }
    for b1_file in ["OITM.csv", "OITT.csv", "ITT1.csv", "OCRD.csv", "ORDR.csv", "RDR1.csv", "OPOR.csv", "POR1.csv", "OJDT.csv", "JDT1.csv", "OITW.csv", "OIGN.csv", "OIGE.csv"] {
        let p = out_dir.join("sap/b1").join(b1_file);
        assert!(p.exists() && fs::metadata(&p).unwrap().len() > 10, "missing/empty sap/b1/{b1_file}");
    }
    for cat in [
        AnomalyCategory::DirtyMasterData,
        AnomalyCategory::DriftedOrBrokenBom,
        AnomalyCategory::CadErpDrift,
        AnomalyCategory::IntercompanyRekeyBreak,
        AnomalyCategory::GrIrAndInventoryGlBreak,
        AnomalyCategory::BlindRegionalAtpGap,
    ] {
        let count = state.sap_audit.summary.by_category.get(&cat).copied().unwrap_or(0);
        assert!(count > 0, "SAP audit missing anomaly category {cat:?}");
    }
    assert!(!state.sap_audit.rescue_plans.is_empty());

    // 9. Verify CPQ, Controls, ETO + Mid-Project 3D CAD ECO, Field Digital Twin & Live MRP!
    assert!(state.fiscal_year_summary.cpq_verified_quotes >= 3);
    assert!(state.fiscal_year_summary.cpq_blocked_clashes >= 2);
    assert!(report.overbilled_invoice_blocked);

    // ETO Project & Milestones
    assert_eq!(state.eto_projects.len(), 1);
    let eto = &state.eto_projects[0];
    assert_eq!(eto.root_wbs.as_str(), "WBS-CRANE-2026");
    assert!(eto.progressive_bom.git_commit.is_some());
    assert_eq!(eto.milestones.len(), 3);
    assert!(eto.milestones.iter().all(|m| m.status == MilestoneStatus::Billed));
    assert!(
        report.eto_evm.cpi.is_some_and(|v| v > Decimal::ZERO)
            && report.eto_evm.spi.is_some_and(|v| v > Decimal::ZERO)
    );

    // Mid-project 3D CAD ECO
    assert_eq!(state.ecos.len(), 1);
    assert_eq!(state.ecos[0].status, EcoStatus::Implemented);
    assert_eq!(state.eco_blast_reports.len(), 1);
    let blast = &state.eco_blast_reports[0];
    let geom = blast.geometry.as_ref().expect("real bomcad-compare geometry delta");
    assert!(geom.shape_changed);
    assert!(geom.added_count >= 2);
    assert!(!blast.affected_stock.is_empty());
    assert!(!blast.affected_po_lines.is_empty());
    assert!(!blast.affected_work_orders.is_empty());

    // 12-Year-Old As-Built Field Digital Twin
    assert_eq!(report.field_pick.asset_serial_no, "VT-MCR-2014-0042");
    assert_eq!(report.field_pick.supersession_hops, 3);
    assert_eq!(report.field_pick.resolved_part_id, "VT-BRUSH-V4");
    assert!(report.field_pick.adapter_kits.contains(&"VT-ADAPT-KIT-MCR4".to_string()));

    // Live MRP run on persisted MrpInput (verifies MD04 & What-If readiness!)
    let mrp_out = run_mrp(&state.mrp_input).expect("live run_mrp on persisted MrpInput");
    assert!(!mrp_out.planned_orders.is_empty());
    assert!(!mrp_out.md04.is_empty());

    // 10. Verify on-disk 3D CAD meshes directly through real `bomcad-compare`!
    let before_disk = bomcad_io::load(&out_dir.join("cad/vt-eco-bracket-before.mesh"), &LoadOptions::default())
        .expect("reload eco bracket before mesh");
    let after_disk = bomcad_io::load(&out_dir.join("cad/vt-eco-bracket-after.mesh"), &LoadOptions::default())
        .expect("reload eco bracket after mesh");
    let cmp = bomcad_compare::compare(&before_disk, &after_disk, &bomcad_compare::Options::default())
        .expect("real bomcad-compare on disk meshes");
    assert!(cmp.summary.shape_changed);
    assert!(cmp.summary.added >= 2);
    assert!(cmp.summary.added_mm3.is_some_and(|v| v > 0.0));

    // Verify FxTable round-tripped losslessly through state/erp_state.json for all 12 months
    for m in 1..=12u32 {
        let dt = d(2026, m, 15);
        assert!(state.fx_table.rate(Currency::EUR, Currency::USD, dt).unwrap() > Decimal::ONE);
        assert!(state.fx_table.rate(Currency::USD, Currency::MXN, dt).unwrap() > Decimal::from(15));
    }

    // Verify all 3 entity pairs eliminated cleanly in consolidation
    for (seller, buyer) in [("DE01", "US01"), ("US01", "MX01"), ("DE01", "MX01")] {
        assert!(
            cons.eliminations.iter().any(|e| {
                e.category == IntercompanyCategory::ArAp
                    && e.creditor_or_seller.as_str() == seller
                    && e.debtor_or_buyer.as_str() == buyer
            }),
            "expected ArAp elimination for {seller} -> {buyer}"
        );
        assert!(
            cons.eliminations.iter().any(|e| {
                e.category == IntercompanyCategory::RevenueCogs
                    && e.creditor_or_seller.as_str() == seller
                    && e.debtor_or_buyer.as_str() == buyer
            }),
            "expected RevenueCogs elimination for {seller} -> {buyer}"
        );
    }

    // Verify DE GoBD journal.csv contains real DE01 journal entries from server.sqlite
    let gobd_journal_csv = fs::read_to_string(out_dir.join("compliance/de-gobd/journal.csv")).unwrap();
    assert!(gobd_journal_csv.contains("JE-OPEN-DE01-2026"));
}

#[test]
fn cli_binary_generates_human_and_json_reports_idempotently() {
    let tmp = TempDir::new().expect("create temp workspace");
    let bin = env!("CARGO_BIN_EXE_volttrack-sim");

    // 1. Human-readable CLI output
    let out_human = std::process::Command::new(bin)
        .arg("--out")
        .arg(tmp.path())
        .output()
        .expect("execute volttrack-sim CLI");
    assert!(
        out_human.status.success(),
        "CLI human mode failed: {}",
        String::from_utf8_lossy(&out_human.stderr)
    );
    let stdout_human = String::from_utf8_lossy(&out_human.stdout);
    println!("\n{stdout_human}");
    assert!(stdout_human.contains("VoltTrack Motion Systems"));
    assert!(stdout_human.contains("BALANCED"));
    assert!(stdout_human.contains("10/10 PASSED"));

    // 2. Idempotent re-run into SAME output directory with --json
    let out_json = std::process::Command::new(bin)
        .arg("--out")
        .arg(tmp.path())
        .arg("--json")
        .output()
        .expect("execute volttrack-sim CLI --json");
    assert!(
        out_json.status.success(),
        "CLI --json mode failed: {}",
        String::from_utf8_lossy(&out_json.stderr)
    );
    let parsed: bomcad_volttrack_sim::SimulationReport =
        serde_json::from_slice(&out_json.stdout).expect("CLI --json must emit valid SimulationReport JSON");
    assert_eq!(parsed.summary.months_closed, 12);
    assert!(parsed.summary.consolidation_balanced);
    assert_eq!(parsed.summary.compliance_passed, parsed.summary.compliance_total);
    assert_eq!(parsed.entity_summaries.len(), 3);
    assert!(parsed.entity_summaries.iter().all(|e| e.stock_reconciled && e.balance_sheet_balanced && e.trial_balance_balanced));
}
