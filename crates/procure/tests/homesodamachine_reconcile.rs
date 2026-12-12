use std::fs;
use std::path::Path;

use rust_decimal::Decimal;
use tempfile::tempdir;

use bomcad_erp_core::{Currency, ErpError, EventStore, JsonlSqliteStore, Money};
use bomcad_procure::reconcile_homesodamachine;

const LIVE_HSM_ROOT: &str = "/Users/derekbredensteiner/Developer/homesodamachine";

#[test]
fn reconcile_live_homesodamachine_ledger_read_only() {
    let hsm_root = Path::new(LIVE_HSM_ROOT);
    if !hsm_root.join("hardware").join("ledger").is_dir() {
        eprintln!(
            "Skipping live homesodamachine reconciliation test: '{}' not present on disk.",
            hsm_root.display()
        );
        return;
    }

    let tmp_store = tempdir().expect("create isolated temp store dir");
    let report = reconcile_homesodamachine(hsm_root, tmp_store.path())
        .expect("reconcile_homesodamachine should succeed");

    println!(
        "\n=== Live homesodamachine Reconciliation Metrics ===\n{}",
        serde_json::to_string_pretty(&report).unwrap()
    );

    assert!(
        report.discrepancies.is_empty(),
        "expected 0 unexplained discrepancies, found: {:?}",
        report.discrepancies
    );
    assert!(report.is_clean(), "reconciliation report must be clean");
    assert!(report.bom_is_acyclic, "BOM graph must be acyclic");
    assert_eq!(
        report.purchase_spend_delta,
        Money::zero(Currency::USD),
        "computed purchase spend must equal summary spend to the exact cent"
    );

    assert!(report.parts_total > 0);
    assert!(report.bom_assemblies > 0);
    assert!(report.bom_edges > 0);
    assert!(report.purchase_lines_contributing > 0);
    assert!(report.purchase_spend_computed.is_positive());
    assert!(report.stock_resources_total > 0);
    assert!(report.labor_operations > 0);
    assert!(report.labor_total_minutes > Decimal::ZERO);
    assert!(report.machine_time_operations > 0);
    assert!(report.machine_time_declared_minutes > Decimal::ZERO);
    assert!(report.fitted_checks_total > 0);
    assert!(report.events_ingested > 0);
    assert_eq!(
        report.csv_purchase_rows_verified,
        Some(report.purchase_lines_total)
    );

    // Verify isolated JsonlSqliteStore persisted all events and reloads cleanly from JSONL shards.
    let reopened = JsonlSqliteStore::open(tmp_store.path()).expect("reopen JsonlSqliteStore");
    assert_eq!(reopened.latest_seq().unwrap(), report.events_ingested);
}

