use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use bomcad_erp_core::{CompanyCode, Currency, EventFilter, EventStore, JournalEntry, Unit};
use bomcad_ledger::StockLedger;
use bomcad_master::{BomRecord, CompanyRecord, ItemRecord, MasterStore, PlantRecord};
use bomcad_platform_db::{LATEST_SCHEMA_VERSION, TenantDb, current_schema_version};

use crate::hana::*;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

#[test]
fn read_only_sql_guard_rejects_all_writes_and_allows_selects() {
    for allowed in [
        "SELECT * FROM MARA WHERE MANDT = '100'",
        "  -- leading comment\nSELECT MATNR, ZZ_EXPORT_ECCN FROM \"SAPHANADB\".\"MARA\" WHERE MAKTX != 'DROP TABLE';",
        "WITH cte AS (SELECT BELNR FROM ACDOCA WHERE RCLNT = '100') SELECT * FROM cte",
        "/* block comment */ SELECT COUNT(*) FROM T001",
    ] {
        assert!(
            validate_read_only_sql(allowed).is_ok(),
            "expected read-only SQL to be allowed: {allowed}"
        );
    }

    for forbidden in [
        "",
        "INSERT INTO MARA VALUES ('100', 'X')",
        "UPDATE MARA SET MTART = 'FERT'",
        "DELETE FROM ACDOCA WHERE RCLNT = '200'",
        "DROP TABLE MARA",
        "ALTER TABLE MARA ADD COLUMN X TEXT",
        "TRUNCATE TABLE ACDOCA",
        "MERGE INTO MARA USING T ON 1=1 WHEN MATCHED THEN DELETE",
        "GRANT SELECT ON MARA TO PUBLIC",
        "CALL SYS.SOME_PROC()",
        "SELECT * INTO NEW_TABLE FROM MARA",
        "SELECT * FROM MARA; DROP TABLE MARA",
        "PRAGMA query_only = OFF",
        "SET TRANSACTION READ WRITE",
    ] {
        assert!(
            validate_read_only_sql(forbidden).is_err(),
            "expected write/DDL SQL to be rejected: {forbidden}"
        );
    }
}

#[test]
fn basis_alpha_tcurx_tcurr_peinh_and_uom_correctness() {
    // ALPHA preservation
    let k1 = SapAlphaKey::from_raw("000000000000100042");
    assert_eq!(k1.raw_key, "000000000000100042");
    assert_eq!(k1.display_key, "100042");
    assert_eq!(pad_alpha_zeros("100042", 18), "000000000000100042");
    assert_eq!(strip_alpha_zeros("0000113100"), "113100");
    assert_eq!(strip_alpha_zeros("BK-HSG-400"), "BK-HSG-400");

    // TCURX non-2dp currency scaling
    let mut tcurx = TcurxTable::default();
    tcurx.insert("JPY", 0);
    tcurx.insert("KWD", 3);

    let jpy_po = tcurx.scale_amount(dec("1250.00"), Currency::JPY).unwrap();
    assert_eq!(jpy_po.scaled_amount, dec("125000"));
    assert!(jpy_po.scaling_note.as_deref().unwrap().contains("TCURX(JPY,0)=100"));

    let jpy_ap = tcurx.scale_amount(dec("-15425.00"), Currency::JPY).unwrap();
    assert_eq!(jpy_ap.scaled_amount, dec("-1542500"));

    let kwd = tcurx
        .scale_amount(dec("12.34"), Currency::new("KWD").unwrap())
        .unwrap();
    assert_eq!(kwd.scaled_amount, dec("1.234"));

    // Inverted GDATU decoding (99999999 - 79739384 = 20260615)
    assert_eq!(decode_sap_inverted_gdatu("79739384").unwrap(), d(2026, 6, 15));
    assert_eq!(encode_sap_inverted_gdatu(d(2026, 6, 15)), "79739384");

    // TCURR + TCURF negative indirect UKURS (-154.25 and -155.40) + direct EUR/USD 1.085
    let tcurr_rows = vec![
        BTreeMap::from([
            ("KURST".into(), "M".into()),
            ("FCURR".into(), "JPY".into()),
            ("TCURR".into(), "USD".into()),
            ("GDATU".into(), "79739384".into()),
            ("UKURS".into(), "-154.25000".into()),
        ]),
        BTreeMap::from([
            ("KURST".into(), "M".into()),
            ("FCURR".into(), "EUR".into()),
            ("TCURR".into(), "USD".into()),
            ("GDATU".into(), "79739384".into()),
            ("UKURS".into(), "1.08500".into()),
        ]),
        BTreeMap::from([
            ("KURST".into(), "B".into()),
            ("FCURR".into(), "JPY".into()),
            ("TCURR".into(), "USD".into()),
            ("GDATU".into(), "79739384".into()),
            ("UKURS".into(), "-155.40000".into()),
        ]),
    ];
    let tcurf_rows = vec![
        BTreeMap::from([
            ("KURST".into(), "M".into()),
            ("FCURR".into(), "JPY".into()),
            ("TCURR".into(), "USD".into()),
            ("GDATU".into(), "79739384".into()),
            ("FFACT".into(), "1".into()),
            ("TFACT".into(), "1".into()),
        ]),
    ];

    let (resolved, fx_table) = resolve_tcurr_and_tcurf(&tcurr_rows, &tcurf_rows, "M").unwrap();
    assert_eq!(resolved.len(), 3);
    assert!(resolved[0].is_indirect_quote);
    assert_eq!(resolved[0].valid_from, d(2026, 6, 15));
    assert_eq!(fx_table.rate(Currency::USD, Currency::JPY, d(2026, 6, 15)).unwrap(), dec("154.25"));
    assert_eq!(
        fx_table.rate(Currency::JPY, Currency::USD, d(2026, 6, 15)).unwrap(),
        dec("0.006482982172")
    );
    assert_eq!(fx_table.rate(Currency::EUR, Currency::USD, d(2026, 6, 15)).unwrap(), dec("1.085"));
    // Verify generic -155.40 indirect quote resolves to 1 / 155.40
    assert_eq!(
        resolved[2].rate_from_to,
        (Decimal::ONE / dec("155.40")).round_dp(12).normalize()
    );

    // PEINH price unit normalization ($125 / 1000 EA = $0.125/EA)
    assert_eq!(normalize_price_per_unit(dec("125.00"), dec("1000")).unwrap(), dec("0.125"));

    // UoM resolver
    let uom = SapUomResolver::default();
    assert_eq!(uom.resolve("ST"), Unit::Ea);
    assert_eq!(uom.resolve("PC"), Unit::Ea);
    assert_eq!(uom.resolve("KG"), Unit::Kg);
    assert_eq!(uom.resolve("MM"), Unit::Mm);
    assert_eq!(uom.resolve("M"), Unit::M);
    assert_eq!(uom.resolve("L"), Unit::L);
    assert_eq!(uom.resolve("H"), Unit::Hr);
    assert_eq!(uom.resolve("HR"), Unit::Hr);
}

