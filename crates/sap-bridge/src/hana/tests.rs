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

    // Verify TenantDb schema version stays strictly 1 (never breaking platform-db v1 migration test!)
    let schema_ver = db.with_reader(current_schema_version).unwrap();
    assert_eq!(schema_ver, LATEST_SCHEMA_VERSION);
    assert_eq!(schema_ver, 1);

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