#[test]
fn reconcile_synthetic_ledger_clean_and_guards_against_writing_into_source() {
    let fixture = tempdir().unwrap();
    let ledger_dir = fixture.path().join("hardware").join("ledger");
    fs::create_dir_all(&ledger_dir).unwrap();

    fs::write(
        ledger_dir.join("materials.json"),
        r#"{
            "schema": 1,
            "roots": ["P-ASM"],
            "cost_root": "P-ASM",
            "materials": [
                {
                    "id": "P-ASM",
                    "description": "Top Assembly",
                    "kind": "assembly",
                    "bom": { "items": [ { "material": "P-PART", "quantity": 2, "unit": "ea" } ] }
                },
                {
                    "id": "P-PART",
                    "description": "Bolt",
                    "kind": "purchased"
                }
            ]
        }"#,
    )
    .unwrap();

    fs::write(
        ledger_dir.join("purchases.export.json"),
        r#"{
            "schema_version": 1,
            "as_of": "2026-10-01",
            "currency_scales": { "USD": 2 },
            "orders": [
                {
                    "order_id": "v1:ORD-1",
                    "vendor": "VendorOne",
                    "reference": "ORD-1",
                    "order_date": { "precision": "day", "value": "2026-09-15" },
                    "purchase_ids": ["pur-1"],
                    "allocation_status": "all_project"
                }
            ],
            "purchases": [
                {
                    "purchase_id": "pur-1",
                    "ledger_purchase_id": "L-1",
                    "vendor": "VendorOne",
                    "description": "Bolts pack",
                    "section": "1",
                    "purpose": "components",
                    "stream": "purchase",
                    "record_role": "purchase",
                    "fulfillment": "ACQUIRED",
                    "contributes": true,
                    "currency": "USD",
                    "amount_minor": 1250,
                    "quantity": 10,
                    "order_ids": ["v1:ORD-1"],
                    "order_date": { "precision": "day", "value": "2026-09-15" }
                }
            ],
            "events": [
                {
                    "event_id": "evt-1",
                    "event_type": "charge",
                    "vendor": "VendorOne",
                    "currency": "USD",
                    "amount_minor": 1250,
                    "confirmation": "confirmed",
                    "event_date": { "precision": "day", "value": "2026-09-15" }
                }
            ],
            "allocations": [
                {
                    "allocation_id": "alloc-1",
                    "event_id": "evt-1",
                    "order_id": "v1:ORD-1",
                    "purchase_id": "pur-1",
                    "currency": "USD",
                    "amount_minor": 1250
                }
            ],
            "summary": {
                "fulfillment": {
                    "by_status": [
                        { "fulfillment": "ACQUIRED", "currency": "USD", "amount_minor": 1250 }
                    ]
                },
                "procurement": {
                    "totals": [ { "currency": "USD", "total_minor": 1250 } ],
                    "purpose_totals": [ { "purpose": "components", "currency": "USD", "amount_minor": 1250 } ],
                    "monthly": [ { "month": "2026-09", "currency": "USD", "total_minor": 1250 } ],
                    "undated_unallocated": []
                }
            },
            "validation": { "errors": [], "warnings": [] }
        }"#,
    )
    .unwrap();

    fs::write(
        ledger_dir.join("stock.json"),
        r#"{
            "schema": 3,
            "opening": { "asOf": "2026-10-01" },
            "resources": [
                {
                    "id": "Bolts",
                    "name": "Bolts",
                    "unit": "pieces",
                    "materials": ["P-PART"],
                    "purchases": [ { "id": "pur-1", "packSize": 10, "quantity": 1 } ],
                    "deducted": 2
                }
            ],
            "events": []
        }"#,
    )
    .unwrap();

    fs::write(
        ledger_dir.join("labor.md"),
        "# Labor\n\nCosted at [$100](LABOR_RATE) per hour.\n\n\
         ## 1. Assembly\n\n\
         | Operation | Notes | Minutes |\n|---|---|---:|\n\
         | Tighten bolts | Torque | 15 <!--parts P-ASM P-PART--> |\n\
         | **Assembly** | | **[15](LAB_SEC1)** |\n\n\
         ## Totals\n\n\
         | Section | Time |\n|---|---:|\n\
         | **Per-unit total** | **[15 m](LAB_HM)** |\n",
    )
    .unwrap();

    fs::write(
        ledger_dir.join("machine-time.md"),
        "# Machine Time\n\n\
         ## 1. Printing\n\n\
         | Group | Hours |\n|---|---:|\n\
         | Frame | [2.5](MT_H_FRAME) |\n\
         | **Printing** | **[2.5](MT_H_PRINT)** |\n\n\
         ## Turnaround\n\n\
         | Stage | Hours |\n|---|---:|\n\
         | **Turnaround** | **[3.0](MT_H_TURN)** |\n",
    )
    .unwrap();

    fs::write(
        ledger_dir.join("fitted.json"),
        r#"{
            "purpose": "test",
            "fitted": [
                {
                    "material": "P-ASM",
                    "date": "2026-09-20",
                    "said": "Fits great",
                    "tried": "bolt fit test"
                }
            ]
        }"#,
    )
    .unwrap();

    // Guard check: refusing to write JsonlSqliteStore inside source repo.
    let bad_store_dir = fixture.path().join("inside-store");
    let err = reconcile_homesodamachine(fixture.path(), &bad_store_dir).unwrap_err();
    assert!(matches!(err, ErpError::Validation(_)));

    // Clean run in separate temp dir.
    let isolated_store = tempdir().unwrap();
    let report = reconcile_homesodamachine(fixture.path(), isolated_store.path()).unwrap();
    assert!(report.is_clean(), "discrepancies: {:?}", report.discrepancies);
    assert_eq!(report.parts_total, 2);
    assert_eq!(report.bom_edges, 1);
    assert_eq!(report.bom_max_depth, 1);
    assert_eq!(report.purchase_spend_computed, Money::from_minor(1250, Currency::USD));
    assert_eq!(report.labor_total_minutes, Decimal::from(15));
    assert_eq!(report.machine_time_declared_minutes, Decimal::from(150));
    assert_eq!(report.fitted_checks_total, 1);
    assert!(report.events_ingested >= 8);
}