#[test]
fn bkq_full_sandbox_ingestion_verifies_h6_01_through_h6_20_and_zero_pii_leaks() {
    // 1. Write standalone BKQ SQLite mirror to disk and open strictly READ ONLY.
    let dir = tempfile::tempdir().expect("tempdir");
    let mirror_path = dir.path().join("bkq_hana_mirror.sqlite");
    write_bkq_sqlite_fixture(&mirror_path).expect("write BKQ mirror");

    let source = SqliteHanaMirrorSource::open_read_only(&mirror_path).expect("open read-only");
    assert!(
        source.verify_connection_read_only().unwrap(),
        "SQLite HANA mirror MUST enforce PRAGMA query_only = ON and reject writes"
    );
    assert!(source.execute_read_only_sql("DELETE FROM MARA").is_err());

    // 2. Open fresh file-backed TenantDb and ingest MANDT='100' with PII masking enabled.
    let tenant_path = dir.path().join("brenner_kessler_bkq.sqlite");
    let db = TenantDb::open(&tenant_path).expect("open TenantDb");
    let opts = HanaImportOptions {
        mandt: "100".to_string(),
        as_of_date: d(2026, 6, 15),
        mask_pii: true,
        pii_secret_key: Some("bkq-test-key".to_string()),
        sandbox_id: "brenner-kessler-bkq".to_string(),
        target_kurst: "M".to_string(),
        commit: true,
    };

    let report = ingest_hana_sandbox(&source, &db, &opts).expect("ingest BKQ");

    // Verify TenantDb schema version matches LATEST_SCHEMA_VERSION (Wave 0 v2 migration).
    let schema_ver = db.with_reader(current_schema_version).unwrap();
    assert_eq!(schema_ver, LATEST_SCHEMA_VERSION);

    // H6-01: Read-Only, MANDT='100' Client Isolation & T001W/T001K Topology
    assert_eq!(report.mandt, "100");
    assert!(report.scorecard.tie_out_checks.mandt_isolated);
    assert!(report.scorecard.tie_out_checks.decoy_rows_filtered >= 8);
    assert!(report.scorecard.tie_out_checks.excluded_clients.contains(&"000".to_string()));
    assert!(report.scorecard.tie_out_checks.excluded_clients.contains(&"200".to_string()));

    db.with_reader(|conn| {
        let co1000 = MasterStore::get::<CompanyRecord>(conn, "1000")?.expect("company 1000");
        let co2000 = MasterStore::get::<CompanyRecord>(conn, "2000")?.expect("company 2000");
        let co3000 = MasterStore::get::<CompanyRecord>(conn, "3000")?.expect("company 3000");
        assert_eq!(co1000.data.base_currency, Currency::USD);
        assert_eq!(co2000.data.base_currency, Currency::EUR);
        assert_eq!(co3000.data.base_currency, Currency::JPY);
        assert!(MasterStore::get::<CompanyRecord>(conn, "9999")?.is_none(), "client 200 decoy company leaked!");

        let p1010 = MasterStore::get::<PlantRecord>(conn, "1010")?.expect("plant 1010");
        let p2010 = MasterStore::get::<PlantRecord>(conn, "2010")?.expect("plant 2010");
        let p3010 = MasterStore::get::<PlantRecord>(conn, "3010")?.expect("plant 3010");
        assert_eq!(p1010.data.company.as_str(), "1000");
        assert_eq!(p2010.data.company.as_str(), "2000");
        assert_eq!(p3010.data.company.as_str(), "3000");

        assert!(MasterStore::get::<ItemRecord>(conn, "BK-DECOY-CLIENT200")?.is_none());
        // Verify future-dated BOM line BK-BEARING-CERAMIC is preserved in MasterStore BomRecord!
        let bom = MasterStore::get::<BomRecord>(conn, "BOM-00001001-01")?.expect("BOM 00001001");
        assert!(bom.data.lines.iter().any(|l| l.component_item_id.as_str() == "BK-BEARING-CERAMIC"));
        Ok(())
    })
    .unwrap();

    // H6-02: 100% Column Coverage, all ZZ_* appends & 14 ZBK_ECO_REDLINE rows
    assert_eq!(report.scorecard.columns_silently_dropped, 0);
    assert!((report.scorecard.column_coverage_pct - 100.0).abs() < 1e-6);
    assert_eq!(report.scorecard.tables_discovered, report.scorecard.tables_imported);
    assert!(report.scorecard.tables_mapped_first_class >= 85);
    assert!(report.scorecard.tables_custom_z >= 1);

    let redlines = HanaSandboxStore::list_custom_table_rows(&db, "ZBK_ECO_REDLINE").unwrap();
    assert_eq!(redlines.len(), 14, "expected exact 14 MANDT=100 ZBK_ECO_REDLINE rows (2 client-200 decoys excluded)");

    let eccn_hits = HanaSandboxStore::search_extensions(&db, "2B201", 20).unwrap();
    assert!(eccn_hits.iter().any(|h| h.sap_table == "MARA" && h.entity_id == "BK-HSG-400" && h.matched_field == "ZZ_EXPORT_ECCN"));

    let tag_hits = HanaSandboxStore::search_extensions(&db, "XV-4401A", 20).unwrap();
    assert!(tag_hits.iter().any(|h| h.sap_table == "VBAP" && h.entity_id == "0000501887" && h.matched_field == "ZZ_TAG_NO"));

    let heat_hits = HanaSandboxStore::search_extensions(&db, "HL-JP-88412", 20).unwrap();
    assert!(!heat_hits.is_empty());

    // H6-03 & H6-04: TCURX JPY ×100 & TCURR Inverted Date
    assert!(report.scorecard.tie_out_checks.jpy_tcurx_verified);
    assert_eq!(report.checksums.jpy_po_sample_total.as_deref(), Some("1250000"));
    assert_eq!(report.checksums.jpy_ap_invoice_total.as_deref(), Some("1542500"));

    // H6-05: Dual-Role BUT000 BP-0000104200 + Exhaustive SQLite Zero-PII-Leak Scan!
    let bp_proj: HanaBusinessPartnerProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::BUSINESS_PARTNERS)
            .unwrap()
            .expect("bp projection");
    let nordic = bp_proj
        .partners
        .iter()
        .find(|p| p.bp_id == "BP-0000104200")
        .expect("BP-0000104200");
    assert_eq!(nordic.customer_kunnr.as_deref(), Some("0000104200"));
    assert_eq!(nordic.vendor_lifnr.as_deref(), Some("0000204200"));
    assert!(nordic.roles.contains(&"FLCU01".to_string()));
    assert!(nordic.roles.contains(&"FLVN01".to_string()));
    assert!(nordic.pii_masked);

    // Sweep EVERY SINGLE TABLE in TenantDb SQLite to prove ZERO literal raw PII anywhere!
    let raw_secrets = ["NO9386011117947", "NO987654321MVA", "ap@nordicmarine.no"];
    db.with_reader(|conn| {
        let mut tstmt = conn.prepare(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        )?;
        let table_names: Vec<String> = tstmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        for tbl in table_names {
            let mut stmt = conn.prepare(&format!("SELECT * FROM \"{tbl}\""))?;
            let col_count = stmt.column_count();
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                for idx in 0..col_count {
                    if let Ok(text) = row.get::<_, String>(idx) {
                        let leaks = find_raw_pii_leaks(&text, &raw_secrets);
                        assert!(
                            leaks.is_empty(),
                            "PII LEAK detected in TenantDb table '{tbl}': {leaks:?}"
                        );
                    }
                }
            }
        }
        Ok(())
    })
    .unwrap();

    // H6-06..H6-09: SD Pricing Waterfall, Holds, 4-party VBPA, 6-hop VBFA, Returns & ABGRU
    let sd_proj: HanaSalesSdProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::SALES_SD)
            .unwrap()
            .expect("sd projection");
    let so1422 = sd_proj.orders.iter().find(|o| o.vbeln == "0000501422").expect("SO 0000501422");
    assert!(so1422.credit_blocked);
    assert_eq!(so1422.credit_over_limit, dec("18400"));
    assert_eq!(so1422.billing_block_faksk.as_deref(), Some("02"));
    assert_eq!(so1422.lines[0].pricing_net_total, dec("68760"));
    assert_eq!(so1422.lines[0].vprs_cost, dec("47680"));
    assert_eq!(so1422.lines[0].contribution_margin_pct, dec("30.66"));
    assert_eq!(so1422.lines[0].shipped_qty, dec("2"));
    assert_eq!(so1422.lines[0].open_qty, dec("2"));
    assert_eq!(so1422.lines[1].delivery_block_lifsk.as_deref(), Some("Z2"));

    let so1887 = sd_proj.orders.iter().find(|o| o.vbeln == "0000501887").expect("SO 0000501887");
    assert_eq!(so1887.partners.len(), 4);
    assert_eq!(so1887.lines[0].zz_tag_no.as_deref(), Some("XV-4401A/B"));
    assert_eq!(
        so1887.lines[0].variant_characteristics.get("ATEX_ZONE").map(String::as_str),
        Some("ZONE1")
    );
    assert_eq!(so1887.document_flow.len(), 5); // 5 directed edges linking all 6 documents!

    let ret311 = sd_proj.orders.iter().find(|o| o.vbeln == "0000600311").expect("RE 0000600311");
    assert!(ret311.is_return);
    assert_eq!(ret311.active_backlog_total, Decimal::ZERO);
    assert!(ret311.lines[1].is_rejected);

    // H6-10 & H6-11: 5-Way Special Stock & Batch Expiry in StockLedger + MMBE projection
    let stock_us = StockLedger::project(&db, &CompanyCode::new("1000")).unwrap();
    let vb_summary = stock_us.part_summary(&"BK-VALVE-BODY-316".into());
    assert_eq!(vb_summary.unrestricted, dec("40"));
    assert_eq!(vb_summary.quarantine, dec("12"));
    assert_eq!(vb_summary.blocked, dec("6"));
    assert_eq!(vb_summary.sales_order_e_stock, dec("18"));

    let seal_us = stock_us.part_summary(&"BK-SEAL-VITON-80".into());
    assert_eq!(seal_us.vendor_consignment_k_stock, dec("100"));
    assert_eq!(seal_us.total_value, Decimal::ZERO, "MKOL K-stock must carry $0.00 GL value!");

    let stock_jp = StockLedger::project(&db, &CompanyCode::new("3000")).unwrap();
    let seal_jp = stock_jp.part_summary(&"BK-SEAL-VITON-80".into());
    assert_eq!(seal_jp.unrestricted, dec("50"), "expired B2025-041 (30 EA) must NOT be in unrestricted!");
    assert_eq!(seal_jp.blocked, dec("30"));
    let subcon_jp = stock_jp.part_summary(&"BK-VALVE-BODY-316".into());
    assert_eq!(subcon_jp.at_subcontractor, dec("25"));

    let stock_de = StockLedger::project(&db, &CompanyCode::new("2000")).unwrap();
    let vlv_de = stock_de.part_summary(&"BK-VLV-400".into());
    assert_eq!(vlv_de.customer_returns, dec("1"));

    // Confirm client 000 decoy stock (999 EA BK-ACT-4000) NEVER entered EventStore!
    let act_us = stock_us.part_summary(&"BK-ACT-4000".into());
    assert_eq!(act_us.total_on_hand, Decimal::ZERO);

    // H6-13: EKBE GR/IR Imbalance + PEINH=1000 + Subcon 541/543
    let proc_proj: HanaProcureMmProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::PROCURE_MM)
            .unwrap()
            .expect("procure projection");
    let po104 = proc_proj.purchase_orders.iter().find(|p| p.ebeln == "4500088104").expect("PO 4500088104");
    assert!(po104.vendor_eord_blocked);
    assert_eq!(po104.lines[0].unit_price_normalized, dec("12500"));
    assert_eq!(po104.lines[0].line_total, dec("1250000"));
    assert_eq!(po104.lines[0].received_qty_net, dec("50"));
    assert_eq!(po104.lines[0].open_gr_qty, dec("50"));
    assert_eq!(po104.lines[0].invoiced_qty, dec("60"));
    assert_eq!(po104.lines[0].gr_ir_imbalance_qty, dec("10"));
    assert_eq!(po104.lines[0].gr_ir_imbalance_value, dec("125000"));

    let po500 = proc_proj.purchase_orders.iter().find(|p| p.ebeln == "4500088500").expect("PO 4500088500");
    assert_eq!(po500.lines[0].unit_price_normalized, dec("0.125"));

    let subcon = &proc_proj.subcontract_reconciliations[0];
    assert_eq!(subcon.issued_541_qty, dec("22"));
    assert_eq!(subcon.consumed_543_qty, dec("21"));
    assert_eq!(subcon.scrap_variance_qty, dec("1"));
    assert_eq!(subcon.remaining_po_mslb_qty, dec("1"));

    // H6-14..H6-17: Dual-Ledger 0L & 2L EventStore journals (isolated by RLDNR!) + MIRO + Assets + ML
    assert!(report.scorecard.tie_out_checks.acdoca_0l_balanced);
    assert!(report.scorecard.tie_out_checks.acdoca_2l_balanced);
    let de_journals = db
        .query(&EventFilter {
            company: Some(CompanyCode::new("2000")),
            aggregate_type: Some("journal".to_string()),
            ..Default::default()
        })
        .unwrap();
    let parsed_jes: Vec<JournalEntry> = de_journals
        .iter()
        .map(|ev| serde_json::from_value::<JournalEntry>(ev.payload.clone()).unwrap())
        .collect();
    let je_0l = parsed_jes
        .iter()
        .find(|j| j.reference == "1900004410" && j.ledger() == "0L")
        .expect("0L doc 1900004410");
    let je_2l = parsed_jes
        .iter()
        .find(|j| j.reference == "1900004410" && j.ledger() == "2L")
        .expect("2L doc 1900004410");
    assert!(je_0l.lines.iter().any(|l| l.account.as_str() == "1550" && l.functional_debit == dec("48000")));
    assert!(je_2l.lines.iter().any(|l| l.account.as_str() == "6450" && l.functional_debit == dec("48000")));
    assert!(
        !parsed_jes.iter().any(|j| j.reference == "9900000001"),
        "Client 200 decoy journal leaked into EventStore!"
    );

    // Verify 19 WRX GR/IR lines sum to exact €412,850.00
    let fin_proj: HanaFinanceProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::FINANCE_FI)
            .unwrap()
            .expect("finance projection");
    let wrx_lines: Vec<&HanaAcdocaLineView> = fin_proj
        .acdoca_lines
        .iter()
        .filter(|l| l.rbukrs == "2000" && l.ktosl == "WRX" && l.racct == "2110")
        .collect();
    assert_eq!(wrx_lines.len(), 19);
    let wrx_sum: Decimal = wrx_lines.iter().map(|l| l.hsl.abs()).sum();
    assert_eq!(wrx_sum, dec("412850"));

    // Verify Dual-Book Asset & Material Ledger
    assert_eq!(fin_proj.fixed_assets[0].book_tax_basis_delta, dec("102000"));
    assert_eq!(fin_proj.material_ledger[0].standard_price_stprs, dec("8400"));
    assert_eq!(fin_proj.material_ledger[0].actual_pup_pvprs, dec("8942.50"));

    // Sandbox Delta Tracking, Compare vs Source & Reset to Snapshot
    let cmp_clean = HanaSandboxStore::compare_vs_source(&db).unwrap();
    assert!(cmp_clean.ingestion_variance_zero);
    assert_eq!(cmp_clean.local_delta_count, 0);

    HanaSandboxStore::record_sandbox_delta(
        &db,
        "sales_order",
        "0000501422",
        "simulate_credit_release",
        "Simulated Credit Hold release on SO 0000501422",
        json!({"credit_blocked": true}),
        json!({"credit_blocked": false}),
        "elena.rostova",
    )
    .unwrap();
    let cmp_dirty = HanaSandboxStore::compare_vs_source(&db).unwrap();
    assert_eq!(cmp_dirty.local_delta_count, 1);

    let cleared = HanaSandboxStore::reset_to_snapshot(&db).unwrap();
    assert_eq!(cleared, 1);
    let cmp_reset = HanaSandboxStore::compare_vs_source(&db).unwrap();
    assert_eq!(cmp_reset.local_delta_count, 0);
}

