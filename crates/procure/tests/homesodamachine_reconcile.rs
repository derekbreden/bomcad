use std::fs;
use std::path::Path;

use rust_decimal::Decimal;
use tempfile::tempdir;

use bomcad_erp_core::{Currency, ErpError, EventStore, JsonlSqliteStore, Money};
use bomcad_procure::reconcile_homesodamachine;

fn live_hsm_root() -> Option<std::path::PathBuf> {
    std::env::var_os("BOMCAD_HSM_ROOT")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
}

#[test]
fn reconcile_live_homesodamachine_ledger_read_only() {
    let Some(hsm_root) = live_hsm_root() else {
        eprintln!(
            "Skipping live homesodamachine reconciliation test: BOMCAD_HSM_ROOT not set."
        );
        return;
    };
    if !hsm_root.join("hardware").join("ledger").is_dir() {
        eprintln!(
            "Skipping live homesodamachine reconciliation test: '{}' not present on disk.",
            hsm_root.display()
        );
        return;
    }

    let tmp_store = tempdir().expect("create isolated temp store dir");
    let report = reconcile_homesodamachine(&hsm_root, tmp_store.path())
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

#[test]
fn rt5_p0_01_read_only_guard_blocks_dotdot_traversal_and_relative_paths() {
    let parent = tempdir().unwrap();
    let hsm_ro = parent.path().join("hsm_ro");
    let ledger_dir = hsm_ro.join("hardware").join("ledger");
    fs::create_dir_all(&ledger_dir).unwrap();

    fs::write(ledger_dir.join("materials.json"), r#"{"schema":1,"roots":[],"materials":[]}"#).unwrap();
    fs::write(
        ledger_dir.join("purchases.export.json"),
        r#"{"schema_version":1,"currency_scales":{"USD":2},"orders":[],"purchases":[],"events":[],"allocations":[],"summary":{"fulfillment":{"by_status":[]},"procurement":{"totals":[],"purpose_totals":[],"monthly":[],"undated_unallocated":[]}},"validation":{"errors":[],"warnings":[]}}"#,
    )
    .unwrap();
    fs::write(ledger_dir.join("stock.json"), r#"{"schema":3,"resources":[],"events":[]}"#).unwrap();
    fs::write(ledger_dir.join("labor.md"), "# Labor\n").unwrap();
    fs::write(ledger_dir.join("machine-time.md"), "# MT\n").unwrap();
    fs::write(ledger_dir.join("fitted.json"), r#"{"fitted":[]}"#).unwrap();

    // Vector A: nonexistent intermediate dir followed by '..' traversing back into hsm_ro.
    let traversal = parent.path().join("nonexistent_dir/../hsm_ro/pwned_traversal");
    let err_a = reconcile_homesodamachine(&hsm_ro, &traversal).unwrap_err();
    assert!(matches!(err_a, ErpError::Validation(_)));
    assert!(!hsm_ro.join("pwned_traversal").exists());

    // Vector B: relative path resolving into hsm_ro without mutating global CWD.
    let cwd = std::env::current_dir().unwrap();
    let canon_hsm = fs::canonicalize(&hsm_ro).unwrap();
    let canon_cwd = fs::canonicalize(&cwd).unwrap();
    let mut rel = std::path::PathBuf::new();
    for _ in canon_cwd.components().skip(1) {
        rel.push("..");
    }
    for comp in canon_hsm.components().skip(1) {
        rel.push(comp.as_os_str());
    }
    rel.push("pwned_relative");
    assert!(rel.is_relative());
    let err_b = reconcile_homesodamachine(&hsm_ro, &rel).unwrap_err();
    assert!(matches!(err_b, ErpError::Validation(_)));
    assert!(!hsm_ro.join("pwned_relative").exists());
}

#[test]
fn rt5_p1_01_sourcing_catalog_rebuild_succeeds_after_reconcile_homesodamachine() {
    use bomcad_procure::SourcingCatalog;

    let fixture = tempdir().unwrap();
    let ledger_dir = fixture.path().join("hardware").join("ledger");
    fs::create_dir_all(&ledger_dir).unwrap();

    fs::write(
        ledger_dir.join("materials.json"),
        r#"{"schema":1,"roots":["P1"],"materials":[{"id":"P1","description":"Part 1","kind":"bought"}]}"#,
    )
    .unwrap();
    fs::write(
        ledger_dir.join("purchases.export.json"),
        r#"{
            "schema_version": 1,
            "currency_scales": { "USD": 2 },
            "orders": [{ "order_id": "ord-1", "vendor": "McMaster", "reference": "M1", "purchase_ids": ["pur-1"] }],
            "purchases": [{
                "purchase_id": "pur-1", "vendor": "McMaster", "description": "Bolt", "section": "1",
                "purpose": "components", "stream": "purchase", "record_role": "purchase",
                "fulfillment": "ACQUIRED", "contributes": true, "currency": "USD", "amount_minor": 500
            }],
            "events": [], "allocations": [],
            "summary": {
                "fulfillment": { "by_status": [{ "fulfillment": "ACQUIRED", "currency": "USD", "amount_minor": 500 }] },
                "procurement": {
                    "totals": [{ "currency": "USD", "total_minor": 500 }],
                    "purpose_totals": [{ "purpose": "components", "currency": "USD", "amount_minor": 500 }],
                    "monthly": [],
                    "undated_unallocated": [{ "currency": "USD", "total_minor": 500 }]
                }
            },
            "validation": { "errors": [], "warnings": [] }
        }"#,
    )
    .unwrap();
    fs::write(ledger_dir.join("stock.json"), r#"{"schema":3,"resources":[],"events":[]}"#).unwrap();
    fs::write(ledger_dir.join("labor.md"), "# Labor\n").unwrap();
    fs::write(ledger_dir.join("machine-time.md"), "# MT\n").unwrap();
    fs::write(ledger_dir.join("fitted.json"), r#"{"fitted":[]}"#).unwrap();

    let store_dir = tempdir().unwrap();
    let rep = reconcile_homesodamachine(fixture.path(), store_dir.path()).unwrap();
    assert!(rep.is_clean(), "{:?}", rep.discrepancies);

    let store = JsonlSqliteStore::open(store_dir.path()).unwrap();
    let catalog = SourcingCatalog::rebuild_from_store(&store, None).unwrap();
    assert!(catalog.vendors.is_empty());
}

#[test]
fn rt5_p1_02_reconcile_parses_stock_match_planning_and_derives_balances() {
    let fixture = tempdir().unwrap();
    let ledger_dir = fixture.path().join("hardware").join("ledger");
    fs::create_dir_all(&ledger_dir).unwrap();

    fs::write(
        ledger_dir.join("materials.json"),
        r#"{
            "schema": 1,
            "roots": ["HSM-ROOT"],
            "materials": [
                { "id": "HSM-ROOT", "description": "Root", "kind": "assembly", "bom": { "items": [
                    { "material": "HSM-CELL", "quantity": 2, "unit": "ea" }
                ] } },
                { "id": "HSM-CELL", "description": "CR2032 cell", "kind": "bought" }
            ]
        }"#,
    )
    .unwrap();

    fs::write(
        ledger_dir.join("purchases.export.json"),
        r#"{
            "schema_version": 1,
            "currency_scales": { "USD": 2 },
            "orders": [],
            "purchases": [
                {
                    "purchase_id": "pur-aaa", "vendor": "Amazon", "description": "CR2032 9-pack",
                    "section": "1", "purpose": "components", "stream": "purchase", "record_role": "purchase",
                    "fulfillment": "ACQUIRED", "contributes": true, "currency": "USD", "amount_minor": 1000, "quantity": 2
                },
                {
                    "purchase_id": "pur-bbb", "vendor": "Amazon", "description": "CR2032 9-pack on order",
                    "section": "1", "purpose": "components", "stream": "purchase", "record_role": "purchase",
                    "fulfillment": "ON-ORDER", "contributes": true, "currency": "USD", "amount_minor": 500, "quantity": 1
                },
                {
                    "purchase_id": "pur-excl", "vendor": "Amazon", "description": "Returned pack",
                    "section": "1", "purpose": "components", "stream": "purchase", "record_role": "purchase",
                    "fulfillment": "ACQUIRED", "contributes": false, "currency": "USD", "amount_minor": 500, "quantity": 1
                }
            ],
            "events": [], "allocations": [],
            "summary": {
                "fulfillment": { "by_status": [
                    { "fulfillment": "ACQUIRED", "currency": "USD", "amount_minor": 1000 },
                    { "fulfillment": "ON-ORDER", "currency": "USD", "amount_minor": 500 }
                ] },
                "procurement": {
                    "totals": [{ "currency": "USD", "total_minor": 1500 }],
                    "purpose_totals": [{ "purpose": "components", "currency": "USD", "amount_minor": 1500 }],
                    "monthly": [],
                    "undated_unallocated": [{ "currency": "USD", "total_minor": 1500 }]
                }
            },
            "validation": { "errors": [], "warnings": [] }
        }"#,
    )
    .unwrap();

    fs::write(
        ledger_dir.join("purchases.md"),
        "| Date | Item | Qty | Total | Status | Purpose | Ref | Notes |\n\
         | 2026-09-01 | [CR2032](https://www.amazon.com/dp/B0SYNCELL1) | 2 | $10.00 | ACQUIRED | components | R1 | <!--purchase:pur-aaa--> |\n\
         | 2026-09-05 | [CR2032](https://www.amazon.com/dp/B0SYNCELL1) | 1 | $5.00 | ON-ORDER | components | R2 | <!--purchase:pur-bbb--> |\n\
         | 2026-09-02 | [CR2032](https://www.amazon.com/dp/B0SYNCELL1) | 1 | $5.00 | ACQUIRED | components | R3 | <!--purchase:pur-excl--> |\n",
    )
    .unwrap();

    fs::write(
        ledger_dir.join("stock.json"),
        r#"{
            "schema": 3,
            "resources": [
                {
                    "id": "B0SYNCELL1",
                    "name": "Synthetic Coin Cell",
                    "unit": "pieces",
                    "materials": ["HSM-CELL"],
                    "match": {
                        "asin": "B0SYNCELL1",
                        "packSize": 9,
                        "exclude": ["pur-excl"]
                    },
                    "planning": {
                        "root": "HSM-ROOT",
                        "perUnit": 2.0,
                        "materialAllowance": 0,
                        "reusable": false
                    },
                    "deducted": 3
                },
                {
                    "id": "UNKNOWN-ITEM",
                    "name": "Uncounted stock",
                    "unit": "pieces",
                    "materials": ["HSM-CELL"],
                    "balanceUnknown": true
                }
            ],
            "events": []
        }"#,
    )
    .unwrap();
    fs::write(ledger_dir.join("labor.md"), "# Labor\n").unwrap();
    fs::write(ledger_dir.join("machine-time.md"), "# MT\n").unwrap();
    fs::write(ledger_dir.join("fitted.json"), r#"{"fitted":[]}"#).unwrap();

    let store_dir = tempdir().unwrap();
    let rep = reconcile_homesodamachine(fixture.path(), store_dir.path()).unwrap();
    assert!(rep.is_clean(), "unexpected discrepancies: {:?}", rep.discrepancies);

    let store = JsonlSqliteStore::open(store_dir.path()).unwrap();
    let stock_evs = store
        .query(&bomcad_erp_core::EventFilter {
            aggregate_type: Some("stock".into()),
            event_type: Some("stock.balance_ingested".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(stock_evs.len(), 2);

    let cell_ev = stock_evs.iter().find(|e| e.aggregate_id == "B0SYNCELL1").unwrap();
    // 2 packs * 9 = 18 acquired - 3 deducted = 15 on_hand; 1 pack * 9 = 9 incoming; pur-excl excluded!
    assert_eq!(cell_ev.payload["derived_on_hand"], "15");
    assert_eq!(cell_ev.payload["derived_incoming"], "9");
    assert_eq!(cell_ev.payload["purchase_refs"].as_array().unwrap().len(), 2);
    assert_eq!(cell_ev.payload["match"]["asin"], "B0SYNCELL1");
    assert_eq!(cell_ev.payload["planning"]["root"], "HSM-ROOT");

    let unk_ev = stock_evs.iter().find(|e| e.aggregate_id == "UNKNOWN-ITEM").unwrap();
    assert!(unk_ev.payload["derived_on_hand"].is_null());
    assert!(unk_ev.payload["derived_incoming"].is_null());
    assert_eq!(unk_ev.payload["balance_unknown"], true);
}

#[test]
fn rt5_p1_03_reconcile_handles_multi_currency_usd_and_jpy_without_mixing() {
    let fixture = tempdir().unwrap();
    let ledger_dir = fixture.path().join("hardware").join("ledger");
    fs::create_dir_all(&ledger_dir).unwrap();

    fs::write(
        ledger_dir.join("materials.json"),
        r#"{"schema":1,"roots":[],"materials":[]}"#,
    )
    .unwrap();
    fs::write(
        ledger_dir.join("purchases.export.json"),
        r#"{
            "schema_version": 1,
            "currency_scales": { "USD": 2, "JPY": 0 },
            "orders": [],
            "purchases": [
                {
                    "purchase_id": "pur-usd", "vendor": "V-US", "description": "US part",
                    "section": "1", "purpose": "components", "stream": "purchase", "record_role": "purchase",
                    "fulfillment": "ACQUIRED", "contributes": true, "currency": "USD", "amount_minor": 1000
                },
                {
                    "purchase_id": "pur-jpy", "vendor": "V-JP", "description": "JP part",
                    "section": "1", "purpose": "components", "stream": "purchase", "record_role": "purchase",
                    "fulfillment": "ACQUIRED", "contributes": true, "currency": "JPY", "amount_minor": 1000
                }
            ],
            "events": [], "allocations": [],
            "summary": {
                "fulfillment": { "by_status": [
                    { "fulfillment": "ACQUIRED", "currency": "USD", "amount_minor": 1000 },
                    { "fulfillment": "ACQUIRED", "currency": "JPY", "amount_minor": 1000 }
                ] },
                "procurement": {
                    "totals": [
                        { "currency": "USD", "total_minor": 1000 },
                        { "currency": "JPY", "total_minor": 1000 }
                    ],
                    "purpose_totals": [
                        { "purpose": "components", "currency": "USD", "amount_minor": 1000 },
                        { "purpose": "components", "currency": "JPY", "amount_minor": 1000 }
                    ],
                    "monthly": [],
                    "undated_unallocated": [
                        { "currency": "USD", "total_minor": 1000 },
                        { "currency": "JPY", "total_minor": 1000 }
                    ]
                }
            },
            "validation": { "errors": [], "warnings": [] }
        }"#,
    )
    .unwrap();
    fs::write(ledger_dir.join("stock.json"), r#"{"schema":3,"resources":[],"events":[]}"#).unwrap();
    fs::write(ledger_dir.join("labor.md"), "# Labor\n").unwrap();
    fs::write(ledger_dir.join("machine-time.md"), "# MT\n").unwrap();
    fs::write(ledger_dir.join("fitted.json"), r#"{"fitted":[]}"#).unwrap();

    let store_dir = tempdir().unwrap();
    let rep = reconcile_homesodamachine(fixture.path(), store_dir.path()).unwrap();
    assert!(rep.is_clean(), "multi-currency reconciliation must have zero false discrepancies: {:?}", rep.discrepancies);
    assert_eq!(rep.purchase_spend_computed, Money::from_minor(1000, Currency::USD));
    assert_eq!(
        rep.purchase_spend_computed_by_currency.get("USD"),
        Some(&Money::from_minor(1000, Currency::USD))
    );
    assert_eq!(
        rep.purchase_spend_computed_by_currency.get("JPY"),
        Some(&Money::from_minor(1000, Currency::JPY))
    );
}

#[test]
fn rt5_p2_p0_01_hostile_json_inputs_do_not_panic_utf8_date_scale_and_i64_overflow() {
    // Helper to build a minimal valid ledger fixture, allowing custom purchases/stock JSON.
    let write_base = |ledger_dir: &Path, purchases_json: &str, stock_json: &str| {
        fs::create_dir_all(ledger_dir).unwrap();
        fs::write(
            ledger_dir.join("materials.json"),
            r#"{"schema":1,"roots":["P1"],"materials":[{"id":"P1","description":"Part","kind":"bought"}]}"#,
        )
        .unwrap();
        fs::write(ledger_dir.join("purchases.export.json"), purchases_json).unwrap();
        fs::write(ledger_dir.join("stock.json"), stock_json).unwrap();
        fs::write(ledger_dir.join("labor.md"), "# Labor\n").unwrap();
        fs::write(ledger_dir.join("machine-time.md"), "# MT\n").unwrap();
        fs::write(ledger_dir.join("fitted.json"), r#"{"fitted":[]}"#).unwrap();
    };

    // Vector 1: Non-ASCII UTF-8 date string ("2026-10-—", 11 bytes, byte 10 inside em-dash)
    // on a purchase linked to a `reported` stock resource must NOT panic on slicing.
    {
        let fixture = tempdir().unwrap();
        let ledger_dir = fixture.path().join("hardware").join("ledger");
        write_base(
            &ledger_dir,
            r#"{
                "schema_version": 1,
                "currency_scales": { "USD": 2 },
                "orders": [],
                "purchases": [{
                    "purchase_id": "pur-utf8", "vendor": "V1", "description": "Part",
                    "section": "1", "purpose": "components", "stream": "purchase",
                    "record_role": "purchase", "fulfillment": "ACQUIRED", "contributes": true,
                    "currency": "USD", "amount_minor": 100, "quantity": 2,
                    "delivery_date": "2026-10-—"
                }],
                "events": [], "allocations": [],
                "summary": {
                    "fulfillment": { "by_status": [{ "fulfillment": "ACQUIRED", "currency": "USD", "amount_minor": 100 }] },
                    "procurement": {
                        "totals": [{ "currency": "USD", "total_minor": 100 }],
                        "purpose_totals": [{ "purpose": "components", "currency": "USD", "amount_minor": 100 }],
                        "monthly": [],
                        "undated_unallocated": [{ "currency": "USD", "total_minor": 100 }]
                    }
                },
                "validation": { "errors": [], "warnings": [] }
            }"#,
            r#"{
                "schema": 3,
                "resources": [{
                    "id": "RES-1", "name": "Res 1", "unit": "ea", "materials": ["P1"],
                    "purchases": [{ "id": "pur-utf8", "quantity": 2 }],
                    "reported": { "onHand": 5, "asOf": "2026-10-01" }
                }],
                "events": []
            }"#,
        );
        let store_dir = tempdir().unwrap();
        let rep = reconcile_homesodamachine(fixture.path(), store_dir.path())
            .expect("UTF-8 malformed delivery_date must not panic");
        assert!(rep.is_clean(), "unexpected discrepancies: {:?}", rep.discrepancies);
    }

    // Vector 2: currency_scales > 28 (USD: 29) must return Err(Validation) instead of panicking.
    {
        let fixture = tempdir().unwrap();
        let ledger_dir = fixture.path().join("hardware").join("ledger");
        write_base(
            &ledger_dir,
            r#"{
                "schema_version": 1,
                "currency_scales": { "USD": 29 },
                "orders": [],
                "purchases": [{
                    "purchase_id": "pur-scale", "vendor": "V1", "description": "Part",
                    "section": "1", "purpose": "components", "stream": "purchase",
                    "record_role": "purchase", "fulfillment": "ACQUIRED", "contributes": true,
                    "currency": "USD", "amount_minor": 100
                }],
                "events": [], "allocations": [],
                "summary": {
                    "fulfillment": { "by_status": [{ "fulfillment": "ACQUIRED", "currency": "USD", "amount_minor": 100 }] },
                    "procurement": {
                        "totals": [{ "currency": "USD", "total_minor": 100 }],
                        "purpose_totals": [{ "purpose": "components", "currency": "USD", "amount_minor": 100 }],
                        "monthly": [],
                        "undated_unallocated": [{ "currency": "USD", "total_minor": 100 }]
                    }
                },
                "validation": { "errors": [], "warnings": [] }
            }"#,
            r#"{"schema":3,"resources":[],"events":[]}"#,
        );
        let store_dir = tempdir().unwrap();
        let err = reconcile_homesodamachine(fixture.path(), store_dir.path()).unwrap_err();
        assert!(
            matches!(err, ErpError::Validation(ref msg) if msg.contains("28")),
            "expected Validation error for scale > 28, got: {err:?}"
        );
    }

    // Vector 3: i64::MAX + 1 contributing amount_minor must return Err(Validation), never panic/wrap.
    {
        let fixture = tempdir().unwrap();
        let ledger_dir = fixture.path().join("hardware").join("ledger");
        let max_i64 = i64::MAX;
        let purchases_json = format!(
            r#"{{
                "schema_version": 1,
                "currency_scales": {{ "USD": 2 }},
                "orders": [],
                "purchases": [
                    {{
                        "purchase_id": "pur-big-1", "vendor": "V1", "description": "Big 1",
                        "section": "1", "purpose": "components", "stream": "purchase",
                        "record_role": "purchase", "fulfillment": "ACQUIRED", "contributes": true,
                        "currency": "USD", "amount_minor": {max_i64}
                    }},
                    {{
                        "purchase_id": "pur-big-2", "vendor": "V1", "description": "Big 2",
                        "section": "1", "purpose": "components", "stream": "purchase",
                        "record_role": "purchase", "fulfillment": "ACQUIRED", "contributes": true,
                        "currency": "USD", "amount_minor": 1
                    }}
                ],
                "events": [], "allocations": [],
                "summary": {{
                    "fulfillment": {{ "by_status": [] }},
                    "procurement": {{ "totals": [], "purpose_totals": [], "monthly": [], "undated_unallocated": [] }}
                }},
                "validation": {{ "errors": [], "warnings": [] }}
            }}"#
        );
        write_base(
            &ledger_dir,
            &purchases_json,
            r#"{"schema":3,"resources":[],"events":[]}"#,
        );
        let store_dir = tempdir().unwrap();
        let err = reconcile_homesodamachine(fixture.path(), store_dir.path()).unwrap_err();
        assert!(
            matches!(err, ErpError::Validation(ref msg) if msg.contains("overflow")),
            "expected Validation error on i64 overflow, got: {err:?}"
        );
    }
}

#[test]
fn rt5_p2_p1_04_reconcile_replays_stock_events_flags_invalid_overrides_and_checks_labor_hm() {
    let fixture = tempdir().unwrap();
    let ledger_dir = fixture.path().join("hardware").join("ledger");
    fs::create_dir_all(&ledger_dir).unwrap();

    fs::write(
        ledger_dir.join("materials.json"),
        r#"{
            "schema": 1,
            "roots": ["HSM-ROOT"],
            "materials": [
                { "id": "HSM-ROOT", "description": "Root", "kind": "assembly", "bom": { "items": [
                    { "material": "HSM-CELL", "quantity": 2, "unit": "ea" }
                ] } },
                { "id": "HSM-CELL", "description": "CR2032 cell", "kind": "bought" }
            ]
        }"#,
    )
    .unwrap();

    fs::write(
        ledger_dir.join("purchases.export.json"),
        r#"{
            "schema_version": 1,
            "currency_scales": { "USD": 2 },
            "orders": [],
            "purchases": [{
                "purchase_id": "pur-1", "vendor": "Amazon", "description": "CR2032 B0SYNCELL1",
                "section": "1", "purpose": "components", "stream": "purchase",
                "record_role": "purchase", "fulfillment": "ACQUIRED", "contributes": true,
                "currency": "USD", "amount_minor": 1000, "quantity": 2
            }],
            "events": [], "allocations": [],
            "summary": {
                "fulfillment": { "by_status": [{ "fulfillment": "ACQUIRED", "currency": "USD", "amount_minor": 1000 }] },
                "procurement": {
                    "totals": [{ "currency": "USD", "total_minor": 1000 }],
                    "purpose_totals": [{ "purpose": "components", "currency": "USD", "amount_minor": 1000 }],
                    "monthly": [],
                    "undated_unallocated": [{ "currency": "USD", "total_minor": 1000 }]
                }
            },
            "validation": { "errors": [], "warnings": [] }
        }"#,
    )
    .unwrap();

    // 1) Invalid match.overrides {"pur-1": {"packSize": 50}} (no quantity/qty),
    // 2) count=99 -> receipt=+1 -> completion consuming 120 (negative on_hand = -20 preserved!),
    // 3) unknown resource NONEXISTENT-RES and unknown material NONEXISTENT-MAT in events.
    fs::write(
        ledger_dir.join("stock.json"),
        r#"{
            "schema": 3,
            "resources": [{
                "id": "B0SYNCELL1",
                "name": "Synthetic Coin Cell",
                "unit": "pieces",
                "materials": ["HSM-CELL"],
                "match": {
                    "asin": "B0SYNCELL1",
                    "packSize": 9,
                    "overrides": { "pur-1": { "packSize": 50 } }
                }
            }],
            "events": [
                { "id": "ev-1", "kind": "count", "resource": "B0SYNCELL1", "quantity": 99, "occurredAt": "2026-10-15" },
                { "id": "ev-2", "kind": "count", "resource": "NONEXISTENT-RES", "quantity": 5, "occurredAt": "2026-10-16" },
                { "id": "ev-3", "kind": "receipt", "resource": "B0SYNCELL1", "quantity": 1, "occurredAt": "2026-10-17" },
                {
                    "id": "ev-4",
                    "kind": "completion",
                    "occurredAt": "2026-10-18",
                    "inputs": [
                        { "resource": "B0SYNCELL1", "quantity": 120 },
                        { "material": "NONEXISTENT-MAT", "quantity": 1 }
                    ],
                    "output": { "material": "HSM-ROOT", "quantity": 1 }
                }
            ]
        }"#,
    )
    .unwrap();

    // Labor with 15m ops and non-digit-prefixed declared total [~99 h 59 m](LAB_HM).
    fs::write(
        ledger_dir.join("labor.md"),
        "# Labor\n\n\
         ## 1. Assembly\n\n\
         | Operation | Notes | Minutes |\n|---|---|---:|\n\
         | Install cell | Bench | 15 <!--parts HSM-CELL--> |\n\
         | **Assembly** | | **[15](LAB_SEC1)** |\n\n\
         ## Totals\n\n\
         | Section | Time |\n|---|---:|\n\
         | **Per-unit total** | **[~99 h 59 m](LAB_HM)** |\n",
    )
    .unwrap();
    fs::write(ledger_dir.join("machine-time.md"), "# MT\n").unwrap();
    fs::write(ledger_dir.join("fitted.json"), r#"{"fitted":[]}"#).unwrap();

    let store_dir = tempdir().unwrap();
    let rep = reconcile_homesodamachine(fixture.path(), store_dir.path()).unwrap();
    assert!(!rep.is_clean(), "expected discrepancies for override, unknown refs, and labor mismatch");

    // 1. Invalid match.overrides flagged
    assert!(
        rep.discrepancies
            .iter()
            .any(|d| d.contains("match.overrides['pur-1']") && d.contains("invalid quantity override")),
        "expected invalid override discrepancy, got: {:?}",
        rep.discrepancies
    );
    // 2. Unknown resource and unknown material in stock.json events flagged
    assert!(
        rep.discrepancies
            .iter()
            .any(|d| d.contains("ev-2") && d.contains("NONEXISTENT-RES")),
        "expected unknown resource discrepancy, got: {:?}",
        rep.discrepancies
    );
    assert!(
        rep.discrepancies
            .iter()
            .any(|d| d.contains("ev-4") && d.contains("NONEXISTENT-MAT")),
        "expected unknown material discrepancy, got: {:?}",
        rep.discrepancies
    );
    // 3. [~99 h 59 m](LAB_HM) parsed as 5999m and flagged against 15m ops
    assert_eq!(rep.labor_declared_minutes, Some(Decimal::from(99 * 60 + 59)));
    assert!(
        rep.discrepancies
            .iter()
            .any(|d| d.contains("labor.md total minutes (15) != declared Totals (5999)")),
        "expected labor mismatch discrepancy, got: {:?}",
        rep.discrepancies
    );

    // 4. Verify replayed stock balance: count(99) + receipt(1) - completion(120) = -20 (needs_count = true)
    let store = JsonlSqliteStore::open(store_dir.path()).unwrap();
    let stock_evs = store
        .query(&bomcad_erp_core::EventFilter {
            aggregate_type: Some("stock".into()),
            event_type: Some("stock.balance_ingested".into()),
            ..Default::default()
        })
        .unwrap();
    let cell_ev = stock_evs.iter().find(|e| e.aggregate_id == "B0SYNCELL1").unwrap();
    assert_eq!(cell_ev.payload["derived_on_hand"], "-20");
    assert_eq!(cell_ev.payload["needs_count"], true);
    assert_eq!(cell_ev.payload["last_event"], "ev-4");

    // 5. Verify unparseable [TBD](LAB_HM) also records a discrepancy instead of silently skipping.
    fs::write(
        ledger_dir.join("labor.md"),
        "# Labor\n\n\
         ## 1. Assembly\n\n\
         | Operation | Notes | Minutes |\n|---|---|---:|\n\
         | Install cell | Bench | 15 <!--parts HSM-CELL--> |\n\
         | **Assembly** | | **[15](LAB_SEC1)** |\n\n\
         ## Totals\n\n\
         | Section | Time |\n|---|---:|\n\
         | **Per-unit total** | **[TBD](LAB_HM)** |\n",
    )
    .unwrap();
    let store_dir2 = tempdir().unwrap();
    let rep2 = reconcile_homesodamachine(fixture.path(), store_dir2.path()).unwrap();
    assert!(
        rep2.discrepancies
            .iter()
            .any(|d| d.contains("failed to parse declared total [TBD](LAB_HM)")),
        "expected unparseable LAB_HM discrepancy, got: {:?}",
        rep2.discrepancies
    );
}

#[test]
fn rt5_p3_p0_01_reconcile_rejects_hostile_decimal_overflows_without_panicking() {
    let write_fixture = |ledger_dir: &std::path::Path,
                         stock_json: &str,
                         labor_md: &str,
                         machine_time_md: &str| {
        fs::create_dir_all(ledger_dir).unwrap();
        fs::write(
            ledger_dir.join("materials.json"),
            r#"{"schema":1,"roots":["P1"],"materials":[{"id":"P1","description":"Part 1","kind":"bought"}]}"#,
        )
        .unwrap();
        fs::write(
            ledger_dir.join("purchases.export.json"),
            r#"{
                "schema_version": 1,
                "currency_scales": { "USD": 2 },
                "orders": [],
                "purchases": [{
                    "purchase_id": "pur-1", "vendor": "V1", "description": "Part 1",
                    "section": "1", "purpose": "components", "stream": "purchase",
                    "record_role": "purchase", "fulfillment": "ACQUIRED", "contributes": true,
                    "currency": "USD", "amount_minor": 100, "quantity": 2
                }],
                "events": [], "allocations": [],
                "summary": {
                    "fulfillment": { "by_status": [{ "fulfillment": "ACQUIRED", "currency": "USD", "amount_minor": 100 }] },
                    "procurement": {
                        "totals": [{ "currency": "USD", "total_minor": 100 }],
                        "purpose_totals": [{ "purpose": "components", "currency": "USD", "amount_minor": 100 }],
                        "monthly": [],
                        "undated_unallocated": [{ "currency": "USD", "total_minor": 100 }]
                    }
                },
                "validation": { "errors": [], "warnings": [] }
            }"#,
        )
        .unwrap();
        fs::write(ledger_dir.join("stock.json"), stock_json).unwrap();
        fs::write(ledger_dir.join("labor.md"), labor_md).unwrap();
        fs::write(ledger_dir.join("machine-time.md"), machine_time_md).unwrap();
        fs::write(ledger_dir.join("fitted.json"), r#"{"fitted":[]}"#).unwrap();
    };

    // Vector 1: stock.json purchases[].packSize = Decimal::MAX with quantity = 2
    {
        let fix = tempdir().unwrap();
        let store = tempdir().unwrap();
        write_fixture(
            &fix.path().join("hardware/ledger"),
            r#"{
                "schema": 3,
                "resources": [{
                    "id": "R-PACK", "name": "Huge Pack", "unit": "ea", "materials": ["P1"],
                    "purchases": [{ "id": "pur-1", "packSize": "79228162514264337593543950335" }]
                }],
                "events": []
            }"#,
            "# Labor\n",
            "# MT\n",
        );
        let err = reconcile_homesodamachine(fix.path(), store.path()).unwrap_err();
        assert!(matches!(err, ErpError::Validation(ref m) if m.contains("overflow")), "got {err:?}");
    }

    // Vector 2: machine-time.md huge hours * 60 overflow
    {
        let fix = tempdir().unwrap();
        let store = tempdir().unwrap();
        write_fixture(
            &fix.path().join("hardware/ledger"),
            r#"{"schema":3,"resources":[],"events":[]}"#,
            "# Labor\n",
            "# MT\n\n## 1. Printing\n\n| Process | Hours |\n|---|---:|\n| Print | [2000000000000000000000000000](MT_H_X) |\n",
        );
        let err = reconcile_homesodamachine(fix.path(), store.path()).unwrap_err();
        assert!(matches!(err, ErpError::Validation(ref m) if m.contains("overflow")), "got {err:?}");
    }

    // Vector 3: labor.md two rows of 5e28 minutes overflowing Decimal::MAX
    {
        let fix = tempdir().unwrap();
        let store = tempdir().unwrap();
        write_fixture(
            &fix.path().join("hardware/ledger"),
            r#"{"schema":3,"resources":[],"events":[]}"#,
            "# Labor\n\n## 1. Assembly\n\n| Operation | Minutes |\n|---|---:|\n| Op 1 | 50000000000000000000000000000 |\n| Op 2 | 50000000000000000000000000000 |\n",
            "# MT\n",
        );
        let err = reconcile_homesodamachine(fix.path(), store.path()).unwrap_err();
        assert!(matches!(err, ErpError::Validation(ref m) if m.contains("overflow")), "got {err:?}");
    }

    // Vector 4: stock.json receipt adding 10 to reported.onHand = Decimal::MAX
    {
        let fix = tempdir().unwrap();
        let store = tempdir().unwrap();
        write_fixture(
            &fix.path().join("hardware/ledger"),
            r#"{
                "schema": 3,
                "resources": [{
                    "id": "R-MAX", "name": "Max Stock", "unit": "ea", "materials": ["P1"],
                    "reported": { "onHand": "79228162514264337593543950335", "asOf": "2026-10-01" }
                }],
                "events": [
                    { "id": "ev-ovr", "kind": "receipt", "resource": "R-MAX", "quantity": 10, "occurredAt": "2026-10-05" }
                ]
            }"#,
            "# Labor\n",
            "# MT\n",
        );
        let err = reconcile_homesodamachine(fix.path(), store.path()).unwrap_err();
        assert!(matches!(err, ErpError::Validation(ref m) if m.contains("overflow")), "got {err:?}");
    }
}