#[test]
fn reconcile_detects_bom_cycle_and_spend_mismatch() {
    let fixture = tempdir().unwrap();
    let ledger_dir = fixture.path().join("hardware").join("ledger");
    fs::create_dir_all(&ledger_dir).unwrap();

    // Cyclic BOM: A -> B -> A
    fs::write(
        ledger_dir.join("materials.json"),
        r#"{
            "schema": 1,
            "roots": ["A"],
            "materials": [
                { "id": "A", "description": "A", "kind": "assembly", "bom": { "items": [ { "material": "B", "quantity": 1, "unit": "ea" } ] } },
                { "id": "B", "description": "B", "kind": "assembly", "bom": { "items": [ { "material": "A", "quantity": 1, "unit": "ea" } ] } }
            ]
        }"#,
    )
    .unwrap();

    // Summary off by 1 cent!
    fs::write(
        ledger_dir.join("purchases.export.json"),
        r#"{
            "schema_version": 1,
            "currency_scales": { "USD": 2 },
            "orders": [],
            "purchases": [
                {
                    "purchase_id": "p1",
                    "vendor": "V1",
                    "description": "Item",
                    "section": "1",
                    "purpose": "components",
                    "stream": "purchase",
                    "record_role": "purchase",
                    "fulfillment": "ACQUIRED",
                    "contributes": true,
                    "currency": "USD",
                    "amount_minor": 1000
                }
            ],
            "events": [],
            "allocations": [],
            "summary": {
                "fulfillment": { "by_status": [ { "fulfillment": "ACQUIRED", "currency": "USD", "amount_minor": 999 } ] },
                "procurement": {
                    "totals": [ { "currency": "USD", "total_minor": 999 } ],
                    "purpose_totals": [ { "purpose": "components", "currency": "USD", "amount_minor": 999 } ],
                    "monthly": [],
                    "undated_unallocated": [ { "currency": "USD", "total_minor": 999 } ]
                }
            },
            "validation": { "errors": [], "warnings": [] }
        }"#,
    )
    .unwrap();

    fs::write(ledger_dir.join("stock.json"), r#"{"schema": 3, "resources": [], "events": []}"#).unwrap();
    fs::write(ledger_dir.join("labor.md"), "# Labor\n").unwrap();
    fs::write(ledger_dir.join("machine-time.md"), "# MT\n").unwrap();
    fs::write(ledger_dir.join("fitted.json"), r#"{"fitted": []}"#).unwrap();

    let store_dir = tempdir().unwrap();
    let report = reconcile_homesodamachine(fixture.path(), store_dir.path()).unwrap();
    assert!(!report.is_clean());
    assert!(!report.bom_is_acyclic);
    assert_eq!(report.purchase_spend_delta, Money::from_minor(1, Currency::USD));
    assert!(report.discrepancies.iter().any(|d| d.contains("BOM cycle")));
    assert!(report.discrepancies.iter().any(|d| d.contains("purchase spend mismatch")));
}