#[test]
fn csv_export_dir_source_ingests_bkq_export_with_dd03l_and_full_parity() {
    let dir = tempfile::tempdir().expect("tempdir");
    let csv_dir = dir.path().join("saphanadb_export");
    let exported_count = export_bkq_to_csv_dir(&csv_dir).expect("export BKQ CSVs");
    assert!(exported_count >= 90);

    let csv_source = HanaCsvExportDirSource::open(&csv_dir).expect("open CSV dir source");
    let mara_cols = csv_source.describe_table("MARA").unwrap();
    let eccn_col = mara_cols
        .iter()
        .find(|c| c.name == "ZZ_EXPORT_ECCN")
        .expect("ZZ_EXPORT_ECCN column");
    assert!(eccn_col.is_custom_z);
    assert_eq!(eccn_col.data_type, "CHAR", "DD03L.csv should enrich column data type");

    let db = TenantDb::open_in_memory().expect("open in-memory TenantDb");
    let report = ingest_hana_sandbox(&csv_source, &db, &HanaImportOptions::default())
        .expect("ingest CSV export dir");
    assert_eq!(report.source_kind, HanaSourceKind::CsvExportDir);
    assert_eq!(report.scorecard.columns_silently_dropped, 0);
    assert_eq!(report.checksums.jpy_po_sample_total.as_deref(), Some("1250000"));
    assert_eq!(report.checksums.jpy_ap_invoice_total.as_deref(), Some("1542500"));
}

