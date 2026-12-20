//! Database-per-tenant SQLite WAL pool, versioned SQL migrations, atomic in-transaction CQRS
//! materialized projections, and multi-tenant registry.

pub mod event_chain;
pub mod http_idempotency;
pub mod migrations;
pub mod projections;
pub mod recovery;
pub mod registry;
pub mod sqlite_pool;

pub use event_chain::{
    EventChainRow, EventChainVerification, GENESIS_EVENT_HASH, compute_event_chain_hash,
    require_valid_event_hash_chain, verify_event_hash_chain_on_conn,
};
pub use http_idempotency::{
    ActiveHttpIdempotency, DEFAULT_IN_FLIGHT_LEASE_SECS, HttpIdempotencyClaim,
    HttpIdempotencyCommittedRecord, HttpIdempotencyResponse, HttpIdempotencyScope,
    HttpIdempotencyScopeGuard, enter_http_idempotency_scope,
};
pub use migrations::{
    AppliedMigration, LATEST_SCHEMA_VERSION, MIGRATION_HTTP_IDEMPOTENCY_SQL, MIGRATION_V1_SQL,
    MIGRATION_V2_SQL, MIGRATION_V3_SQL, MIGRATIONS, Migration, applied_migrations,
    apply_custom_migration, current_schema_version, run_migrations,
};
pub use projections::{
    BankLineRow, CadFitRuleRow, CadFitRunRow, CompanyProjectionRow, DocumentRow, DrawingBalloonRow,
    EcoChecklistItemRow, EcoCommentRow, EcoRow, EcoSignoffRow, EcoWorkflowRow, FilePdmFieldsUpdate,
    GlBalanceRow, GlEntryRow, HanaBaselineSnapshotRow, MrpExceptionTriageRow, MrpPirRow,
    MrpQuotaArrangementRow, MrpSourceListRow, PlannedOrderRow, PmOutageRow, ProposalRow,
    PurchaseOrderProjRow, RequisitionProjRow, SalesOrderProjRow, StoRow, StockPositionRow,
    TenantFileRow, TenantHealthStats, WebhookIdempotencyRow, WorkOrderProjRow,
    stock_position_key_hash,
};
pub use registry::{
    InPlaceRestoreReport, MAX_ATTACHED_TENANTS, PreRestoreSnapshotInfo,
    TENANT_BACKUP_FORMAT_VERSION, TENANT_DB_FILENAME, TenantBackupManifest, TenantBackupReport,
    TenantDescriptor, TenantRegistry, extract_verified_backup_sqlite, stage_verified_backup_bundle,
    validate_tenant_slug,
};
pub use sqlite_pool::{
    DEFAULT_READER_POOL_SIZE, MAX_READER_POOL_SIZE, MIN_READER_POOL_SIZE, ReadConnGuard, TenantDb,
};

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};
    use std::thread;

    use chrono::{NaiveDate, Utc};
    use rust_decimal::Decimal;
    use serde_json::json;

    use bomcad_erp_core::{
        Checkpoint, CompanyCode, Currency, ErpError, EventEnvelope, EventFilter, EventStore,
        FiscalPeriod, JournalEntry, JournalLine, PlantId, accounts,
    };

    use super::*;

    fn make_journal_entry(
        id: &str,
        company: &str,
        date: NaiveDate,
        debit_acct: &str,
        credit_acct: &str,
        amount: Decimal,
        ccy: Currency,
        memo: &str,
    ) -> JournalEntry {
        JournalEntry {
            id: id.to_string(),
            company: CompanyCode::new(company),
            posting_date: date,
            document_date: date,
            period: FiscalPeriod::from_date(date),
            reference: memo.to_string(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(debit_acct, amount, ccy, memo),
                JournalLine::credit(credit_acct, amount, ccy, memo),
            ],
            posted_by: "tester".to_string(),
        }
    }

    #[test]
    fn strict_slug_validation_enforces_charset_and_length() {
        assert!(validate_tenant_slug("a").is_ok());
        assert!(validate_tenant_slug("volttrack_us-01").is_ok());
        assert!(validate_tenant_slug(&"a".repeat(64)).is_ok());

        for bad in [
            "",
            &"a".repeat(65),
            "UpperCase",
            "../escape",
            "a/b",
            "a\\b",
            "acme.corp",
            "acme corp",
            "acme\0null",
            "..",
            ".",
        ] {
            assert!(
                validate_tenant_slug(bad).is_err(),
                "expected slug '{bad}' to be rejected"
            );
        }
    }

    #[test]
    fn o1_health_stats_and_known_companies_on_5000_events() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("scale.sqlite");
        let db = TenantDb::open(&db_path).expect("open tenant db");
        db.set_tenant_metadata(Some("scale_tenant"), Some("manufacturing"))
            .expect("set metadata");

        let companies = ["US01", "DE01", "MX01"];
        let batch_size = 500usize;
        for chunk in 0..10usize {
            let mut batch = Vec::with_capacity(batch_size);
            for i in 0..batch_size {
                let idx = chunk * batch_size + i;
                let co = companies[idx % companies.len()];
                batch.push(EventEnvelope::new(
                    co,
                    Some(PlantId::new(format!("{co}-P1"))),
                    "bench",
                    "w1",
                    "ping",
                    format!("P-{idx}"),
                    "bench.ping",
                    json!({ "idx": idx }),
                ));
            }
            let appended = db.append(&batch).expect("append batch");
            assert_eq!(appended.len(), batch_size);
        }

        let stats = db.health_stats().expect("health_stats");
        assert_eq!(stats.tenant_slug.as_deref(), Some("scale_tenant"));
        assert_eq!(stats.business_profile.as_deref(), Some("manufacturing"));
        assert_eq!(stats.schema_version, LATEST_SCHEMA_VERSION);
        assert_eq!(stats.event_count, 5_000);
        assert_eq!(stats.last_seq, 5_000);
        assert!(stats.wal_mode);
        assert_eq!(stats.reader_pool_size, DEFAULT_READER_POOL_SIZE);
        assert_eq!(
            stats.companies,
            vec![
                CompanyCode::new("DE01"),
                CompanyCode::new("MX01"),
                CompanyCode::new("US01"),
            ]
        );

        let known = db.known_companies().expect("known_companies");
        assert_eq!(known, stats.companies);
        assert_eq!(db.latest_seq().expect("latest_seq"), 5_000);
    }

    #[test]
    fn concurrent_readers_and_writers_stress_test() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("concurrent.sqlite");
        let db = Arc::new(TenantDb::open_with_pool_size(&db_path, 6).expect("open WAL db"));

        let writer_threads = 4usize;
        let events_per_writer = 60usize;
        let reader_threads = 8usize;
        let barrier = Arc::new(Barrier::new(writer_threads + reader_threads));

        let mut handles = Vec::new();
        for w in 0..writer_threads {
            let db = Arc::clone(&db);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                let date = NaiveDate::from_ymd_opt(2026, 4, 15).expect("date");
                for i in 0..events_per_writer {
                    let seq_num = db.next_sequence("JE-2026").expect("next_sequence");
                    let je = make_journal_entry(
                        &format!("JE-{w}-{i}-{seq_num}"),
                        "US01",
                        date,
                        accounts::CASH,
                        accounts::PRODUCT_REVENUE,
                        Decimal::new(1000, 2),
                        Currency::USD,
                        "Concurrent sale",
                    );
                    let ev = EventEnvelope::new(
                        "US01",
                        None,
                        format!("writer-{w}"),
                        format!("w-{w}"),
                        "journal",
                        je.id.clone(),
                        "journal.posted",
                        serde_json::to_value(&je).expect("je json"),
                    );
                    db.append(&[ev]).expect("concurrent append");
                }
            }));
        }

        for _ in 0..reader_threads {
            let db = Arc::clone(&db);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                let co = CompanyCode::new("US01");
                for _ in 0..80 {
                    let stats = db.health_stats().expect("concurrent health_stats");
                    let known = db.known_companies().expect("concurrent known_companies");
                    let bals = db
                        .query_gl_balances(&co, Some("2026-04"))
                        .expect("concurrent gl balances");
                    assert!(stats.event_count <= (writer_threads * events_per_writer) as u64);
                    if stats.event_count > 0 {
                        assert!(known.contains(&co));
                        // Balanced journals must keep debits == credits at every snapshot!
                        let total_dr: i64 = bals.iter().map(|b| b.debit_cents).sum();
                        let total_cr: i64 = bals.iter().map(|b| b.credit_cents).sum();
                        assert_eq!(total_dr, total_cr);
                    }
                }
            }));
        }

        for h in handles {
            h.join().expect("worker thread panicked");
        }

        let total = (writer_threads * events_per_writer) as u64;
        let stats = db.health_stats().expect("final health_stats");
        assert_eq!(stats.event_count, total);
        assert_eq!(stats.last_seq, total);
        assert_eq!(db.next_sequence("JE-2026").expect("next seq"), total + 1);

        let bals = db
            .query_gl_balances(&CompanyCode::new("US01"), Some("2026-04"))
            .expect("final gl balances");
        let cash = bals
            .iter()
            .find(|b| b.account_code == accounts::CASH)
            .expect("cash balance");
        assert_eq!(cash.debit_cents, (total as i64) * 1000);
        assert_eq!(cash.functional_debit_str, format!("{}", total * 10));
    }

    #[test]
    fn same_number_on_a_bill_and_two_companies_invoices_keeps_three_balances() {
        let db = TenantDb::open_in_memory().unwrap();
        let event = |company: &str, stream: &str, kind: &str, payload| {
            EventEnvelope::new(company, None, "desk", "test", stream, "108", kind, payload)
        };
        db.append(&[
            event("A", "ar", "ar.invoice_posted", json!({"invoice_id":"108","grand_total":"200"})),
            event("B", "ar", "ar.invoice_posted", json!({"invoice_id":"108","grand_total":"400"})),
            event("A", "ap", "ap.invoice_posted", json!({"invoice_id":"108","grand_total":"90"})),
            event("A", "ar", "ar.receipt_posted", json!({"invoice_id":"108","amount":"60"})),
            event("A", "ap", "ap.payment_posted", json!({"invoice_id":"108","amount":"20"})),
        ]).unwrap();
        let balances = |company: &str, kind| {
            db.query_documents(&CompanyCode::new(company), Some(kind), None).unwrap()
                .into_iter().map(|row| row.balance_str.parse::<Decimal>().unwrap()).collect::<Vec<_>>()
        };
        let check = || {
            assert_eq!(balances("A", "invoice"), [Decimal::from(140)]);
            assert_eq!(balances("B", "invoice"), [Decimal::from(400)]);
            assert_eq!(balances("A", "vendor_bill"), [Decimal::from(70)]);
        };
        check();
        db.rebuild_projections().unwrap();
        check();
    }

    #[test]
    fn atomic_projections_and_rebuild_projections_exact_parity() {
        let db = TenantDb::open_in_memory().expect("open in-memory db");
        db.set_tenant_metadata(Some("parity_co"), Some("enterprise"))
            .expect("set metadata");
        let co = CompanyCode::new("US01");
        let date = NaiveDate::from_ymd_opt(2026, 5, 10).expect("date");

        // Allocate sequence before rebuild to prove proj_sequences is preserved across rebuilds.
        assert_eq!(db.next_sequence("PO-2026").expect("seq 1"), 1);
        assert_eq!(db.next_sequence("PO-2026").expect("seq 2"), 2);

        // 1. Company profile
        let ev_co = EventEnvelope::new(
            "US01",
            None,
            "admin",
            "w1",
            "company",
            "US01",
            "company.created",
            json!({
                "company_code": "US01",
                "legal_name": "VoltTrack USA Inc.",
                "functional_currency": "USD",
                "profile": "enterprise"
            }),
        );

        // 2. GL entry + reversal
        let je1 = make_journal_entry(
            "JE-0001",
            "US01",
            date,
            accounts::CASH,
            accounts::PRODUCT_REVENUE,
            Decimal::new(25050, 2),
            Currency::USD,
            "Hardware invoice payment",
        );
        let ev_je1 = EventEnvelope::new(
            "US01",
            None,
            "acct",
            "w1",
            "journal",
            "JE-0001",
            "journal.posted",
            serde_json::to_value(&je1).expect("je1 json"),
        );
        let je2 = make_journal_entry(
            "JE-0002",
            "US01",
            date,
            accounts::INVENTORY_RAW,
            accounts::ACCOUNTS_PAYABLE,
            Decimal::new(10000, 2),
            Currency::USD,
            "Raw material receipt",
        );
        let ev_je2 = EventEnvelope::new(
            "US01",
            None,
            "acct",
            "w1",
            "journal",
            "JE-0002",
            "journal.posted",
            serde_json::to_value(&je2).expect("je2 json"),
        );
        let je2_rev = je2.reversal("JE-0002-REV", date, "acct");
        let ev_je2_rev = EventEnvelope::new(
            "US01",
            None,
            "acct",
            "w1",
            "journal",
            "JE-0002-REV",
            "journal.reversed",
            serde_json::to_value(&je2_rev).expect("je2_rev json"),
        )
        .with_reverses(ev_je2.id);

        // 3. Stock receipt & partial issue
        let ev_stk_in = EventEnvelope::new(
            "US01",
            Some(PlantId::new("US-01")),
            "wh",
            "w1",
            "stock",
            "PART-MOTOR-01",
            "stock.received",
            json!({
                "revision": "B",
                "layer_deltas": [{
                    "stock_key": {
                        "company": "US01",
                        "plant": "US-01",
                        "storage_location": "RAW",
                        "part_id": "PART-MOTOR-01",
                        "bucket": { "kind": "project_q_stock", "wbs_id": "WBS-100" },
                        "lot_id": "LOT-A1",
                        "serial_no": null
                    },
                    "qty_delta": "25",
                    "value_delta": "1250.00",
                    "currency": "USD"
                }]
            }),
        );
        let ev_stk_out = EventEnvelope::new(
            "US01",
            Some(PlantId::new("US-01")),
            "wh",
            "w1",
            "stock",
            "PART-MOTOR-01",
            "stock.issued",
            json!({
                "revision": "B",
                "layer_deltas": [{
                    "stock_key": {
                        "company": "US01",
                        "plant": "US-01",
                        "storage_location": "RAW",
                        "part_id": "PART-MOTOR-01",
                        "bucket": { "kind": "project_q_stock", "wbs_id": "WBS-100" },
                        "lot_id": "LOT-A1",
                        "serial_no": null
                    },
                    "qty_delta": "-10",
                    "value_delta": "-500.00",
                    "currency": "USD"
                }]
            }),
        );

        // 4. Unified documents (PO drafted -> approved, AR invoice -> partial receipt)
        let ev_po_draft = EventEnvelope::new(
            "US01",
            Some(PlantId::new("US-01")),
            "buyer",
            "w1",
            "po",
            "PO-1001",
            "po.drafted",
            json!({
                "id": "PO-1001",
                "vendor_id": "VEND-42",
                "date": "2026-05-01",
                "due_date": "2026-05-20",
                "total_amount": "5000.00",
                "currency": "USD"
            }),
        );
        let ev_po_approve = EventEnvelope::new(
            "US01",
            Some(PlantId::new("US-01")),
            "mgr",
            "w1",
            "po",
            "PO-1001",
            "po.approved",
            json!({ "po_id": "PO-1001", "approved_by": "mgr" }),
        );
        let ev_inv = EventEnvelope::new(
            "US01",
            None,
            "ar",
            "w1",
            "ar",
            "INV-2001",
            "ar.invoice_posted",
            json!({
                "invoice_id": "INV-2001",
                "customer_id": "CUST-9",
                "date": "2026-05-02",
                "due_date": "2026-06-01",
                "grand_total": "1000.00",
                "currency": "USD"
            }),
        );
        let ev_rcpt = EventEnvelope::new(
            "US01",
            None,
            "ar",
            "w1",
            "ar",
            "INV-2001",
            "ar.receipt_posted",
            json!({ "invoice_id": "INV-2001", "amount": "400.00" }),
        );

        // 5. MRP planned order created + firmed
        let ev_plo = EventEnvelope::new(
            "US01",
            Some(PlantId::new("US-01")),
            "mrp",
            "w1",
            "planned_order",
            "PLO-01",
            "mrp.planned_order_created",
            json!({
                "id": "PLO-01",
                "plant": "US-01",
                "part_id": "PART-FRAME",
                "segment": "WBS-100",
                "kind": "make",
                "qty": "12",
                "start_date": "2026-05-12",
                "due_date": "2026-05-18"
            }),
        );
        let ev_plo_firm = EventEnvelope::new(
            "US01",
            Some(PlantId::new("US-01")),
            "planner",
            "w1",
            "planned_order",
            "PLO-01",
            "mrp.planned_order_firmed",
            json!({ "plo_id": "PLO-01" }),
        );

        // 6. Bank line imported + matched
        let ev_bank_in = EventEnvelope::new(
            "US01",
            None,
            "acct",
            "w1",
            "books_statement_line",
            "STL-1100-abc",
            "books.statement_line_imported",
            json!({
                "line_id": "STL-1100-abc",
                "account_code": "1100",
                "date": "2026-05-10",
                "amount": "250.50",
                "external_id": "FIT-9988"
            }),
        );
        let ev_bank_match = EventEnvelope::new(
            "US01",
            None,
            "acct",
            "w1",
            "books_statement_match",
            "STL-1100-abc",
            "books.statement_line_matched",
            json!({
                "line_id": "STL-1100-abc",
                "journal_entry_id": "JE-0001"
            }),
        );

        // 7. PM outage created + completed
        let ev_pm_new = EventEnvelope::new(
            "US01",
            Some(PlantId::new("US-01")),
            "maint",
            "w1",
            "maintenance_order",
            "MO-PM-1",
            "pm.order_created",
            json!({
                "order": {
                    "order_id": "MO-PM-1",
                    "plant": "US-01",
                    "work_center_id": "WC-CNC-1",
                    "equipment_id": "EQ-CNC-01",
                    "scheduled_start": "2026-05-15",
                    "estimated_downtime_minutes": 180,
                    "status": "scheduled"
                }
            }),
        );
        let ev_pm_done = EventEnvelope::new(
            "US01",
            Some(PlantId::new("US-01")),
            "maint",
            "w1",
            "maintenance_order",
            "MO-PM-1",
            "pm.order_completed",
            json!({ "order_id": "MO-PM-1", "actual_downtime_minutes": 120 }),
        );

        // 8. Copilot proposal proposed -> approved -> executed
        let ev_prop = EventEnvelope::new(
            "US01",
            Some(PlantId::new("US-01")),
            "copilot-mrp",
            "w1",
            "copilot_proposal",
            "PROP-1",
            "copilot.proposed",
            json!({
                "id": "PROP-1",
                "copilot_kind": "shortage_reschedule",
                "proposed_by_actor": "copilot-mrp",
                "evidence": { "verification_passed": true }
            }),
        );
        let ev_prop_app = EventEnvelope::new(
            "US01",
            Some(PlantId::new("US-01")),
            "human-buyer",
            "w1",
            "copilot_proposal",
            "PROP-1",
            "copilot.approved",
            json!({ "proposal_id": "PROP-1", "decided_by": "human-buyer" }),
        );

        let all = vec![
            ev_co,
            ev_je1,
            ev_je2,
            ev_je2_rev,
            ev_stk_in,
            ev_stk_out,
            ev_po_draft,
            ev_po_approve,
            ev_inv,
            ev_rcpt,
            ev_plo,
            ev_plo_firm,
            ev_bank_in,
            ev_bank_match,
            ev_pm_new,
            ev_pm_done,
            ev_prop,
            ev_prop_app,
        ];
        let appended = db.append(&all).expect("append domain events");
        assert_eq!(appended.len(), all.len());

        // Capture live projection snapshot across every table.
        let live_stats = db.health_stats().expect("live stats");
        let live_companies = db.company_projections().expect("live companies");
        let live_gl_bal = db.query_gl_balances(&co, None).expect("live gl balances");
        let live_gl_ent = db.query_gl_entries(&co, None, None).expect("live gl entries");
        let live_stock = db
            .query_stock_positions(&co, None, None)
            .expect("live stock");
        let live_docs = db.query_documents(&co, None, None).expect("live docs");
        let live_plos = db
            .query_planned_orders(&co, None, None)
            .expect("live plos");
        let live_bank = db.query_bank_lines(&co, None, None).expect("live bank");
        let live_pm = db.query_pm_outages(&co, None, false).expect("live pm");
        let live_props = db.query_proposals(&co, None).expect("live proposals");

        // Spot-check domain semantics on live projections.
        assert_eq!(live_companies[0].legal_name, "VoltTrack USA Inc.");
        assert_eq!(live_gl_ent.len(), 3);
        assert!(live_gl_ent[1].reversed_by.is_some());
        assert_eq!(live_stock.len(), 1);
        assert_eq!(live_stock[0].qty_str, "15");
        assert_eq!(live_stock[0].value_str, "750");
        assert_eq!(live_stock[0].wbs, "WBS-100");
        let po_doc = live_docs.iter().find(|d| d.doc_id == "PO-1001").expect("PO");
        assert_eq!(po_doc.status, "approved");
        assert_eq!(po_doc.party_id.as_deref(), Some("VEND-42"));
        let inv_doc = live_docs
            .iter()
            .find(|d| d.doc_id == "INV-2001")
            .expect("INV");
        assert_eq!(inv_doc.status, "partially_paid");
        assert_eq!(inv_doc.balance_str, "600");
        assert!(live_plos[0].firmed);
        assert_eq!(live_bank[0].status, "matched");
        assert_eq!(live_bank[0].matched_event_id.as_deref(), Some("JE-0001"));
        assert!(!live_pm[0].active);
        assert_eq!(live_pm[0].duration_hours_str, "2");
        assert_eq!(live_props[0].status, "approved");
        assert!(live_props[0].verification_passed);

        // Rebuild all projections from `events` and verify 100% parity!
        let replayed = db.rebuild_projections().expect("rebuild_projections");
        assert_eq!(replayed, all.len() as u64);

        assert_eq!(db.health_stats().expect("rebuilt stats"), live_stats);
        assert_eq!(
            db.company_projections().expect("rebuilt companies"),
            live_companies
        );
        assert_eq!(
            db.query_gl_balances(&co, None).expect("rebuilt gl bal"),
            live_gl_bal
        );
        assert_eq!(
            db.query_gl_entries(&co, None, None).expect("rebuilt gl ent"),
            live_gl_ent
        );
        assert_eq!(
            db.query_stock_positions(&co, None, None)
                .expect("rebuilt stock"),
            live_stock
        );
        assert_eq!(
            db.query_documents(&co, None, None).expect("rebuilt docs"),
            live_docs
        );
        assert_eq!(
            db.query_planned_orders(&co, None, None)
                .expect("rebuilt plos"),
            live_plos
        );
        assert_eq!(
            db.query_bank_lines(&co, None, None).expect("rebuilt bank"),
            live_bank
        );
        assert_eq!(
            db.query_pm_outages(&co, None, false).expect("rebuilt pm"),
            live_pm
        );
        assert_eq!(
            db.query_proposals(&co, None).expect("rebuilt props"),
            live_props
        );
        // Sequence counter was preserved across projection rebuild.
        assert_eq!(db.next_sequence("PO-2026").expect("seq 3"), 3);
    }

    #[test]
    fn jsonl_audit_log_export_and_idempotent_import_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src_db = TenantDb::open(dir.path().join("src.sqlite")).expect("open src");
        let date = NaiveDate::from_ymd_opt(2026, 6, 1).expect("date");

        let mut events = Vec::new();
        for i in 0..25 {
            let je = make_journal_entry(
                &format!("JE-{i:04}"),
                "US01",
                date,
                accounts::CASH,
                accounts::PRODUCT_REVENUE,
                Decimal::new(5000, 2),
                Currency::USD,
                "Audit log sale",
            );
            events.push(EventEnvelope::new(
                "US01",
                None,
                "alice",
                "w1",
                "journal",
                je.id.clone(),
                "journal.posted",
                serde_json::to_value(&je).expect("json"),
            ));
        }
        src_db.append(&events).expect("append");

        let jsonl_path = dir.path().join("audit.jsonl");
        let exported = src_db
            .export_jsonl_audit_log(&jsonl_path)
            .expect("export jsonl");
        assert_eq!(exported, 25);

        let dst_db = TenantDb::open(dir.path().join("dst.sqlite")).expect("open dst");
        let imported = dst_db
            .import_jsonl_audit_log(&jsonl_path)
            .expect("import jsonl");
        assert_eq!(imported, 25);

        // Re-importing the exact same JSONL file is 100% idempotent.
        let reimported = dst_db
            .import_jsonl_audit_log(&jsonl_path)
            .expect("reimport jsonl");
        assert_eq!(reimported, 0);

        let co = CompanyCode::new("US01");
        assert_eq!(
            src_db.query_gl_balances(&co, None).expect("src gl"),
            dst_db.query_gl_balances(&co, None).expect("dst gl")
        );
        assert_eq!(
            dst_db.health_stats().expect("dst stats").event_count,
            25
        );
    }

    #[test]
    fn occ_concurrency_conflict_idempotency_and_checkpoints() {
        let db = TenantDb::open_in_memory().expect("open in-memory");
        let ev1 = EventEnvelope::new(
            "US01",
            None,
            "alice",
            "w1",
            "po",
            "PO-OCC-1",
            "po.drafted",
            json!({ "id": "PO-OCC-1", "total_amount": "100.00" }),
        );
        let appended = db
            .append_expected("po", "PO-OCC-1", 0, &[ev1.clone()])
            .expect("first append");
        assert_eq!(appended.len(), 1);
        assert_eq!(db.get_by_id(ev1.id).expect("get_by_id").unwrap().id, ev1.id);

        // Duplicate EventId append is idempotent.
        let dup = db.append(&[ev1.clone()]).expect("dup append");
        assert!(dup.is_empty());
        assert_eq!(db.health_stats().expect("stats").event_count, 1);

        // Stale expected_version fails with ConcurrencyConflict.
        let ev2 = EventEnvelope::new(
            "US01",
            None,
            "bob",
            "w2",
            "po",
            "PO-OCC-1",
            "po.approved",
            json!({ "po_id": "PO-OCC-1" }),
        );
        let err = db
            .append_expected("po", "PO-OCC-1", 0, &[ev2.clone()])
            .unwrap_err();
        assert!(matches!(
            err,
            ErpError::ConcurrencyConflict {
                expected: 0,
                actual: 1,
                ..
            }
        ));

        // Multi-stream atomic OCC check succeeds when versions match.
        let ok = db
            .append_expected_all(&[("po", "PO-OCC-1", 1), ("journal", "JE-NEW", 0)], &[ev2])
            .expect("multi-stream append");
        assert_eq!(ok.len(), 1);

        // Checkpoints round-trip.
        let cp = Checkpoint::new(
            CompanyCode::new("US01"),
            FiscalPeriod::new(2026, 4).expect("period"),
            ev1.id,
            Utc::now(),
            2,
            json!({ "trial_balance": "0.00" }),
        );
        db.save_checkpoint(&cp).expect("save_checkpoint");
        let loaded = db
            .latest_checkpoint(&CompanyCode::new("US01"))
            .expect("latest_checkpoint")
            .expect("checkpoint present");
        assert_eq!(loaded.state_hash, cp.state_hash);
        assert_eq!(loaded.period, cp.period);

        // Custom migration updates PRAGMA user_version idempotently.
        let custom_ver = LATEST_SCHEMA_VERSION + 1;
        assert!(
            db.apply_custom_migration(
                custom_ver,
                "v_next_test_ext",
                "CREATE TABLE ext_notes (id TEXT PRIMARY KEY);"
            )
            .expect("apply custom migration")
        );
        assert!(
            !db.apply_custom_migration(
                custom_ver,
                "v_next_test_ext",
                "CREATE TABLE ext_notes (id TEXT PRIMARY KEY);"
            )
            .expect("idempotent custom migration")
        );
        assert_eq!(
            db.health_stats().expect("stats custom").schema_version,
            custom_ver
        );
    }

    #[test]
    fn a_multi_step_command_is_invisible_until_commit_and_rolls_back_on_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = TenantDb::open(dir.path().join("workspace.sqlite")).expect("open tenant db");
        let event = |kind: &str| {
            EventEnvelope::new("US01", None, "owner", "test", kind, "WO1", kind, json!({}))
        };

        let failed = db.with_writer_tx(|tx| {
            TenantDb::append_events_in_tx(tx, &[event("issue")])?;
            assert_eq!(db.latest_seq()?, 0);
            TenantDb::append_expected_in_tx(tx, &[("issue", "WO1", 0)], &[event("duplicate")])
        });
        assert!(matches!(failed, Err(ErpError::ConcurrencyConflict { .. })));
        assert_eq!(db.latest_seq().expect("latest_seq"), 0);

        db.with_writer_tx(|tx| {
            TenantDb::append_events_in_tx(tx, &[event("issue")])?;
            TenantDb::append_expected_in_tx(
                tx,
                &[("issue", "WO1", 1), ("receipt", "WO1", 0)],
                &[event("receipt")],
            )?;
            assert_eq!(db.latest_seq()?, 0);
            Ok(())
        })
        .expect("commit both steps");
        assert_eq!(db.latest_seq().expect("latest_seq"), 2);
    }

    #[test]
    fn registry_lifecycle_backup_restore_and_attached_consolidation() {
        // Verify IEEE CRC-32 standard test vector "123456789" == 0xCBF4_3926.
        assert_eq!(crate::registry::crc32_ieee(b"123456789"), 0xCBF4_3926);

        let dir = tempfile::tempdir().expect("tempdir");
        let registry = TenantRegistry::open(dir.path()).expect("open registry");

        let us_db = registry
            .create_tenant("us_corp", Some("enterprise"))
            .expect("create us_corp");
        let de_db = registry
            .create_tenant("de_gmbh", Some("enterprise"))
            .expect("create de_gmbh");

        // Cached handle reuse returns exact same Arc pointer.
        let us_again = registry.open_tenant("us_corp").expect("open cached");
        assert!(Arc::ptr_eq(&us_db, &us_again));

        let date = NaiveDate::from_ymd_opt(2026, 4, 20).expect("date");
        let us_je = make_journal_entry(
            "JE-US-1",
            "US01",
            date,
            accounts::CASH,
            accounts::PRODUCT_REVENUE,
            Decimal::new(150000, 2),
            Currency::USD,
            "US sales",
        );
        let de_je = make_journal_entry(
            "JE-DE-1",
            "DE01",
            date,
            accounts::CASH,
            accounts::PRODUCT_REVENUE,
            Decimal::new(250000, 2),
            Currency::EUR,
            "DE sales",
        );
        us_db
            .append(&[EventEnvelope::new(
                "US01",
                None,
                "alice",
                "w1",
                "journal",
                "JE-US-1",
                "journal.posted",
                serde_json::to_value(&us_je).expect("json"),
            )])
            .expect("append us");
        de_db
            .append(&[EventEnvelope::new(
                "DE01",
                None,
                "hans",
                "w1",
                "journal",
                "JE-DE-1",
                "journal.posted",
                serde_json::to_value(&de_je).expect("json"),
            )])
            .expect("append de");

        let tenants = registry.list_tenants().expect("list_tenants");
        assert_eq!(tenants.len(), 2);
        assert_eq!(tenants[0].slug, "de_gmbh");
        assert_eq!(tenants[1].slug, "us_corp");
        assert!(tenants[0].cached);

        // Backup to .tar.gz with SHA-256 manifest, verify GZIP magic bytes, restore into fresh slug.
        let backup_path = dir.path().join("us_corp.tar.gz");
        let report = registry
            .backup_tenant("us_corp", &backup_path)
            .expect("backup_tenant");
        assert_eq!(report.manifest.event_count, 1);
        let raw_gz = std::fs::read(&backup_path).expect("read archive");
        assert_eq!(&raw_gz[..3], &[0x1f, 0x8b, 0x08]);

        let (restored_db, restored_manifest) = registry
            .restore_tenant_backup("us_corp_restored", &backup_path)
            .expect("restore_tenant_backup");
        assert_eq!(restored_manifest.event_count, 1);
        assert_eq!(
            restored_db.health_stats().expect("restored stats").tenant_slug.as_deref(),
            Some("us_corp_restored")
        );
        assert_eq!(
            restored_db
                .query(&EventFilter::default())
                .expect("restored events")
                .len(),
            1
        );

        // Tampering with archive bytes must fail CRC-32 / SHA-256 verification.
        let mut tampered = raw_gz;
        let mid = tampered.len() / 2;
        tampered[mid] ^= 0xFF;
        let bad_path = dir.path().join("tampered.tar.gz");
        std::fs::write(&bad_path, tampered).expect("write tampered");
        assert!(
            registry
                .restore_tenant_backup("us_corp_bad", &bad_path)
                .is_err()
        );

        // Multi-entity read-only attached consolidation query across us_corp + de_gmbh.
        let total_cash_cents: i64 = registry
            .read_only_attached_query(&["us_corp", "de_gmbh"], |conn, attached| {
                assert_eq!(attached.len(), 2);
                let sql = format!(
                    "SELECT SUM(debit_cents) FROM ( \
                        SELECT debit_cents FROM {}.proj_gl_balances WHERE account_code = '1100' \
                        UNION ALL \
                        SELECT debit_cents FROM {}.proj_gl_balances WHERE account_code = '1100' \
                     )",
                    attached[0].1, attached[1].1
                );
                let sum: i64 = conn.query_row(&sql, [], |r| r.get(0))?;
                // Attempted write inside read-only consolidation must be rejected by SQLite.
                let write_err = conn.execute(
                    &format!(
                        "INSERT INTO {}.proj_meta (key, value) VALUES ('hack', '1')",
                        attached[0].1
                    ),
                    [],
                );
                assert!(write_err.is_err());
                Ok(sum)
            })
            .expect("read_only_attached_query");
        assert_eq!(total_cash_cents, 400_000);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_rejection_and_private_permissions_hygiene() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().expect("tempdir");
        let real_dir = dir.path().join("vault");
        let db_path = real_dir.join("workspace.sqlite");
        let db = TenantDb::open(&db_path).expect("open vault");
        let _ = db.append(&[EventEnvelope::new(
            "US01",
            None,
            "alice",
            "w1",
            "ping",
            "1",
            "ping.ok",
            json!({}),
        )]);

        let dir_mode = std::fs::metadata(&real_dir)
            .expect("dir meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);

        let db_mode = std::fs::metadata(&db_path)
            .expect("db meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(db_mode, 0o600);

        for ext in ["-wal", "-shm"] {
            let sidecar = dir.path().join("vault").join(format!("workspace.sqlite{ext}"));
            if sidecar.exists() {
                let mode = std::fs::metadata(&sidecar)
                    .expect("sidecar meta")
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(mode, 0o600, "sidecar {ext} should have 0o600 permissions");
            }
        }
        drop(db);

        // Symlinked SQLite file must be rejected.
        let sym_db = dir.path().join("sym.sqlite");
        symlink(&db_path, &sym_db).expect("symlink db");
        assert!(TenantDb::open(&sym_db).is_err());

        // Symlinked parent directory must be rejected.
        let sym_dir = dir.path().join("sym_dir");
        symlink(&real_dir, &sym_dir).expect("symlink dir");
        assert!(TenantDb::open(sym_dir.join("nested.sqlite")).is_err());

        // Symlinked WAL sidecar must be rejected.
        let poisoned_dir = dir.path().join("poison");
        std::fs::create_dir_all(&poisoned_dir).expect("mkdir poison");
        let target_file = dir.path().join("target.txt");
        std::fs::write(&target_file, b"secret").expect("write target");
        symlink(&target_file, poisoned_dir.join("evil.sqlite-wal")).expect("symlink wal");
        assert!(TenantDb::open(poisoned_dir.join("evil.sqlite")).is_err());
    }

    #[test]
    fn migration_v2_in_tx_append_companion_tables_and_full_backup_restore() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = TenantRegistry::open(dir.path()).expect("open registry");
        let db = registry
            .create_tenant("farm_v2", Some("ag_farm"))
            .expect("create tenant");
        assert_eq!(db.health_stats().unwrap().schema_version, LATEST_SCHEMA_VERSION);

        let co = CompanyCode::new("FARM01");
        // Atomic append_events_in_tx + vfdat/hsdat on proj_stock_positions + PO/WO/SO/PR projections.
        db.with_writer_tx(|tx| {
            let ev_stk = EventEnvelope::new(
                "FARM01",
                Some(PlantId::new("P1")),
                "wh",
                "w1",
                "stock",
                "SEED-CORN",
                "stock.received",
                json!({
                    "layer_deltas": [{
                        "stock_key": {
                            "company": "FARM01",
                            "plant": "P1",
                            "storage_location": "BIN1",
                            "part_id": "SEED-CORN",
                            "bucket": "unrestricted",
                            "lot_id": "LOT-2026A"
                        },
                        "qty_delta": "100",
                        "value_delta": "4500.00",
                        "currency": "USD",
                        "vfdat": "2027-06-30",
                        "hsdat": "2026-02-01"
                    }]
                }),
            );
            let ev_po = EventEnvelope::new(
                "FARM01",
                Some(PlantId::new("P1")),
                "buyer",
                "w1",
                "po",
                "PO-V2-1",
                "po.created",
                json!({
                    "id": "PO-V2-1",
                    "vendor_id": "V-COOP",
                    "currency": "USD",
                    "lines": [{"qty_ordered": "50"}]
                }),
            );
            let appended = TenantDb::append_events_in_tx(tx, &[ev_stk, ev_po])?;
            assert_eq!(appended.len(), 2);
            assert!(appended[0].seq.is_some());
            TenantDb::rebuild_projections_in_tx(tx)?;
            Ok(())
        })
        .expect("in-tx append & rebuild");

        let stock = db.query_stock_positions(&co, Some("P1"), Some("SEED-CORN")).unwrap();
        assert_eq!(stock.len(), 1);
        assert_eq!(stock[0].vfdat.as_deref(), Some("2027-06-30"));
        assert_eq!(stock[0].hsdat.as_deref(), Some("2026-02-01"));

        let pos = db.query_purchase_orders(&co, None).unwrap();
        assert_eq!(pos.len(), 1);
        assert_eq!(pos[0].po_id, "PO-V2-1");
        assert_eq!(pos[0].total_ordered_qty_str, "50");

        // Companion tables roundtrip.
        db.upsert_sto(&StoRow {
            sto_id: "STO-1".into(),
            company: co.clone(),
            supplying_plant: "P1".into(),
            receiving_plant: "P2".into(),
            part_id: "VALVE-01".into(),
            qty_ordered_str: "20".into(),
            qty_in_transit_str: "10".into(),
            qty_received_str: "0".into(),
            due_date: Some("2026-07-01".into()),
            status: "in_transit".into(),
            segment: None,
            payload_json: "{}".into(),
            updated_seq: 1,
            updated_at: Utc::now().to_rfc3339(),
        })
        .unwrap();
        assert_eq!(db.list_stos(&co, Some("P2"), None).unwrap().len(), 1);

        db.upsert_eco(&EcoRow {
            eco_id: "ECO-1".into(),
            company: co.clone(),
            part_id: "BRACKET-01".into(),
            from_rev: "A".into(),
            to_rev: "B".into(),
            title: "Slot width change".into(),
            status: "open".into(),
            process_kind: Some("subtractive".into()),
            before_file_id: Some("FILE-A".into()),
            after_file_id: Some("FILE-B".into()),
            payload_json: "{}".into(),
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
        })
        .unwrap();
        assert_eq!(db.list_ecos(&co, Some("BRACKET-01"), None).unwrap().len(), 1);

        assert!(
            db.record_webhook_idempotency(&WebhookIdempotencyRow {
                provider: "stripe".into(),
                external_event_id: "evt_123".into(),
                company: Some("FARM01".into()),
                payload_sha256: "abc".into(),
                status: "processed".into(),
                processed_at: Utc::now().to_rfc3339(),
                response_json: Some("{\"ok\":true}".into()),
            })
            .unwrap()
        );
        assert!(
            !db.record_webhook_idempotency(&WebhookIdempotencyRow {
                provider: "stripe".into(),
                external_event_id: "evt_123".into(),
                company: Some("FARM01".into()),
                payload_sha256: "abc".into(),
                status: "processed".into(),
                processed_at: Utc::now().to_rfc3339(),
                response_json: None,
            })
            .unwrap()
        );

        db.insert_tenant_file(&TenantFileRow {
            file_id: "FILE-A".into(),
            company: co.clone(),
            filename: "bracket_rev_a.step".into(),
            mime_type: "model/step".into(),
            sha256: "deadbeef".into(),
            size_bytes: 128,
            storage_rel_path: "files/deadbeef_bracket_rev_a.step".into(),
            linked_entity_kind: Some("item".into()),
            linked_entity_id: Some("BRACKET-01".into()),
            uploaded_by: "eng".into(),
            created_at: Utc::now().to_rfc3339(),
            doc_number: Some("DOC-BRK-01".into()),
            revision: Some("A".into()),
            pdm_state: "in_work".into(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: None,
            eco_id: None,
        })
        .unwrap();
        assert_eq!(db.list_tenant_files(&co, Some("BRACKET-01")).unwrap().len(), 1);

        db.upsert_mrp_exception_triage(&MrpExceptionTriageRow {
            company: co.clone(),
            exception_key: "10:PO-V2-1".into(),
            status: "acknowledged".into(),
            note: Some("Expediting with vendor".into()),
            updated_by: "elena".into(),
            updated_at: Utc::now().to_rfc3339(),
        })
        .unwrap();
        assert_eq!(db.list_mrp_exception_triage(&co).unwrap().len(), 1);

        db.with_writer_tx(|tx| {
            let n = TenantDb::save_hana_baseline_master_snapshot_in_tx(
                tx,
                "SBX-1",
                &[("master_entities", "item:P1", "{\"id\":\"P1\"}")],
            )?;
            assert_eq!(n, 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            db.load_hana_baseline_master_snapshot("SBX-1", Some("master_entities"))
                .unwrap()
                .len(),
            1
        );

        // Write attachments, files, and vault_credentials.json, then backup & restore.
        let tdir = registry.tenant_dir("farm_v2").unwrap();
        std::fs::create_dir_all(tdir.join("attachments/receipts")).unwrap();
        std::fs::write(tdir.join("attachments/receipts/scale_ticket.pdf"), b"%PDF-1.4-ticket").unwrap();
        std::fs::create_dir_all(tdir.join("files/sha256")).unwrap();
        let long_cad_rel = "files/sha256/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef_impeller_housing_rev_b.step";
        std::fs::write(tdir.join(long_cad_rel), b"ISO-10303-21;STEP-DATA").unwrap();
        std::fs::write(tdir.join("vault_credentials.json"), b"{\"stripe\":\"enc\"}").unwrap();

        let archive = dir.path().join("farm_v2_full.tar.gz");
        let report = registry.backup_tenant("farm_v2", &archive).expect("backup");
        assert!(report.manifest.files_sha256.contains_key("attachments/receipts/scale_ticket.pdf"));
        assert!(report.manifest.files_sha256.contains_key(long_cad_rel));
        assert!(report.manifest.files_sha256.contains_key("vault_credentials.json"));

        let (_restored_db, _restored_manifest) = registry
            .restore_tenant_backup("farm_v2_restored", &archive)
            .expect("restore");
        let rdir = registry.tenant_dir("farm_v2_restored").unwrap();
        assert_eq!(
            std::fs::read(rdir.join("attachments/receipts/scale_ticket.pdf")).unwrap(),
            b"%PDF-1.4-ticket"
        );
        assert_eq!(
            std::fs::read(rdir.join(long_cad_rel)).unwrap(),
            b"ISO-10303-21;STEP-DATA"
        );
        assert_eq!(
            std::fs::read(rdir.join("vault_credentials.json")).unwrap(),
            b"{\"stripe\":\"enc\"}"
        );
    }

    #[test]
    fn migration_v3_eco_workflows_cad_fit_balloons_and_file_pdm_crud() {
        let db = TenantDb::open_in_memory().expect("open in-memory db");
        assert_eq!(db.health_stats().unwrap().schema_version, LATEST_SCHEMA_VERSION);
        let co = CompanyCode::new("US01");
        let now = Utc::now().to_rfc3339();

        // 1. ECO Workflows
        let wf = EcoWorkflowRow {
            workflow_id: "WF-STD".into(),
            company: co.clone(),
            name: "Standard Production ECO".into(),
            lane: "standard".into(),
            stages_json: r#"[{"id":"eng","name":"Engineering","role":"engineer"}]"#.into(),
            required_checklist_json: r#"["3D fit check","Drawing updated"]"#.into(),
            required_artifacts_json: r#"["step","drawing_pdf"]"#.into(),
            block_self_approval: true,
            is_default: true,
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        db.upsert_eco_workflow(&wf).unwrap();
        assert_eq!(db.list_eco_workflows(&co, Some("standard")).unwrap().len(), 1);
        assert_eq!(db.get_eco_workflow("WF-STD").unwrap().unwrap().name, "Standard Production ECO");

        // 2. ECO Signoffs, Checklists, Comments
        db.insert_eco_signoff(&EcoSignoffRow {
            id: "SOFF-1".into(),
            eco_id: "ECO-100".into(),
            company: co.clone(),
            stage_id: "eng".into(),
            stage_name: "Engineering".into(),
            role: "engineer".into(),
            actor_id: "u-eng".into(),
            actor_name: "Kelly Engineer".into(),
            decision: "approved".into(),
            comment: Some("Tolerance stack verified".into()),
            created_at: now.clone(),
        })
        .unwrap();
        assert_eq!(db.list_eco_signoffs(&co, "ECO-100").unwrap().len(), 1);

        db.upsert_eco_checklist_item(&EcoChecklistItemRow {
            id: "CHK-1".into(),
            eco_id: "ECO-100".into(),
            company: co.clone(),
            label: "Run 3D fit clearance check".into(),
            required: true,
            completed: true,
            completed_by: Some("u-eng".into()),
            completed_at: Some(now.clone()),
            linked_rule_id: Some("FIT-1".into()),
        })
        .unwrap();
        assert_eq!(db.list_eco_checklist_items(&co, "ECO-100").unwrap().len(), 1);

        db.insert_eco_comment(&EcoCommentRow {
            id: "CMT-1".into(),
            eco_id: "ECO-100".into(),
            company: co.clone(),
            author_id: "u-eng".into(),
            author_name: "Kelly Engineer".into(),
            body: "Ready for manufacturing review @austin".into(),
            mentions_json: r#"["austin"]"#.into(),
            created_at: now.clone(),
        })
        .unwrap();
        assert_eq!(db.list_eco_comments(&co, "ECO-100").unwrap().len(), 1);

        // 3. CAD Fit Rules & Runs
        db.upsert_cad_fit_rule(&CadFitRuleRow {
            rule_id: "FIT-1".into(),
            company: co.clone(),
            part_id: "P-100".into(),
            name: "Housing-to-Shaft Clearance".into(),
            solid_a: "housing".into(),
            solid_b: "shaft".into(),
            min_clearance_mm: 0.25,
            max_clearance_mm: Some(1.0),
            gate_eco: true,
            created_at: now.clone(),
        })
        .unwrap();
        assert_eq!(db.list_cad_fit_rules(&co, Some("P-100")).unwrap().len(), 1);

        db.insert_cad_fit_run(&CadFitRunRow {
            run_id: "RUN-1".into(),
            company: co.clone(),
            file_id: "FILE-2".into(),
            part_id: Some("P-100".into()),
            verdict: "pass".into(),
            results_json: r#"[{"rule_id":"FIT-1","min_gap_mm":0.42,"pass":true}]"#.into(),
            created_at: now.clone(),
            actor_id: "u-eng".into(),
        })
        .unwrap();
        assert_eq!(db.list_cad_fit_runs(&co, Some("P-100"), Some("FILE-2")).unwrap().len(), 1);

        // 4. Drawing Balloons
        db.upsert_drawing_balloon(&DrawingBalloonRow {
            id: "BAL-1".into(),
            file_id: "FILE-2".into(),
            company: co.clone(),
            plan_id: Some("PLAN-1".into()),
            characteristic_id: Some("CHAR-1".into()),
            balloon_no: 1,
            page: 1,
            x_pct: 42.5,
            y_pct: 61.0,
            label: "Ø12.00 ±0.05".into(),
            created_at: now.clone(),
        })
        .unwrap();
        assert_eq!(db.list_drawing_balloons(&co, "FILE-2").unwrap().len(), 1);
        assert!(db.delete_drawing_balloon("BAL-1").unwrap());
        assert!(db.list_drawing_balloons(&co, "FILE-2").unwrap().is_empty());

        // 5. File PDM fields, revision history, and entity queries
        db.insert_tenant_file(&TenantFileRow {
            file_id: "FILE-1".into(),
            company: co.clone(),
            filename: "housing_rev_a.step".into(),
            mime_type: "model/step".into(),
            sha256: "aaa111".into(),
            size_bytes: 100,
            storage_rel_path: "files/aaa111".into(),
            linked_entity_kind: Some("item".into()),
            linked_entity_id: Some("P-100".into()),
            uploaded_by: "u-eng".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            doc_number: Some("DWG-100".into()),
            revision: Some("A".into()),
            pdm_state: "released".into(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: None,
            eco_id: None,
        })
        .unwrap();
        db.insert_tenant_file(&TenantFileRow {
            file_id: "FILE-2".into(),
            company: co.clone(),
            filename: "housing_rev_b.step".into(),
            mime_type: "model/step".into(),
            sha256: "bbb222".into(),
            size_bytes: 110,
            storage_rel_path: "files/bbb222".into(),
            linked_entity_kind: Some("item".into()),
            linked_entity_id: Some("P-100".into()),
            uploaded_by: "u-eng".into(),
            created_at: "2026-01-02T00:00:00Z".into(),
            doc_number: Some("DWG-100".into()),
            revision: Some("B".into()),
            pdm_state: "in_work".into(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: Some("FILE-1".into()),
            eco_id: Some("ECO-100".into()),
        })
        .unwrap();

        let updated = db
            .update_file_pdm_fields(
                "FILE-2",
                &FilePdmFieldsUpdate {
                    pdm_state: Some("in_review".into()),
                    checked_out_by: Some(Some("u-eng".into())),
                    checked_out_at: Some(Some(now.clone())),
                    ..Default::default()
                },
            )
            .unwrap()
            .expect("updated file");
        assert_eq!(updated.pdm_state, "in_review");
        assert_eq!(updated.checked_out_by.as_deref(), Some("u-eng"));

        let hist = db.list_file_history(&co, "FILE-2").unwrap();
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0].file_id, "FILE-2");
        assert_eq!(hist[1].file_id, "FILE-1");

        let linked = db.list_files_for_entity(&co, Some("item"), "P-100").unwrap();
        assert_eq!(linked.len(), 2);

        assert!(db.delete_cad_fit_rule("FIT-1").unwrap());
        assert!(db.delete_eco_workflow("WF-STD").unwrap());
    }

    #[test]
    fn event_hash_chain_detects_open_period_tampering_and_blocks_bad_restore() {
        let dir = tempfile::tempdir().unwrap();
        let reg = TenantRegistry::open(dir.path()).unwrap();
        let db = reg.create_tenant("shop", None).unwrap();

        let co = CompanyCode::new("SHOP");
        let ev1 = EventEnvelope::new(
            co.clone(),
            None,
            "owner",
            "test",
            "note",
            "N-1",
            "note.created",
            json!({ "text": "original" }),
        );
        let ev2 = EventEnvelope::new(
            co,
            None,
            "owner",
            "test",
            "note",
            "N-2",
            "note.created",
            json!({ "text": "second" }),
        );
        db.append(&[ev1, ev2]).unwrap();

        let clean = db.verify_event_hash_chain().unwrap();
        assert_eq!(clean.verified_events, 2);
        assert!(clean.issues.is_empty(), "{clean:?}");
        assert_ne!(clean.head_hash, GENESIS_EVENT_HASH);

        let clean_backup = dir.path().join("clean.tar.gz");
        reg.backup_tenant("shop", &clean_backup).unwrap();

        db.with_writer_tx(|tx| {
            tx.execute(
                "UPDATE events SET payload_json = '{\"text\":\"tampered\"}' WHERE seq = 1",
                [],
            )?;
            Ok(())
        })
        .unwrap();

        let broken = db.verify_event_hash_chain().unwrap();
        assert!(!broken.issues.is_empty());
        assert!(broken.issues[0].contains("seq #1"));

        let bad_backup = dir.path().join("bad.tar.gz");
        reg.backup_tenant("shop", &bad_backup).unwrap();
        let bad_bytes = std::fs::read(&bad_backup).unwrap();

        let clean_bytes = std::fs::read(&clean_backup).unwrap();
        reg.restore_tenant_in_place("shop", &clean_bytes).unwrap();
        let err = reg.restore_tenant_in_place("shop", &bad_bytes).unwrap_err();
        assert!(
            err.to_string().contains("hash chain"),
            "expected hash chain rejection, got: {err}"
        );

        let after = reg
            .open_tenant("shop")
            .unwrap()
            .verify_event_hash_chain()
            .unwrap();
        assert!(after.issues.is_empty());
        assert_eq!(after.head_hash, clean.head_hash);
    }

    #[test]
    fn backup_manifest_requires_sqlite_and_complete_checksums() {
        let dir = tempfile::tempdir().unwrap();
        let reg = TenantRegistry::open(dir.path()).unwrap();
        let db = reg.create_tenant("shop", None).unwrap();
        let co = CompanyCode::new("SHOP");
        db.append(&[EventEnvelope::new(
            co,
            None,
            "owner",
            "test",
            "note",
            "N-1",
            "note.created",
            json!({ "text": "hello" }),
        )])
        .unwrap();
        let clean_backup = dir.path().join("clean.tar.gz");
        reg.backup_tenant("shop", &clean_backup).unwrap();
        let clean_bytes = std::fs::read(&clean_backup).unwrap();

        // Helper to rewrite manifest.json inside a tar.gz backup archive.
        let rewrite_manifest =
            |archive_bytes: &[u8], mutate: &dyn Fn(&mut TenantBackupManifest)| -> Vec<u8> {
                let mut entries = registry::decode_tar_gz(archive_bytes).unwrap();
                let mut manifest: TenantBackupManifest =
                    serde_json::from_slice(entries.get("manifest.json").unwrap()).unwrap();
                mutate(&mut manifest);
                entries.insert(
                    "manifest.json".to_string(),
                    serde_json::to_vec_pretty(&manifest).unwrap(),
                );
                let refs: Vec<(&str, &[u8])> = entries
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_slice()))
                    .collect();
                registry::encode_tar_gz(&refs).unwrap()
            };

        // 1. Empty files_sha256 map must fail closed on both extract/verify and restore.
        let empty_archive = rewrite_manifest(&clean_bytes, &|m| m.files_sha256.clear());
        assert!(
            extract_verified_backup_sqlite(&empty_archive).is_err(),
            "empty files_sha256 must be rejected"
        );
        assert!(
            reg.restore_tenant_in_place("shop", &empty_archive).is_err(),
            "restore with empty files_sha256 must fail closed"
        );

        // 2. Partial files_sha256 omitting workspace.sqlite fails closed on verify, in-place, and fresh restore.
        let partial_archive = rewrite_manifest(&clean_bytes, &|m| {
            m.files_sha256.remove(TENANT_DB_FILENAME);
        });
        assert!(
            extract_verified_backup_sqlite(&partial_archive).is_err(),
            "manifest missing workspace.sqlite must be rejected"
        );
        assert!(
            reg.restore_tenant_in_place("shop", &partial_archive).is_err(),
            "restore missing workspace.sqlite checksum must fail closed"
        );
        let partial_path = dir.path().join("partial.tar.gz");
        std::fs::write(&partial_path, &partial_archive).unwrap();
        assert!(
            reg.restore_tenant_backup("fresh-partial", &partial_path).is_err(),
            "fresh restore missing workspace.sqlite checksum must fail closed"
        );
    }
}