#[test]
fn rt5_p3_p0_02_stock_events_preserve_balance_unknown_and_reject_negative_quantities() {
    let fixture = tempdir().unwrap();
    let ledger_dir = fixture.path().join("hardware/ledger");
    fs::create_dir_all(&ledger_dir).unwrap();

    fs::write(
        ledger_dir.join("materials.json"),
        r#"{"schema":1,"roots":["P1"],"materials":[{"id":"P1","description":"Part 1","kind":"bought"}]}"#,
    )
    .unwrap();
    fs::write(
        ledger_dir.join("purchases.export.json"),
        r#"{
            "schema_version": 1,
            "currency_scales": { "USD": 2 },
            "orders": [], "purchases": [], "events": [], "allocations": [],
            "summary": {
                "fulfillment": { "by_status": [] },
                "procurement": { "totals": [], "purpose_totals": [], "monthly": [], "undated_unallocated": [] }
            },
            "validation": { "errors": [], "warnings": [] }
        }"#,
    )
    .unwrap();
    fs::write(
        ledger_dir.join("stock.json"),
        r#"{
            "schema": 3,
            "resources": [
                { "id": "UNK-1", "name": "Unknown Baseline", "unit": "ea", "materials": ["P1"], "balanceUnknown": true },
                { "id": "UNK-2", "name": "Unknown Output", "unit": "ea", "materials": ["P1"], "balanceUnknown": true },
                { "id": "KNOWN-1", "name": "Known Stock", "unit": "ea", "materials": ["P1"], "reported": { "onHand": 10, "asOf": "2026-10-01" } }
            ],
            "events": [
                { "id": "ev-rcpt-unk", "kind": "receipt", "resource": "UNK-1", "quantity": 5, "occurredAt": "2026-10-02" },
                { "id": "ev-rcpt-neg", "kind": "receipt", "resource": "KNOWN-1", "quantity": -4, "occurredAt": "2026-10-03" },
                {
                    "id": "ev-comp-neg",
                    "kind": "completion",
                    "occurredAt": "2026-10-04",
                    "inputs": [{ "resource": "KNOWN-1", "quantity": -100 }],
                    "output": { "resource": "UNK-2", "quantity": 1 }
                }
            ]
        }"#,
    )
    .unwrap();
    fs::write(ledger_dir.join("labor.md"), "# Labor\n").unwrap();
    fs::write(ledger_dir.join("machine-time.md"), "# MT\n").unwrap();
    fs::write(ledger_dir.join("fitted.json"), r#"{"fitted":[]}"#).unwrap();

    let store_dir = tempdir().unwrap();
    let rep = reconcile_homesodamachine(fixture.path(), store_dir.path()).unwrap();
    assert!(!rep.is_clean(), "negative receipt and completion input must emit discrepancies");
    assert_eq!(
        rep.stock_with_unknown_balance, 2,
        "receipt and completion.output must NOT coerce balanceUnknown resources to known balances"
    );
    assert!(rep.discrepancies.iter().any(|d| d.contains("ev-rcpt-neg") && d.contains("negative quantity")));
    assert!(rep.discrepancies.iter().any(|d| d.contains("ev-comp-neg") && d.contains("negative quantity")));

    let store = JsonlSqliteStore::open(store_dir.path()).unwrap();
    let stock_evs = store
        .query(&bomcad_erp_core::EventFilter {
            aggregate_type: Some("stock".into()),
            event_type: Some("stock.balance_ingested".into()),
            ..Default::default()
        })
        .unwrap();
    let unk1 = stock_evs.iter().find(|e| e.aggregate_id == "UNK-1").unwrap();
    assert_eq!(unk1.payload["balance_unknown"], true);
    assert!(unk1.payload["derived_on_hand"].is_null());

    let unk2 = stock_evs.iter().find(|e| e.aggregate_id == "UNK-2").unwrap();
    assert_eq!(unk2.payload["balance_unknown"], true);
    assert!(unk2.payload["derived_on_hand"].is_null());

    // KNOWN-1 must remain strictly 10 (neither -4 receipt nor -100 completion input mutated it!).
    let known1 = stock_evs.iter().find(|e| e.aggregate_id == "KNOWN-1").unwrap();
    assert_eq!(known1.payload["derived_on_hand"], "10");
}