#[tokio::test]
async fn http_sql_source_enforces_read_only_and_ingests_via_wiremock() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/sql"))
        .and(header("X-Hana-Read-Only", "true"))
        .respond_with(|req: &wiremock::Request| {
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let sql = body
                .get("sql")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_uppercase();
            if sql.contains("SYS.TABLES") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "columns": ["TABLE_NAME"],
                    "rows": [["T001"], ["TCURX"], ["MARA"]]
                }))
            } else if sql.contains("SYS.TABLE_COLUMNS") && sql.contains("'T001'") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [
                        {"COLUMN_NAME": "MANDT", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"},
                        {"COLUMN_NAME": "BUKRS", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"},
                        {"COLUMN_NAME": "BUTXT", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "TRUE"},
                        {"COLUMN_NAME": "WAERS", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"}
                    ]
                }))
            } else if sql.contains("SYS.TABLE_COLUMNS") && sql.contains("'TCURX'") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [
                        {"COLUMN_NAME": "CURRKEY", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"},
                        {"COLUMN_NAME": "CURRDEC", "DATA_TYPE_NAME": "INTEGER", "IS_NULLABLE": "FALSE"}
                    ]
                }))
            } else if sql.contains("SYS.TABLE_COLUMNS") && sql.contains("'MARA'") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [
                        {"COLUMN_NAME": "MANDT", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"},
                        {"COLUMN_NAME": "MATNR", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"},
                        {"COLUMN_NAME": "MTART", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"},
                        {"COLUMN_NAME": "MEINS", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"},
                        {"COLUMN_NAME": "ZZ_EXPORT_ECCN", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "TRUE"}
                    ]
                }))
            } else if sql.contains("\"T001\"") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [
                        {"MANDT": "100", "BUKRS": "3000", "BUTXT": "Brenner-Kessler Precision K.K.", "WAERS": "JPY"}
                    ]
                }))
            } else if sql.contains("\"TCURX\"") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [{"CURRKEY": "JPY", "CURRDEC": "0"}]
                }))
            } else if sql.contains("\"MARA\"") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [
                        {"MANDT": "100", "MATNR": "BK-HSG-400", "MTART": "HALB", "MEINS": "ST", "ZZ_EXPORT_ECCN": "2B201"},
                        {"MANDT": "200", "MATNR": "BK-DECOY-HTTP", "MTART": "ROH", "MEINS": "EA", "ZZ_EXPORT_ECCN": "NO"}
                    ]
                }))
            } else {
                ResponseTemplate::new(200).set_body_json(json!({"rows": []}))
            }
        })
        .mount(&server)
        .await;

    let http_src = HanaHttpSqlSource::new(server.uri())
        .unwrap()
        .with_schema("SAPHANADB")
        .unwrap()
        .with_bearer_token("test-ro-token");

    // Write SQL MUST be rejected locally before hitting the HTTP server!
    assert!(
        http_src
            .execute_read_only_sql_async("DROP TABLE MARA")
            .await
            .is_err()
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 0);

    // Async reqwest snapshot -> ingest_hana_sandbox
    let mem_src = http_src
        .snapshot_to_memory_source(None)
        .await
        .expect("HTTP SQL snapshot");
    let db = TenantDb::open_in_memory().expect("open TenantDb");
    let report = ingest_hana_sandbox(&mem_src, &db, &HanaImportOptions::default())
        .expect("ingest HTTP SQL snapshot");
    assert_eq!(report.source_kind, HanaSourceKind::HttpSql);
    assert_eq!(report.scorecard.tables_imported, 3);
    assert_eq!(report.scorecard.columns_silently_dropped, 0);
    assert_eq!(report.scorecard.tie_out_checks.decoy_rows_filtered, 1);

    let hits = HanaSandboxStore::search_extensions(&db, "2B201", 10).unwrap();
    assert!(hits.iter().any(|h| h.entity_id == "BK-HSG-400"));
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_hana_mirror_enforces_read_only_and_ingests_sap_tables() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL unset; skipping live PostgreSQL HANA mirror test");
        return;
    };

    // 1. Seed a dedicated temporary SAPHANADB mirror schema using an admin connection.
    let schema = format!("bkq_pg_{}", uuid::Uuid::now_v7().simple());
    let (admin_client, admin_conn) = tokio_postgres::connect(&url, tokio_postgres::NoTls)
        .await
        .expect("admin postgres connect");
    tokio::spawn(async move {
        if let Err(e) = admin_conn.await {
            eprintln!("admin pg conn error: {e}");
        }
    });

    admin_client
        .batch_execute(&format!(
            r#"
            CREATE SCHEMA "{schema}";
            CREATE TABLE "{schema}"."T001" (
                "MANDT" TEXT, "BUKRS" TEXT, "BUTXT" TEXT, "ORT01" TEXT, "LAND1" TEXT, "WAERS" TEXT, "KTOPL" TEXT, "PERIV" TEXT
            );
            CREATE TABLE "{schema}"."T001K" ("MANDT" TEXT, "BWKEY" TEXT, "BUKRS" TEXT);
            CREATE TABLE "{schema}"."T001W" ("MANDT" TEXT, "WERKS" TEXT, "NAME1" TEXT, "BWKEY" TEXT, "ORT01" TEXT, "LAND1" TEXT);
            CREATE TABLE "{schema}"."TCURX" ("CURRKEY" TEXT, "CURRDEC" INTEGER);
            CREATE TABLE "{schema}"."MARA" (
                "MANDT" TEXT, "MATNR" TEXT, "MTART" TEXT, "MEINS" TEXT, "ZZ_EXPORT_ECCN" TEXT
            );
            CREATE TABLE "{schema}"."ACDOCA" (
                "RCLNT" TEXT, "RLDNR" TEXT, "RBUKRS" TEXT, "GJAHR" INTEGER, "BELNR" TEXT, "DOCLN" TEXT,
                "RACCT" TEXT, "BUDAT" TEXT, "BLART" TEXT, "KTOSL" TEXT, "RWCUR" TEXT, "WSL" NUMERIC(15,2),
                "RHCUR" TEXT, "HSL" NUMERIC(15,2), "RKCUR" TEXT, "KSL" NUMERIC(15,2), "ZZ_PRODUCT_LINE" TEXT
            );

            INSERT INTO "{schema}"."T001" VALUES
              ('100', '3000', 'Brenner-Kessler Precision K.K.', 'Nagoya', 'JP', 'JPY', 'BKCA', 'K4');
            INSERT INTO "{schema}"."T001K" VALUES ('100', '3010', '3000');
            INSERT INTO "{schema}"."T001W" VALUES ('100', '3010', 'Nagoya Hub', '3010', 'Nagoya', 'JP');
            INSERT INTO "{schema}"."TCURX" VALUES ('JPY', 0);
            INSERT INTO "{schema}"."MARA" VALUES
              ('100', 'BK-HSG-400', 'HALB', 'ST', '2B201'),
              ('200', 'BK-PG-DECOY', 'ROH', 'EA', 'NO');
            INSERT INTO "{schema}"."ACDOCA" VALUES
              ('100', '0L', '3000', 2026, '1900004891', '000001', '0000001300', '20260601', 'KR', '', 'USD', 10000.00, 'JPY', 15425.00, 'USD', 10000.00, 'ACTUATORS'),
              ('100', '0L', '3000', 2026, '1900004891', '000002', '0000002100', '20260601', 'KR', '', 'USD', -10000.00, 'JPY', -15425.00, 'USD', -10000.00, 'ACTUATORS'),
              ('200', '0L', '3000', 2026, '9900000001', '000001', '0000001100', '20260601', 'SA', '', 'JPY', 5000.00, 'JPY', 5000.00, 'USD', 3241.49, 'DECOY'),
              ('200', '0L', '3000', 2026, '9900000001', '000002', '0000003000', '20260601', 'SA', '', 'JPY', -5000.00, 'JPY', -5000.00, 'USD', -3241.49, 'DECOY');
            "#
        ))
        .await
        .expect("seed postgres HANA mirror");

    // 2. Connect via PostgresHanaMirrorSource (SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY).
    let mut pg_src = PostgresHanaMirrorSource::connect(&url, &schema)
        .await
        .expect("connect PostgresHanaMirrorSource");
    assert!(
        pg_src.verify_session_read_only().await.unwrap(),
        "PostgreSQL session MUST enforce READ ONLY at server layer"
    );
    assert!(
        pg_src
            .execute_read_only_sql_async(&format!("DELETE FROM \"{schema}\".\"MARA\""))
            .await
            .is_err()
    );

    let tables = pg_src.list_tables_async().await.unwrap();
    assert!(tables.contains(&"ACDOCA".to_string()));
    assert!(tables.contains(&"MARA".to_string()));

    // Snapshot without pre-filter so ingest_hana_sandbox counts client-200 decoys filtered!
    let mem_src = pg_src
        .snapshot_to_memory_source(None)
        .await
        .expect("snapshot postgres to memory source");

    let db = TenantDb::open_in_memory().expect("open TenantDb");
    let report = ingest_hana_sandbox(&mem_src, &db, &HanaImportOptions::default())
        .expect("ingest Postgres HANA mirror");
    assert_eq!(report.source_kind, HanaSourceKind::PostgresMirror);
    assert_eq!(report.scorecard.columns_silently_dropped, 0);
    assert_eq!(report.scorecard.tie_out_checks.decoy_rows_filtered, 3);
    assert_eq!(report.checksums.jpy_ap_invoice_total.as_deref(), Some("1542500"));

    // Clean up temporary test schema.
    let _ = admin_client
        .batch_execute(&format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"))
        .await;
}

#[test]
fn nhp_full_s4hana_production_ingestion_saphanadb_prefix_and_zero_pii_gdpr_leaks() {
    let source = build_nhp_schema_prefixed_sqlite_source().expect("build NHP SAPHANADB.* mirror");
    assert!(source.verify_connection_read_only().unwrap());

    let db = TenantDb::open_in_memory().expect("open TenantDb");
    let cfg = HanaImportConfig::from(HanaImportOptions {
        mandt: "300".to_string(),
        as_of_date: d(2026, 6, 15),
        mask_pii: true,
        pii_secret_key: Some("nhp-prod-key".to_string()),
        sandbox_id: "nordhavn-nhp-300".to_string(),
        target_kurst: "M".to_string(),
        commit: true,
    });

    let report = ingest_hana_sandbox_with_config(&source, &db, &cfg).expect("ingest NHP");
    assert_eq!(report.mandt, "300");
    assert!(report.scorecard.tie_out_checks.mandt_isolated);
    assert!(report.scorecard.tie_out_checks.mbew_mard_tieout);
    assert!(report.scorecard.tie_out_checks.acdoca_0l_balanced);
    assert!(report.scorecard.tie_out_checks.acdoca_2l_balanced);
    assert!(report.scorecard.tie_out_checks.excluded_clients.contains(&"000".to_string()));
    assert!(report.scorecard.tie_out_checks.excluded_clients.contains(&"200".to_string()));
    assert!(report.scorecard.tie_out_checks.decoy_rows_filtered >= 7);

    // Fail-closed GDPR denylist: PA0002, PA0009, PCL2, USR02, USH02 MUST be excluded!
    let gdpr_names: Vec<&str> = report
        .scorecard
        .tables_excluded_gdpr
        .iter()
        .map(|e| e.sap_table.as_str())
        .collect();
    for denied in ["PA0002", "PA0009", "PCL2", "USR02", "USH02"] {
        assert!(
            gdpr_names.contains(&denied),
            "expected GDPR sensitive table '{denied}' in tables_excluded_gdpr, got: {gdpr_names:?}"
        );
    }

    // Honest scorecard: first-class column coverage is genuinely computed (not hardcoded 100%)
    assert_eq!(report.scorecard.columns_silently_dropped, 0);
    assert!(report.scorecard.first_class_column_coverage_pct > 50.0);

    // Exhaustive ZERO-LEAK sweep across EVERY table in TenantDb SQLite (PII + GDPR secrets!)
    let forbidden_secrets = [
        "DE89370400440532013000",
        "DE12500105170648489890",
        "NO912345678MVA",
        "NO9912345678901",
        "treasury@nordicoffshore.no",
        "billing@kobemarine.jp",
        "Henrik",
        "Lindqvist",
        "19740812",
        "Kobe Marine Europe Clearing",
        "Kobe Marine Castings Beneficiary",
        "SECRET-EMP-DOB-19800101",
        "DE99999999999999999999",
        "SECRET-PAYROLL-CLUSTER-NHP",
        "SECRET-BCRYPT-HASH-ADMIN",
        "SECRET-OLD-HASH-ADMIN",
    ];
    db.with_reader(|conn| {
        let mut tstmt = conn.prepare(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        )?;
        let table_names: Vec<String> = tstmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        for tbl in table_names {
            let mut stmt = conn.prepare(&format!("SELECT * FROM \"{tbl}\""))?;
            let col_count = stmt.column_count();
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                for idx in 0..col_count {
                    if let Ok(text) = row.get::<_, String>(idx) {
                        let leaks = find_raw_pii_leaks(&text, &forbidden_secrets);
                        assert!(
                            leaks.is_empty(),
                            "PII/GDPR LEAK in TenantDb table '{tbl}': {leaks:?}"
                        );
                    }
                }
            }
        }
        Ok(())
    })
    .unwrap();

    // Basis & Fiscal: T000 EUR group ccy, FINSC_LEDGER, TVKO, V3 Apr-Mar FY2027 P003, OB52, T007A, SKB1.MITKZ
    let basis_proj: HanaBasisOrgProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::BASIS_ORG)
            .unwrap()
            .expect("basis projection");
    assert_eq!(basis_proj.topology.group_currency, Currency::EUR);
    assert_eq!(basis_proj.topology.ledgers.len(), 2);
    assert_eq!(
        basis_proj.topology.company_for_sales_org("1000", None).as_str(),
        "DE10"
    );
    assert_eq!(
        basis_proj.topology.company_for_sales_org("1000", Some("NO10")).as_str(),
        "NO10"
    );
    let fp = basis_proj.topology.resolve_fiscal_period("DE10", d(2026, 6, 15), None, None);
    assert_eq!(fp.year, 2027);
    assert_eq!(fp.period, 3);
    assert_eq!(
        basis_proj.topology.is_posting_period_open("DE10", "+", 2027, 3),
        Some(true)
    );
    assert_eq!(
        basis_proj.topology.is_posting_period_open("DE10", "+", 2026, 12),
        Some(false)
    );
    assert!(!basis_proj.cost_centers.is_empty());
    assert!(!basis_proj.profit_centers.is_empty());
    assert!(!basis_proj.wbs_elements.is_empty());

    db.with_reader(|conn| {
        let co_de = MasterStore::get::<CompanyRecord>(conn, "DE10")?.expect("DE10");
        assert_eq!(co_de.data.fiscal_year_start_month, 4, "V3 Apr-Mar must set fiscal_year_start_month=4");

        // STAS deleted BOM item NHP-OBS-BRG must be excluded!
        let bom = MasterStore::get::<BomRecord>(conn, "BOM-00009001-01")?.expect("NHP BOM");
        assert_eq!(bom.data.lines.len(), 2);
        assert!(!bom.data.lines.iter().any(|l| l.component_item_id.as_str() == "NHP-OBS-BRG"));

        // Work center KAKO BEGZT/ENDZT/PAUSE/NGRAD/ANZHL -> 1620 min/day, machine_count=2, CRTX EN name
        let wc = MasterStore::get::<bomcad_master::WorkCenterRecord>(conn, "DE11-NILES-G1")?
            .expect("DE11-NILES-G1");
        assert_eq!(wc.data.daily_capacity_minutes, 1620);
        assert_eq!(wc.data.machine_count, 2);
        assert_eq!(wc.data.name, "Niles ZP24 Gear Grinder");

        // PLPO ARBID='10000042' resolved to work center NILES-G1
        let rtg = MasterStore::get::<bomcad_master::RoutingRecord>(conn, "RTG-50000100")?
            .expect("NHP routing");
        assert_eq!(rtg.data.ops[0].work_center_id, "NILES-G1");

        // JEST I0045 TECO closed WO 00006001002 excluded from active MasterStore WorkOrders!
        assert!(MasterStore::get::<bomcad_master::WorkOrderRecord>(conn, "00006001001")?.is_some());
        assert!(MasterStore::get::<bomcad_master::WorkOrderRecord>(conn, "00006001002")?.is_none());
        Ok(())
    })
    .unwrap();

    // SD: TVKO VKORG->DE10 + BUKRS_VF->NO10, PRCD_ELEMENTS KRECH='A' on JPY, LIKP WBSTK, VBRK/VBRP, FPLA/FPLT
    let sd_proj: HanaSalesSdProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::SALES_SD)
            .unwrap()
            .expect("sd projection");
    let so101 = sd_proj.orders.iter().find(|o| o.vbeln == "0007000101").expect("SO 101");
    assert_eq!(so101.company_code, "DE10");
    assert!(so101.credit_blocked, "UKM_ITEM 750k+450k=1.2M > 1.0M limit must trigger credit_blocked");
    assert_eq!(so101.credit_over_limit, dec("200000"));
    assert_eq!(so101.lines[0].shipped_qty, dec("1"), "draft LIKP WBSTK='A' must NOT count as shipped");
    assert_eq!(so101.lines[0].open_qty, dec("1"));

    let so102 = sd_proj.orders.iter().find(|o| o.vbeln == "0007000102").expect("SO 102");
    assert_eq!(so102.company_code, "NO10");
    let k007 = so102.lines[0]
        .pricing_conditions
        .iter()
        .find(|c| c.kschl == "K007")
        .expect("K007 % condition");
    assert_eq!(
        k007.rate,
        dec("-5"),
        "KRECH='A' percentage on JPY order must stay -5%, NEVER multiplied 100x to -500!"
    );
    assert_eq!(sd_proj.billing_docs.len(), 2);
    assert!(sd_proj.billing_docs.iter().any(|b| b.vbeln == "0090005002" && b.is_cancelled));
    assert_eq!(sd_proj.billing_plans.len(), 1);
    assert_eq!(sd_proj.billing_plans[0].milestones.len(), 3);
    assert!(!sd_proj.customer_sales_areas.is_empty());

    // MM/MRP: EKBE.WRBTR=100k USD (not 1.05M NOK!), EKPO LOEKZ/ELIKZ, EKET, EINA/EINE, EBAN, PLAF, PBIM/PBED
    let proc_proj: HanaProcureMmProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::PROCURE_MM)
            .unwrap()
            .expect("procure projection");
    let po1 = proc_proj.purchase_orders.iter().find(|p| p.ebeln == "4500900001").expect("PO 4500900001");
    assert_eq!(po1.lines.len(), 2, "LOEKZ='L' deleted line 00020 must be filtered out");
    let line10 = po1.lines.iter().find(|l| l.ebelp == "00010").expect("line 00010");
    let gr_ev = line10.ekbe_history.iter().find(|e| e.vgabe == "1").expect("GR 101 event");
    assert_eq!(
        gr_ev.amount_scaled,
        dec("100000"),
        "EKBE must use WRBTR (100k USD), NOT local DMBTR (1.05M NOK)!"
    );
    assert_eq!(gr_ev.currency, Currency::USD);
    assert_eq!(gr_ev.local_amount_scaled, Some(dec("1050000")));
    assert_eq!(line10.schedule_lines.len(), 2, "EKET schedule lines must be populated");
    let line30 = po1.lines.iter().find(|l| l.ebelp == "00030").expect("line 00030");
    assert!(line30.elikz_delivery_completed);
    assert_eq!(line30.open_gr_qty, Decimal::ZERO);

    let mrp_proj: HanaMrpBomProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::MRP_BOM)
            .unwrap()
            .expect("mrp projection");
    assert_eq!(mrp_proj.purchasing_info_records.len(), 1);
    assert_eq!(
        mrp_proj.purchase_requisitions.iter().filter(|pr| !pr.is_closed_or_deleted).count(),
        1,
        "closed EBAN EBAKZ='X' must have is_closed_or_deleted=true and 0 open_qty"
    );
    assert_eq!(mrp_proj.planned_orders.len(), 1);
    assert_eq!(mrp_proj.pir_forecasts.len(), 1);

    // Finance: BSTAT='C' preserved, JPY blank KSL FX fallback (no double scaling!), SKB1.MITKZ, T093 Area 01=2L & 32=0L, CKMLCR CURTP 10/30
    let fin_proj: HanaFinanceProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::FINANCE_FI)
            .unwrap()
            .expect("finance projection");
    assert!(fin_proj.recon_accounts_ar.get("DE10").unwrap().contains(&"140000".to_string()));
    assert!(fin_proj.recon_accounts_ap.get("DE10").unwrap().contains(&"160000".to_string()));
    assert!(fin_proj.acdoca_lines.iter().any(|l| l.belnr == "0000000001" && l.is_carryforward));
    let jpy_exp = fin_proj
        .acdoca_lines
        .iter()
        .find(|l| l.belnr == "0019000101" && l.racct == "600000")
        .expect("JPY expense ACDOCA line");
    assert_eq!(jpy_exp.wsl, dec("165000"));
    assert_eq!(jpy_exp.hsl, dec("1000"));
    assert_eq!(jpy_exp.ksl, dec("1000"), "JPY blank KSL fallback must NOT double-scale by TCURX!");

    let asset = &fin_proj.fixed_assets[0];
    let area01 = asset.areas.iter().find(|a| a.afabe == "01").expect("Area 01");
    let area32 = asset.areas.iter().find(|a| a.afabe == "32").expect("Area 32");
    assert_eq!(area01.ledger, "2L", "T093 maps DE10 Area 01 to 2L HGB");
    assert_eq!(area32.ledger, "0L", "T093 maps DE10 Area 32 to 0L IFRS");
    assert_eq!(area01.acquisition_cost, dec("1550000"), "ANLC latest GJAHR=2027 KANSW+ANSWL");
    assert_eq!(fin_proj.material_ledger.len(), 2);

    // Treasury, Change Audit (CDPOS value-aware masking!), Ops WM/PM/QM, and Engineering PLM (AFPO/AFVC/CAWN/AEOI)
    let tr_proj: HanaTreasuryProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::TREASURY_FI)
            .unwrap()
            .expect("treasury projection");
    assert_eq!(tr_proj.bank_statements.len(), 1);
    assert_eq!(tr_proj.payment_runs.len(), 1);
    assert_eq!(tr_proj.cash_flows.len(), 2);
    assert_eq!(tr_proj.vat_codes.len(), 3);
    assert!(!tr_proj.ob52_periods.is_empty());

    let audit_proj: HanaChangeAuditProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::CHANGE_AUDIT)
            .unwrap()
            .expect("change audit projection");
    let iban_chg = audit_proj.changes.iter().find(|e| e.fname == "IBAN").expect("IBAN change");
    assert!(iban_chg.pii_masked);
    assert!(iban_chg.is_sensitive_bank_change);
    assert_ne!(iban_chg.value_old, "DE89370400440532013000");
    assert_ne!(iban_chg.value_new, "DE12500105170648489890");
    let zterm_chg = audit_proj.changes.iter().find(|e| e.fname == "ZTERM").expect("ZTERM change");
    assert!(!zterm_chg.pii_masked);
    assert_eq!(zterm_chg.value_old, "NT30");
    assert_eq!(zterm_chg.value_new, "NT45");

    let ops_proj: HanaOpsWmPmQmProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::OPS_WM_PM_QM)
            .unwrap()
            .expect("ops WM/PM/QM projection");
    assert_eq!(ops_proj.wm_quants.len(), 2);
    assert_eq!(ops_proj.equipment.len(), 1);
    assert_eq!(ops_proj.equipment[0].work_center.as_deref(), Some("NILES-G1"));
    assert_eq!(ops_proj.maintenance_orders.len(), 1);
    assert!(ops_proj.maintenance_orders[0].is_breakdown);
    assert_eq!(ops_proj.quality_notifications.len(), 1);
    assert_eq!(
        ops_proj.quality_notifications[0].reference_eco_aennr.as_deref(),
        Some("ECO-NHP-02")
    );

    let plm_proj: HanaEngineeringPlmProjection =
        HanaSandboxStore::load_domain_projection(&db, domain_keys::ENGINEERING_PLM)
            .unwrap()
            .expect("plm projection");
    let wo1 = plm_proj.production_orders.iter().find(|w| w.aufnr == "00006001001").expect("WO 1");
    assert!(!wo1.is_closed_or_deleted);
    assert_eq!(wo1.operations.len(), 1);
    assert_eq!(wo1.operations[0].work_center, "NILES-G1");
    assert_eq!(wo1.wbs_id.as_deref(), Some("WBS-VESSEL-901"));
    let wo2 = plm_proj.production_orders.iter().find(|w| w.aufnr == "00006001002").expect("WO 2");
    assert!(wo2.is_closed_or_deleted, "JEST I0045 must flag WO 2 as closed");
    assert_eq!(plm_proj.change_masters[0].objects[0].object_type, "MARA");
    assert_eq!(plm_proj.change_masters[0].objects[0].to_rev, "B");
    assert_eq!(plm_proj.classifications[0].allowed_values.get("ICE_CLASS").map(Vec::len), Some(3));

    // T3 Custom table bounded inline preview (<=100) + full pagination on 120-row ZNH_THRUSTER_SPEC!
    let preview = HanaSandboxStore::list_custom_table_preview(&db, "ZNH_THRUSTER_SPEC", 100).unwrap();
    assert_eq!(preview.total_rows, 120);
    assert_eq!(preview.rows.len(), 100);
    assert!(preview.rows_truncated);
    let page2 = HanaSandboxStore::query_custom_table_page(&db, "ZNH_THRUSTER_SPEC", 50, 100).unwrap();
    assert_eq!(page2.total_rows, 120);
    assert_eq!(page2.rows.len(), 20);
    assert!(!page2.rows_truncated);
}