#[test]
fn rt5_p3_p1_03_anchored_hm_parser_detects_fractional_hour_and_bad_subtotal_discrepancies() {
    let fixture = tempdir().unwrap();
    let ledger_dir = fixture.path().join("hardware/ledger");
    fs::create_dir_all(&ledger_dir).unwrap();

    fs::write(
        ledger_dir.join("materials.json"),
        r#"{"schema":1,"roots":["P1"],"materials":[{"id":"P1","description":"Part 1","kind":"bought"}]}"#,
    )
    .unwrap();
    fs::write(
        ledger_dir.join("purchases.export.json"),
        r#"{
            "schema_version": 1,
            "currency_scales": { "USD": 2 },
            "orders": [], "purchases": [], "events": [], "allocations": [],
            "summary": {
                "fulfillment": { "by_status": [] },
                "procurement": { "totals": [], "purpose_totals": [], "monthly": [], "undated_unallocated": [] }
            },
            "validation": { "errors": [], "warnings": [] }
        }"#,
    )
    .unwrap();
    fs::write(ledger_dir.join("stock.json"), r#"{"schema":3,"resources":[],"events":[]}"#).unwrap();
    // Operations sum to 300 minutes, while Totals declares **[1.5 h](LAB_HM)** (90 minutes — a 210m discrepancy!).
    // Also test a malformed bold section subtotal in machine-time.md.
    fs::write(
        ledger_dir.join("labor.md"),
        "# Labor\n\n\
         ## 1. Assembly\n\n\
         | Operation | Notes | Minutes |\n|---|---|---:|\n\
         | Build | Bench | 300 <!--parts P1--> |\n\
         | **Assembly** | | **[300](LAB_SEC1)** |\n\n\
         ## Totals\n\n\
         | Section | Time |\n|---|---:|\n\
         | **Per-unit total** | **[1.5 h](LAB_HM)** |\n",
    )
    .unwrap();
    fs::write(
        ledger_dir.join("machine-time.md"),
        "# MT\n\n\
         ## 1. Printing\n\n\
         | Process | Hours |\n|---|---:|\n\
         | Print | 2.0 |\n\
         | **Subtotal** | **[TBD](MT_H_PRINT)** |\n",
    )
    .unwrap();
    fs::write(ledger_dir.join("fitted.json"), r#"{"fitted":[]}"#).unwrap();

    let store_dir = tempdir().unwrap();
    let rep = reconcile_homesodamachine(fixture.path(), store_dir.path()).unwrap();
    assert!(!rep.is_clean(), "fractional 1.5 h vs 300m must emit a discrepancy");
    assert_eq!(rep.labor_total_minutes, Decimal::from(300));
    assert_eq!(rep.labor_declared_minutes, Some(Decimal::from(90)));
    assert!(
        rep.discrepancies
            .iter()
            .any(|d| d.contains("labor.md total minutes (300) != declared Totals (90)")),
        "expected 300 != 90 labor discrepancy, got: {:?}",
        rep.discrepancies
    );
    assert!(
        rep.discrepancies
            .iter()
            .any(|d| d.contains("machine-time.md section") && d.contains("failed to parse bold subtotal")),
        "expected unparseable bold subtotal discrepancy in machine-time.md, got: {:?}",
        rep.discrepancies
    );
}

#[test]
fn rt5_p4_p1_03_reconcile_rejects_negative_reserved_deducted_packsize_and_count_fields() {
    let fixture = tempdir().unwrap();
    let ledger_dir = fixture.path().join("hardware/ledger");
    fs::create_dir_all(&ledger_dir).unwrap();

    fs::write(
        ledger_dir.join("materials.json"),
        r#"{"schema":1,"roots":["P1"],"materials":[{"id":"P1","description":"Part 1","kind":"bought"}]}"#,
    )
    .unwrap();
    fs::write(
        ledger_dir.join("purchases.export.json"),
        r#"{
            "schema_version": 1,
            "currency_scales": { "USD": 2 },
            "orders": [],
            "purchases": [
                {
                    "purchase_id": "pur-1",
                    "vendor": "Amazon",
                    "description": "Test part",
                    "section": "1",
                    "purpose": "components",
                    "stream": "purchase",
                    "record_role": "purchase",
                    "fulfillment": "ACQUIRED",
                    "contributes": true,
                    "currency": "USD",
                    "amount_minor": 1000,
                    "quantity": 2
                }
            ],
            "events": [],
            "allocations": [],
            "summary": {
                "fulfillment": { "by_status": [{ "fulfillment": "ACQUIRED", "currency": "USD", "amount_minor": 1000 }] },
                "procurement": {
                    "totals": [{ "currency": "USD", "total_minor": 1000 }],
                    "purpose_totals": [{ "purpose": "components", "currency": "USD", "amount_minor": 1000 }],
                    "monthly": [],
                    "undated_unallocated": [{ "currency": "USD", "total_minor": 1000 }]
                }
            },
            "validation": { "errors": [], "warnings": [] }
        }"#,
    )
    .unwrap();
    fs::write(
        ledger_dir.join("purchases.md"),
        "| Date | Item | Qty | Total | Status | Purpose | Ref | Notes |\n\
         | 2026-09-01 | [Part](https://www.amazon.com/dp/B0NEGTEST1) | 2 | $10.00 | ACQUIRED | components | R1 | <!--purchase:pur-1--> |\n",
    )
    .unwrap();
    fs::write(
        ledger_dir.join("stock.json"),
        r#"{
            "schema": 3,
            "resources": [
                {
                    "id": "R-NEG-RSV",
                    "name": "Negative Reserved Resource",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "reported": { "onHand": 5, "asOf": "2026-10-01" },
                    "reserved": -100
                },
                {
                    "id": "R-NEG-DED",
                    "name": "Negative Deducted & PackSize Resource",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "purchases": [ { "id": "pur-1", "packSize": -5, "quantity": -2 } ],
                    "deducted": -50
                },
                {
                    "id": "R-NEG-MATCH",
                    "name": "Negative Match PackSize & Overrides Resource",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "match": {
                        "asin": "B0NEGTEST1",
                        "packSize": -10,
                        "overrides": { "pur-1": -3 }
                    }
                }
            ],
            "events": [
                {
                    "id": "ev-neg-count",
                    "kind": "count",
                    "occurredAt": "2026-10-05",
                    "resource": "R-NEG-RSV",
                    "quantity": 5,
                    "reserved": -50,
                    "incoming": -20
                }
            ]
        }"#,
    )
    .unwrap();
    fs::write(ledger_dir.join("labor.md"), "# Labor\n").unwrap();
    fs::write(ledger_dir.join("machine-time.md"), "# MT\n").unwrap();
    fs::write(ledger_dir.join("fitted.json"), r#"{"fitted":[]}"#).unwrap();

    let store_dir = tempdir().unwrap();
    let rep = reconcile_homesodamachine(fixture.path(), store_dir.path()).unwrap();
    assert!(!rep.is_clean(), "negative stock fields must fail cleanliness");

    let has = |needle: &str| rep.discrepancies.iter().any(|d| d.contains(needle));
    assert!(has("negative reserved (-100)"), "{:?}", rep.discrepancies);
    assert!(has("negative deducted (-50)"), "{:?}", rep.discrepancies);
    assert!(has("non-positive packSize (-5)"), "{:?}", rep.discrepancies);
    assert!(has("negative quantity (-2)"), "{:?}", rep.discrepancies);
    assert!(has("match.packSize (-10) must be positive"), "{:?}", rep.discrepancies);
    assert!(has("negative quantity override: -3"), "{:?}", rep.discrepancies);
    assert!(has("has negative incoming (-20)"), "{:?}", rep.discrepancies);
    assert!(has("has negative reserved (-50)"), "{:?}", rep.discrepancies);

    // Verify invalid negative values were skipped and did NOT inflate derived available balances.
    let store = JsonlSqliteStore::open(store_dir.path()).unwrap();
    let stock_evs = store
        .query(&bomcad_erp_core::EventFilter {
            aggregate_type: Some("stock".into()),
            event_type: Some("stock.balance_ingested".into()),
            ..Default::default()
        })
        .unwrap();

    let neg_rsv = stock_evs.iter().find(|e| e.aggregate_id == "R-NEG-RSV").unwrap();
    assert_eq!(neg_rsv.payload["derived_on_hand"], "5");
    assert_eq!(neg_rsv.payload["derived_reserved"], "0");
    assert_eq!(neg_rsv.payload["derived_incoming"], "0");

    let neg_ded = stock_evs.iter().find(|e| e.aggregate_id == "R-NEG-DED").unwrap();
    assert_eq!(neg_ded.payload["derived_on_hand"], "0");

    let neg_match = stock_evs.iter().find(|e| e.aggregate_id == "R-NEG-MATCH").unwrap();
    assert_eq!(neg_match.payload["derived_on_hand"], "0");
}