#[test]
fn resync_idempotency_produces_zero_balance_doubling() {
    let source = build_nhp_sqlite_source().expect("build NHP mirror");
    let db = TenantDb::open_in_memory().expect("open TenantDb");
    let cfg = HanaImportConfig::from(HanaImportOptions {
        mandt: "300".to_string(),
        as_of_date: d(2026, 6, 15),
        mask_pii: true,
        pii_secret_key: Some("idem-key".to_string()),
        sandbox_id: "nhp-idem".to_string(),
        target_kurst: "M".to_string(),
        commit: true,
    });

    let r1 = ingest_hana_sandbox_with_config(&source, &db, &cfg).expect("first sync");
    let ev_count_1 = db.query(&EventFilter::default()).unwrap().len();
    let stock_1 = StockLedger::project(&db, &CompanyCode::new("DE10"))
        .unwrap()
        .part_summary(&"NHP-GEAR-BEVEL".into())
        .total_on_hand;

    // Re-sync identical HANA mirror a second time -> deterministic EventIds must prevent ALL doubling!
    let r2 = ingest_hana_sandbox_with_config(&source, &db, &cfg).expect("second sync");
    let ev_count_2 = db.query(&EventFilter::default()).unwrap().len();
    let stock_2 = StockLedger::project(&db, &CompanyCode::new("DE10"))
        .unwrap()
        .part_summary(&"NHP-GEAR-BEVEL".into())
        .total_on_hand;

    assert_eq!(ev_count_1, ev_count_2, "re-sync must NOT append duplicate EventStore events!");
    assert_eq!(stock_1, stock_2, "re-sync must NOT double inventory balances!");
    assert_eq!(r1.checksums.manifest_sha256, r2.checksums.manifest_sha256);

    let cmp = HanaSandboxStore::compare_vs_source_live(&db, &source).unwrap();
    assert!(cmp.ingestion_variance_zero, "live compare after re-sync must have 0 variance");
}

#[test]
fn compare_vs_source_live_detects_real_mutations_and_full_three_store_reset_rolls_back_all() {
    let source = build_nhp_sqlite_source().expect("build NHP mirror");
    let db = TenantDb::open_in_memory().expect("open TenantDb");
    let cfg = HanaImportConfig::from(HanaImportOptions {
        mandt: "300".to_string(),
        as_of_date: d(2026, 6, 15),
        mask_pii: true,
        pii_secret_key: Some("reset-key".to_string()),
        sandbox_id: "nhp-reset".to_string(),
        target_kurst: "M".to_string(),
        commit: true,
    });

    ingest_hana_sandbox_with_config(&source, &db, &cfg).expect("ingest NHP");

    // 1. Clean baseline: live compare against source has exact ZERO variance
    let clean = HanaSandboxStore::compare_vs_source_live(&db, &source).unwrap();
    assert!(clean.ingestion_variance_zero, "expected 0 variance on fresh sandbox: {clean:#?}");
    assert_eq!(clean.local_delta_count, 0);

    // 2. Mutate ALL THREE stores: MasterStore (PO price), EventStore (manual JE), HanaSandboxStore (delta)
    db.with_writer_tx(|tx| {
        let stored = MasterStore::get::<bomcad_master::PurchaseOrderRecord>(tx, "4500900001")?
            .expect("PO 4500900001");
        let mut po = stored.data;
        po.lines[0].unit_cost += dec("1000");
        MasterStore::update(tx, &po, stored.version)?;
        Ok(())
    })
    .unwrap();

    let manual_je = JournalEntry {
        id: "MANUAL-SANDBOX-JE-1".to_string(),
        company: CompanyCode::new("DE10"),
        posting_date: d(2026, 6, 15),
        document_date: d(2026, 6, 15),
        period: bomcad_erp_core::FiscalPeriod::new(2027, 3).unwrap(),
        reference: "MANUAL-01".to_string(),
        source_event_id: None,
        reverses_entry_id: None,
        lines: vec![
            bomcad_erp_core::JournalLine {
                account: bomcad_erp_core::AccountCode::new("120000"),
                debit: dec("5000"),
                credit: Decimal::ZERO,
                currency: Currency::EUR,
                functional_debit: dec("5000"),
                functional_credit: Decimal::ZERO,
                functional_currency: Currency::EUR,
                cost_center: None,
                wbs: None,
                partner_company: None,
                part_id: None,
                lot_id: None,
                dimensions: Some(bomcad_erp_core::DimensionTags::new().with_ledger("0L")),
                memo: "What-if cash injection".to_string(),
            },
            bomcad_erp_core::JournalLine {
                account: bomcad_erp_core::AccountCode::new("400000"),
                debit: Decimal::ZERO,
                credit: dec("5000"),
                currency: Currency::EUR,
                functional_debit: Decimal::ZERO,
                functional_credit: dec("5000"),
                functional_currency: Currency::EUR,
                cost_center: None,
                wbs: None,
                partner_company: None,
                part_id: None,
                lot_id: None,
                dimensions: Some(bomcad_erp_core::DimensionTags::new().with_ledger("0L")),
                memo: "What-if revenue".to_string(),
            },
        ],
        posted_by: "sandbox-tester".to_string(),
    };
    let ev = bomcad_erp_core::EventEnvelope::new(
        CompanyCode::new("DE10"),
        None,
        "sandbox-tester",
        "test",
        "journal",
        manual_je.id.clone(),
        "journal.posted",
        serde_json::to_value(&manual_je).unwrap(),
    );
    db.append(&[ev]).unwrap();

    HanaSandboxStore::record_sandbox_delta(
        &db,
        "purchase_order",
        "4500900001",
        "override_price",
        "Simulated +$1000 unit price increase",
        json!({"unit_price": "50000"}),
        json!({"unit_price": "51000"}),
        "sandbox-tester",
    )
    .unwrap();

    // 3. Live compare MUST detect BOTH the GL (+5000 EUR) and PO (+4000 USD) variances!
    let dirty = HanaSandboxStore::compare_vs_source_live(&db, &source).unwrap();
    assert!(!dirty.ingestion_variance_zero, "live compare MUST fail after sandbox mutations!");
    assert!(
        dirty
            .parity_checks
            .iter()
            .any(|c| c.metric.contains("0L:DE10") && c.variance == "5000" && !c.passed),
        "expected +5000 EUR variance on 0L:DE10: {:#?}",
        dirty.parity_checks
    );
    assert!(
        dirty
            .parity_checks
            .iter()
            .any(|c| c.metric.contains("USD") && c.variance == "4000" && !c.passed),
        "expected +4000 USD PO variance: {:#?}",
        dirty.parity_checks
    );

    // 4. Full 3-store atomic reset rolls back MasterStore + EventStore + HanaSandboxStore!
    let reset = HanaSandboxStore::reset_to_snapshot_detailed(&db).unwrap();
    assert_eq!(reset.reverted_delta_count, 1);
    assert_eq!(reset.reverted_event_count, 1);
    assert!(reset.restored_master_rows > 0);
    assert!(reset.restored_domain_projections >= 10);

    let after_reset = HanaSandboxStore::compare_vs_source_live(&db, &source).unwrap();
    assert!(
        after_reset.ingestion_variance_zero,
        "expected 0 variance across all 3 stores after reset: {after_reset:#?}"
    );
    assert_eq!(after_reset.local_delta_count, 0);
}