#[test]
fn rt5_p0_01_and_p1_01_to_04_negative_baselines_counts_purchases_planning_and_dup_bom_cycle() {
    let fixture = tempdir().unwrap();
    let ledger_dir = fixture.path().join("hardware/ledger");
    fs::create_dir_all(&ledger_dir).unwrap();

    // Duplicate material ID "A" where entry 1 creates cycle A -> B -> A and entry 2 has empty BOM
    // attempting to overwrite/mask the cycle!
    fs::write(
        ledger_dir.join("materials.json"),
        r#"{
            "schema": 1,
            "roots": ["A"],
            "materials": [
                {
                    "id": "A",
                    "description": "Cyclic Assembly A",
                    "kind": "assembly",
                    "bom": { "items": [ { "material": "B", "quantity": 1, "unit": "ea" } ] }
                },
                {
                    "id": "B",
                    "description": "Cyclic Assembly B",
                    "kind": "assembly",
                    "bom": { "items": [ { "material": "A", "quantity": 1, "unit": "ea" } ] }
                },
                {
                    "id": "A",
                    "description": "Duplicate A attempting to wipe BOM edges",
                    "kind": "bought"
                },
                {
                    "id": "P1",
                    "description": "Leaf Part",
                    "kind": "bought"
                }
            ]
        }"#,
    )
    .unwrap();

    fs::write(
        ledger_dir.join("purchases.export.json"),
        r#"{
            "schema_version": 1,
            "currency_scales": { "USD": 2 },
            "orders": [],
            "purchases": [
                {
                    "purchase_id": "pur-neg-qty",
                    "vendor": "Amazon",
                    "description": "Negative qty purchase B0NEGQTY01",
                    "section": "1",
                    "purpose": "components",
                    "stream": "purchase",
                    "record_role": "purchase",
                    "fulfillment": "ACQUIRED",
                    "contributes": true,
                    "currency": "USD",
                    "amount_minor": 1000,
                    "quantity": -7
                },
                {
                    "purchase_id": "pur-pos-qty",
                    "vendor": "Amazon",
                    "description": "Positive qty purchase B0NEGQTY01",
                    "section": "1",
                    "purpose": "components",
                    "stream": "purchase",
                    "record_role": "purchase",
                    "fulfillment": "ACQUIRED",
                    "contributes": true,
                    "currency": "USD",
                    "amount_minor": 500,
                    "quantity": 3
                }
            ],
            "events": [],
            "allocations": [],
            "summary": {
                "fulfillment": { "by_status": [{ "fulfillment": "ACQUIRED", "currency": "USD", "amount_minor": 1500 }] },
                "procurement": {
                    "totals": [{ "currency": "USD", "total_minor": 1500 }],
                    "purpose_totals": [{ "purpose": "components", "currency": "USD", "amount_minor": 1500 }],
                    "monthly": [],
                    "undated_unallocated": [{ "currency": "USD", "total_minor": 1500 }]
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
            "resources": [
                {
                    "id": "R-NEG-REP",
                    "name": "Negative Reported Baseline",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "reported": { "onHand": -12, "asOf": "2026-10-01" }
                },
                {
                    "id": "R-UNK-NEG-REP",
                    "name": "Unknown + Negative Reported Baseline",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "balanceUnknown": true,
                    "reported": { "onHand": -4, "asOf": "2026-10-01" }
                },
                {
                    "id": "R-COUNT-KNOWN",
                    "name": "Known Resource Target of Negative Count",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "reported": { "onHand": 8, "asOf": "2026-10-01" }
                },
                {
                    "id": "R-NEG-PUR-EXPLICIT",
                    "name": "Explicit Negative Purchase Qty",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "purchases": [
                        { "id": "pur-neg-qty", "packSize": 2 },
                        { "id": "pur-pos-qty", "packSize": 2 }
                    ]
                },
                {
                    "id": "R-NEG-PUR-ASIN",
                    "name": "ASIN Match Negative Purchase Qty + Negative Planning",
                    "unit": "pieces",
                    "materials": ["P1"],
                    "match": {
                        "asin": "B0NEGQTY01",
                        "packSize": 2
                    },
                    "planning": {
                        "root": "P1",
                        "perUnit": -1.5,
                        "materialAllowance": -0.25,
                        "reusable": false
                    }
                }
            ],
            "events": [
                {
                    "id": "ev-neg-cnt-known",
                    "kind": "count",
                    "resource": "R-COUNT-KNOWN",
                    "quantity": -9,
                    "occurredAt": "2026-10-05"
                },
                {
                    "id": "ev-neg-cnt-unk",
                    "kind": "count",
                    "resource": "R-UNK-NEG-REP",
                    "quantity": -3,
                    "occurredAt": "2026-10-05"
                },
                {
                    "id": "ev-neg-cnt-mat",
                    "kind": "count",
                    "material": "P1",
                    "quantity": -2,
                    "occurredAt": "2026-10-05"
                }
            ]
        }"#,
    )
    .unwrap();
    fs::write(ledger_dir.join("labor.md"), "# Labor\n").unwrap();
    fs::write(ledger_dir.join("machine-time.md"), "# MT\n").unwrap();
    fs::write(ledger_dir.join("fitted.json"), r#"{"fitted":[]}"#).unwrap();

    let store_dir = tempdir().unwrap();
    let rep = reconcile_homesodamachine(fixture.path(), store_dir.path()).unwrap();
    assert!(!rep.is_clean());
    assert!(
        !rep.bom_is_acyclic,
        "duplicate material ID must NOT overwrite/mask BOM cycle A -> B -> A"
    );

    let has = |needle: &str| rep.discrepancies.iter().any(|d| d.contains(needle));
    assert!(has("BOM cycle"), "{:?}", rep.discrepancies);
    assert!(has("duplicate material id 'A'"), "{:?}", rep.discrepancies);
    assert!(has("purchase 'pur-neg-qty' has negative quantity (-7)"), "{:?}", rep.discrepancies);
    assert!(has("resource 'R-NEG-REP' has negative reported.onHand (-12)"), "{:?}", rep.discrepancies);
    assert!(has("resource 'R-UNK-NEG-REP' has negative reported.onHand (-4)"), "{:?}", rep.discrepancies);
    assert!(has("ev-neg-cnt-known") && has("has negative quantity -9"), "{:?}", rep.discrepancies);
    assert!(has("ev-neg-cnt-unk") && has("has negative quantity -3"), "{:?}", rep.discrepancies);
    assert!(has("ev-neg-cnt-mat") && has("has negative quantity -2"), "{:?}", rep.discrepancies);
    assert!(has("has negative planning.perUnit (-1.5)"), "{:?}", rep.discrepancies);
    assert!(has("has negative planning.materialAllowance (-0.25)"), "{:?}", rep.discrepancies);

    let store = JsonlSqliteStore::open(store_dir.path()).unwrap();
    let stock_evs = store
        .query(&bomcad_erp_core::EventFilter {
            aggregate_type: Some("stock".into()),
            event_type: Some("stock.balance_ingested".into()),
            ..Default::default()
        })
        .unwrap();

    // Negative reported.onHand baseline skipped (stays unknown/null, never -12)
    let neg_rep = stock_evs.iter().find(|e| e.aggregate_id == "R-NEG-REP").unwrap();
    assert!(neg_rep.payload["derived_on_hand"].is_null(), "{}", neg_rep.payload);
    assert_eq!(neg_rep.payload["balance_unknown"], true);

    // Negative count on unknown resource must NOT clear balance_unknown or mutate derived_on_hand
    let unk_neg = stock_evs.iter().find(|e| e.aggregate_id == "R-UNK-NEG-REP").unwrap();
    assert!(unk_neg.payload["derived_on_hand"].is_null(), "{}", unk_neg.payload);
    assert_eq!(unk_neg.payload["balance_unknown"], true);

    // Negative count on known resource must NOT mutate derived_on_hand (stays 8)
    let cnt_known = stock_evs.iter().find(|e| e.aggregate_id == "R-COUNT-KNOWN").unwrap();
    assert_eq!(cnt_known.payload["derived_on_hand"], "8");

    // Negative purchase qty (-7) skipped; only positive purchase qty (3 * 2 = 6) counted!
    let exp_res = stock_evs.iter().find(|e| e.aggregate_id == "R-NEG-PUR-EXPLICIT").unwrap();
    assert_eq!(exp_res.payload["derived_on_hand"], "6");
    let asin_res = stock_evs.iter().find(|e| e.aggregate_id == "R-NEG-PUR-ASIN").unwrap();
    assert_eq!(asin_res.payload["derived_on_hand"], "6");
    assert!(asin_res.payload["planning"]["per_unit"].is_null());
    assert!(asin_res.payload["planning"]["material_allowance"].is_null());
}