#[test]
fn native_hana_export_as_csv_layout_ingests_nhp_with_full_parity() {
    let dir = tempfile::tempdir().expect("tempdir");
    let export_dir = dir.path().join("hana_export");
    let count = export_nhp_native_hana_csv_dir(&export_dir).expect("export native HANA CSV dir");
    assert!(count >= 50);

    let csv_src = HanaCsvExportDirSource::open(&export_dir).expect("open native HANA export dir");
    // describe_table parses create.sql DDL metadata cleanly without scanning data file
    let acdoca_cols = csv_src.describe_table("ACDOCA").unwrap();
    assert!(acdoca_cols.iter().any(|c| c.name == "RCLNT"));
    assert!(acdoca_cols.iter().any(|c| c.name == "GJAHR" && c.data_type == "INTEGER"));

    let db = TenantDb::open_in_memory().expect("open TenantDb");
    let cfg = HanaImportConfig::from(HanaImportOptions {
        mandt: "300".to_string(),
        as_of_date: d(2026, 6, 15),
        mask_pii: true,
        sandbox_id: "nhp-native-csv".to_string(),
        ..Default::default()
    });
    let report = ingest_hana_sandbox_with_config(&csv_src, &db, &cfg).expect("ingest native HANA CSV");
    assert_eq!(report.source_kind, HanaSourceKind::CsvExportDir);
    assert!(report.scorecard.tie_out_checks.mandt_isolated);
    assert!(report.scorecard.tie_out_checks.mbew_mard_tieout);
    assert!(report.scorecard.tables_excluded_gdpr.len() >= 5);
}

#[test]
fn honest_scorecard_flags_mbew_mard_mismatch_and_gdpr_opt_in_works() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    populate_nhp_sqlite(&conn).unwrap();
    // Deliberately break MBEW.LBKUM for NHP-AZI-3500 (MARD=2, set MBEW.LBKUM=99!)
    conn.execute(
        "UPDATE \"MBEW\" SET \"LBKUM\" = '99' WHERE \"MATNR\" = 'NHP-AZI-3500'",
        [],
    )
    .unwrap();
    let src = SqliteHanaMirrorSource::from_connection_readonly(conn, "MBEW mismatch test").unwrap();
    let db = TenantDb::open_in_memory().unwrap();
    let cfg = HanaImportConfig::from(HanaImportOptions {
        mandt: "300".to_string(),
        as_of_date: d(2026, 6, 15),
        mask_pii: true,
        sandbox_id: "nhp-mismatch".to_string(),
        ..Default::default()
    })
    .with_allow_gdpr_sensitive_tables(true);
    let report = ingest_hana_sandbox_with_config(&src, &db, &cfg).expect("ingest");
    assert!(
        !report.scorecard.tie_out_checks.mbew_mard_tieout,
        "honest scorecard MUST flag MBEW.LBKUM=99 vs MARD=2 mismatch!"
    );
    assert!(
        report
            .scorecard
            .tie_out_checks
            .notes
            .iter()
            .any(|n| n.contains("MBEW/MARD mismatch"))
    );
    assert!(
        report.scorecard.tables_excluded_gdpr.is_empty(),
        "explicit allow_gdpr_sensitive_tables=true should bypass denylist"
    );
}

#[tokio::test]
async fn http_sql_source_basic_auth_pagination_and_mandt_pushdown_via_wiremock() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/sql"))
        .and(header("X-Hana-Read-Only", "true"))
        .and(header("Authorization", "Basic cm9fdXNlcjpyb19wYXNz")) // base64("ro_user:ro_pass")
        .respond_with(|req: &wiremock::Request| {
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let sql = body
                .get("sql")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_uppercase();
            if sql.contains("SYS.TABLES") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [{"TABLE_NAME": "T001"}, {"TABLE_NAME": "MARA"}]
                }))
            } else if sql.contains("SYS.TABLE_COLUMNS") && sql.contains("'T001'") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [
                        {"COLUMN_NAME": "MANDT", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"},
                        {"COLUMN_NAME": "BUKRS", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"},
                        {"COLUMN_NAME": "BUTXT", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "TRUE"},
                        {"COLUMN_NAME": "WAERS", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"}
                    ]
                }))
            } else if sql.contains("SYS.TABLE_COLUMNS") && sql.contains("'MARA'") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [
                        {"COLUMN_NAME": "MANDT", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"},
                        {"COLUMN_NAME": "MATNR", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"},
                        {"COLUMN_NAME": "MTART", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"},
                        {"COLUMN_NAME": "MEINS", "DATA_TYPE_NAME": "NVARCHAR", "IS_NULLABLE": "FALSE"}
                    ]
                }))
            } else if sql.contains("GROUP BY") && sql.contains("\"MARA\"") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [{"MANDT": "200", "CNT": "4"}]
                }))
            } else if sql.contains("GROUP BY") {
                ResponseTemplate::new(200).set_body_json(json!({"rows": []}))
            } else if sql.contains("\"T001\"") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [{"MANDT": "300", "BUKRS": "DE10", "BUTXT": "Nordhavn", "WAERS": "EUR"}]
                }))
            } else if sql.contains("\"MARA\"") && sql.contains("OFFSET 0") {
                assert!(sql.contains("WHERE \"MANDT\" = '300'"));
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [
                        {"MANDT": "300", "MATNR": "M-1", "MTART": "FERT", "MEINS": "ST"},
                        {"MANDT": "300", "MATNR": "M-2", "MTART": "HALB", "MEINS": "ST"}
                    ]
                }))
            } else if sql.contains("\"MARA\"") && sql.contains("OFFSET 2") {
                ResponseTemplate::new(200).set_body_json(json!({
                    "rows": [
                        {"MANDT": "300", "MATNR": "M-3", "MTART": "ROH", "MEINS": "ST"}
                    ]
                }))
            } else {
                ResponseTemplate::new(200).set_body_json(json!({"rows": []}))
            }
        })
        .mount(&server)
        .await;

    let http_src = HanaHttpSqlSource::new(server.uri())
        .unwrap()
        .with_schema("SAPHANADB")
        .unwrap()
        .with_basic_auth("ro_user", "ro_pass")
        .with_timeout(std::time::Duration::from_secs(15))
        .unwrap()
        .with_page_size(2);

    let mem_src = http_src
        .snapshot_to_memory_source_with_options(Some("300"), None, None, None, false)
        .await
        .expect("HTTP paginated snapshot with MANDT pushdown");
    let db = TenantDb::open_in_memory().unwrap();
    let cfg = HanaImportConfig::from(HanaImportOptions {
        mandt: "300".to_string(),
        as_of_date: d(2026, 6, 15),
        sandbox_id: "http-paginated".to_string(),
        ..Default::default()
    });
    let report = ingest_hana_sandbox_with_config(&mem_src, &db, &cfg).expect("ingest");
    assert_eq!(report.scorecard.tie_out_checks.decoy_rows_filtered, 4);
    assert!(report.scorecard.tie_out_checks.excluded_clients.contains(&"200".to_string()));
    assert_eq!(report.dual_write_counts.items, 3);
}
