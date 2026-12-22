mod decisions;
mod software;

use std::path::Path;
use std::sync::Arc;

use bomcad_books::{
    ActionSignOff, CreateInvoiceRequest, ImportStatementRequest, InvoiceLineInput,
    OpeningBalanceLine, OpeningBalanceRequest, RawStatementLine, RecordRouteVisitRequest,
    RouteCadence, RouteLineItem, ServiceProperty, StatementFormat, StatementSignConvention,
    UpsertRecurringRouteRequest, UpsertServiceCustomerRequest, VisitStatus,
    create_customer_invoice, import_statement, record_opening_balances, record_route_visit,
    upsert_recurring_route, upsert_service_customer,
};
use bomcad_erp_core::{AccountCode, Actor, CompanyCode, CustomerId, Unit};
use bomcad_master::{
    MasterStore, PostalAddress, RecurringCadence, RecurringScheduleKind, RecurringScheduleRecord,
    ServiceItemRecord, ServiceRateKind,
};
use bomcad_platform_db::TenantDb;
use chrono::{Datelike, Duration as ChronoDuration, NaiveDate};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::SampleResult;
use crate::helpers::{SeededTenantFile, dec, open_books_workspace, recent_ytd_date};

pub(crate) fn seed_local_service_workspace(
    tenant_dir: &Path,
    db: &Arc<TenantDb>,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> SampleResult<(Value, Vec<SeededTenantFile>)> {
    let open_date = recent_ytd_date(today, 14);
    let ytd_start = NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today);

    let service_items = vec![
        ServiceItemRecord {
            id: "SVC-MOW-RES".to_string(),
            company: company.clone(),
            code: "SVC-MOW-RES".to_string(),
            name: "Residential Weekly Mow & Edge".to_string(),
            description: "Turf cut, string trim, concrete edge, and hardscape blow-off".to_string(),
            rate_kind: ServiceRateKind::Flat,
            rate: dec("75.00"),
            unit: Unit::Ea,
            default_crew_duration_minutes: Some(35),
            taxable_by_default: false,
            service_tax_category: None,
            revenue_account: Some(AccountCode::new("4010")),
        },
        ServiceItemRecord {
            id: "SVC-COM-GROUNDS".to_string(),
            company: company.clone(),
            code: "SVC-COM-GROUNDS".to_string(),
            name: "Commercial Grounds Maintenance".to_string(),
            description: "Full commercial turf mowing, shrub policing, and bed cleanup".to_string(),
            rate_kind: ServiceRateKind::Flat,
            rate: dec("220.00"),
            unit: Unit::Ea,
            default_crew_duration_minutes: Some(90),
            taxable_by_default: false,
            service_tax_category: None,
            revenue_account: Some(AccountCode::new("4020")),
        },
    ];
    db.with_writer_tx(|tx| {
        for svc in &service_items {
            MasterStore::create(tx, svc)?;
        }
        Ok(())
    })?;

    let ws = open_books_workspace(tenant_dir, db, company)?;
    let sign_off = ActionSignOff::owner_confirmed(&actor.id);

    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "SE-OPEN-01".to_string(),
            date: open_date,
            memo: "Opening business checking, mower fleet, credit card & equipment loan"
                .to_string(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".to_string(),
                    amount: dec("26400.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1500".to_string(),
                    amount: dec("48500.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2050".to_string(),
                    amount: dec("1850.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2500".to_string(),
                    amount: dec("18000.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "3000".to_string(),
                    amount: dec("55050.00"),
                    side: Some("credit".to_string()),
                },
            ],
            sign_off: sign_off.clone(),
        },
    )?;

    struct RouteSeed {
        customer_id: &'static str,
        customer_name: &'static str,
        email: &'static str,
        phone: &'static str,
        property_id: &'static str,
        property_label: &'static str,
        street: &'static str,
        gate_code: Option<&'static str>,
        dog_warning: bool,
        route_id: &'static str,
        route_name: &'static str,
        cadence: RouteCadence,
        master_cadence: RecurringCadence,
        price: &'static str,
        revenue_account: &'static str,
        visit_id: &'static str,
        visit_days_ago: i64,
        duration_min: u32,
        mileage: &'static str,
    }

    let routes = [
        RouteSeed {
            customer_id: "CUST-HENDERSON",
            customer_name: "Marcus & Elena Henderson",
            email: "henderson.home@example.com",
            phone: "608-555-0114",
            property_id: "PROP-HEND-1",
            property_label: "418 Maple Creek Dr",
            street: "418 Maple Creek Dr",
            gate_code: Some("#4821"),
            dog_warning: true,
            route_id: "RT-HEND-WK",
            route_name: "Weekly Residential Mow & Edge",
            cadence: RouteCadence::Weekly,
            master_cadence: RecurringCadence::Weekly,
            price: "75.00",
            revenue_account: "4010",
            visit_id: "VIS-SE-01",
            visit_days_ago: 4,
            duration_min: 32,
            mileage: "6.4",
        },
        RouteSeed {
            customer_id: "CUST-OAKRIDGE",
            customer_name: "Oakridge Dental Plaza",
            email: "facilities@oakridgedental.example",
            phone: "608-555-0142",
            property_id: "PROP-OAK-1",
            property_label: "1250 Commerce Pkwy",
            street: "1250 Commerce Pkwy",
            gate_code: None,
            dog_warning: false,
            route_id: "RT-OAK-WK",
            route_name: "Weekly Commercial Grounds Maintenance",
            cadence: RouteCadence::Weekly,
            master_cadence: RecurringCadence::Weekly,
            price: "220.00",
            revenue_account: "4020",
            visit_id: "VIS-SE-02",
            visit_days_ago: 3,
            duration_min: 85,
            mileage: "9.2",
        },
        RouteSeed {
            customer_id: "CUST-PATEL",
            customer_name: "Priya Patel Residence",
            email: "priya.patel@example.com",
            phone: "608-555-0169",
            property_id: "PROP-PAT-1",
            property_label: "882 Birchwood Ln",
            street: "882 Birchwood Ln",
            gate_code: None,
            dog_warning: false,
            route_id: "RT-PAT-BIWK",
            route_name: "Biweekly Lawn & Bed Care",
            cadence: RouteCadence::Biweekly,
            master_cadence: RecurringCadence::Biweekly,
            price: "85.00",
            revenue_account: "4010",
            visit_id: "VIS-SE-03",
            visit_days_ago: 2,
            duration_min: 38,
            mileage: "5.1",
        },
        RouteSeed {
            customer_id: "CUST-RIVERVIEW",
            customer_name: "Riverview HOA Commons",
            email: "board@riverviewhoa.example",
            phone: "608-555-0197",
            property_id: "PROP-RIV-1",
            property_label: "200 Riverwalk Blvd",
            street: "200 Riverwalk Blvd",
            gate_code: Some("KEYBOX-12"),
            dog_warning: false,
            route_id: "RT-RIV-WK",
            route_name: "Weekly HOA Turf & Trim",
            cadence: RouteCadence::Weekly,
            master_cadence: RecurringCadence::Weekly,
            price: "340.00",
            revenue_account: "4010",
            visit_id: "VIS-SE-04",
            visit_days_ago: 1,
            duration_min: 110,
            mileage: "11.8",
        },
    ];

    for r in &routes {
        upsert_service_customer(
            &ws,
            UpsertServiceCustomerRequest {
                customer_id: r.customer_id.to_string(),
                name: r.customer_name.to_string(),
                email: Some(r.email.to_string()),
                phone: Some(r.phone.to_string()),
                sms_opt_in: true,
                payment_terms_days: 15,
                tax_exempt: false,
                exemption_cert_no: None,
                default_revenue_account: r.revenue_account.to_string(),
                default_tax_zone: None,
                billing_address: Some(PostalAddress {
                    street: r.street.to_string(),
                    street2: None,
                    city: "Madison".to_string(),
                    state: "WI".to_string(),
                    postal_code: "53711".to_string(),
                    country_iso2: "US".to_string(),
                }),
                properties: vec![ServiceProperty {
                    property_id: r.property_id.to_string(),
                    label: r.property_label.to_string(),
                    street: r.street.to_string(),
                    city: "Madison".to_string(),
                    state: "WI".to_string(),
                    postal_code: "53711".to_string(),
                    lot_sqft: Some(dec("12500")),
                    gate_code: r.gate_code.map(ToOwned::to_owned),
                    dog_warning: r.dog_warning,
                    mowing_height_in: Some(dec("3.25")),
                    tax_zone: None,
                    notes: None,
                }],
                active: true,
                sign_off: sign_off.clone(),
            },
        )?;

        upsert_recurring_route(
            &ws,
            UpsertRecurringRouteRequest {
                route_id: r.route_id.to_string(),
                name: r.route_name.to_string(),
                customer_id: r.customer_id.to_string(),
                property_id: r.property_id.to_string(),
                cadence: r.cadence,
                day_of_week: 5,
                start_date: ytd_start,
                next_due_date: Some(today + ChronoDuration::days(3)),
                end_date: None,
                price: dec(r.price),
                taxable: false,
                revenue_account: Some(r.revenue_account.to_string()),
                line_items: vec![RouteLineItem {
                    description: r.route_name.to_string(),
                    quantity: Decimal::ONE,
                    unit_price: dec(r.price),
                    taxable: false,
                    revenue_account: Some(r.revenue_account.to_string()),
                }],
                assigned_crew_id: Some("CREW-NORTH".to_string()),
                active: true,
                sign_off: sign_off.clone(),
            },
        )?;

        record_route_visit(
            &ws,
            RecordRouteVisitRequest {
                visit_id: r.visit_id.to_string(),
                route_id: r.route_id.to_string(),
                visit_date: recent_ytd_date(today, r.visit_days_ago),
                status: VisitStatus::Completed,
                add_on_lines: Vec::new(),
                crew_id: Some("CREW-NORTH".to_string()),
                field_entry_id: None,
                crew_headcount: None,
                chemical_applications: Vec::new(),
                photos: Vec::new(),
                duration_minutes: Some(r.duration_min),
                mileage: Some(dec(r.mileage)),
                notes: Some("Completed cleanly — ready for Friday batch invoicing.".to_string()),
                sign_off: sign_off.clone(),
            },
        )?;
    }

    db.with_writer_tx(|tx| {
        for r in &routes {
            MasterStore::create(
                tx,
                &RecurringScheduleRecord {
                    id: r.route_id.to_string(),
                    company: company.clone(),
                    schedule_kind: RecurringScheduleKind::ServiceJob,
                    name: r.route_name.to_string(),
                    customer_id: Some(CustomerId::new(r.customer_id)),
                    property_id: Some(r.property_id.to_string()),
                    vendor_id: None,
                    cadence: r.master_cadence,
                    day_of_week_or_month: 5,
                    next_run_date: today + ChronoDuration::days(3),
                    end_date: None,
                    auto_send: false,
                    auto_charge: false,
                    template_json: json!({
                        "price": r.price,
                        "revenue_account": r.revenue_account,
                        "assigned_crew_id": "CREW-NORTH",
                    }),
                    active: true,
                },
            )?;
        }
        Ok(())
    })?;

    seed_jobs(&ws, db, actor, today)?;
    software::seed(db, company, actor, today)?;
    decisions::seed(db, company, actor)?;

    create_customer_invoice(
        &ws,
        CreateInvoiceRequest {
            invoice_id: "INV-SE-1001".to_string(),
            date: recent_ytd_date(today, 3),
            due_date: Some(today + ChronoDuration::days(12)),
            customer_id: "CUST-OAKRIDGE".to_string(),
            customer_name: "Oakridge Dental Plaza".to_string(),
            estimate_id: None,
            revenue_account: Some("4040".to_string()),
            lines: vec![InvoiceLineInput {
                part_id: "SVC-MULCH".to_string(),
                description: "Spring Hardwood Mulch Refresh & Bed Edging (8 cu yd)".to_string(),
                quantity: dec("1"),
                unit_price: dec("680.00"),
                is_service: true,
                ..Default::default()
            }],
            tax_amount: Some(Decimal::ZERO),
            tax_note: "Commercial landscaping services".to_string(),
            sign_off: sign_off.clone(),
            ..Default::default()
        },
    )?;

    import_statement(
        &ws,
        ImportStatementRequest {
            account_code: "2050".to_string(),
            format: StatementFormat::JsonLines,
            source_label: "business-card-recent.json".to_string(),
            sign_convention: Some(StatementSignConvention::CreditCard),
            statement_id: Some("STMT-SE-CC-01".to_string()),
            period_start: Some(recent_ytd_date(today, 7)),
            period_end: Some(today),
            opening_balance: Some(dec("1850.00")),
            closing_balance: Some(dec("2064.35")),
            raw_content: None,
            lines: vec![
                RawStatementLine {
                    date: recent_ytd_date(today, 4),
                    external_id: Some("SE-CC-01".to_string()),
                    description: "KWIK TRIP #612 CREW TRUCK FUEL".to_string(),
                    amount: dec("128.45"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                },
                RawStatementLine {
                    date: recent_ytd_date(today, 2),
                    external_id: Some("SE-CC-02".to_string()),
                    description: "MIDWEST TURF SUPPLY TRIMMER LINE & BLADES".to_string(),
                    amount: dec("85.90"),
                    pending: false,
                    replaces_pending_id: None,
                    removed: false,
                    check_number: None,
                },
            ],
            sign_off,
        },
    )?;

    Ok((
        json!({
            "route_customers": routes.len() + 1,
            "scheduled_visits": 25,
            "recurring_routes": routes.len(),
            "completed_unbilled_visits": routes.len(),
            "open_invoices": 1,
            "card_transactions_imported": 2,
        }),
        Vec::new(),
    ))
}

fn seed_jobs(
    ws: &bomcad_books::BooksWorkspace,
    db: &TenantDb,
    actor: &Actor,
    today: NaiveDate,
) -> SampleResult<()> {
    use bomcad_books::{JobSource, ScheduleVisit, VisitSeries, schedule_visit};
    use bomcad_issues::{AddCommentRequest, IssueEngine, Resolution, TransitionIssueRequest};

    #[derive(serde::Deserialize)]
    struct ServiceBoard {
        project: Project,
        visit: Visit,
        blocker: Blocker,
        issues: Vec<BoardItem>,
    }
    #[derive(serde::Deserialize)]
    struct Project {
        key: String,
        name: String,
        description: String,
    }
    #[derive(serde::Deserialize)]
    struct Visit {
        name: String,
        customer: String,
        price: Decimal,
        location: String,
        crew: String,
        start_time: chrono::NaiveTime,
    }
    #[derive(serde::Deserialize)]
    struct Blocker {
        title: String,
        description: String,
        contact: String,
        reply: String,
    }
    #[derive(serde::Deserialize)]
    struct BoardItem {
        title: String,
        description: String,
        status: String,
    }

    let board: ServiceBoard = serde_json::from_str(include_str!("service_board.json"))
        .map_err(bomcad_erp_core::ErpError::from)?;
    let project = IssueEngine::create_project(db, actor, serde_json::from_value(json!({
        "key": board.project.key, "name": board.project.name, "description": board.project.description,
        "company": ws.company(), "workflow_preset": "service"
    })).map_err(bomcad_erp_core::ErpError::from)?)?;
    let schedule = |source, day, time, crew, repeat| {
        schedule_visit(
            ws,
            ScheduleVisit {
                source,
                sales_line: None,
                repeat,
                visit_date: day,
                start_time: time,
                crew_id: crew,
                project_key: Some(project.key.clone()),
                crew_instructions: None,
                notes: None,
                sign_off: ActionSignOff::owner_confirmed(&actor.id),
            },
        )
    };
    let visit = schedule(
        JobSource::Job {
            name: board.visit.name.clone(),
            price: board.visit.price,
            customer: Some(board.visit.customer),
            phone: None,
            payment_terms_days: 15,
            customer_id: None,
            property_id: None,
            taxable: false,
            location: Some(board.visit.location),
        },
        today,
        Some(board.visit.start_time),
        Some(board.visit.crew),
        None,
    )?;
    let issue = IssueEngine::create_issue(db, actor, serde_json::from_value(json!({
        "project_key": project.key, "title": board.blocker.title, "description": board.blocker.description,
        "priority": "high", "due_date": today,
        "initial_links": [{"kind":"domain_entity", "entity_kind":"service_visit", "entity_id":visit.visit_id, "label":board.visit.name}]
    })).map_err(bomcad_erp_core::ErpError::from)?)?;
    let contact = Actor {
        id: "willow-court-contact".into(),
        display_name: board.blocker.contact,
        roles: Vec::new(),
        allowed_companies: vec![ws.company().clone()],
        allowed_plants: Vec::new(),
    };
    IssueEngine::add_comment(
        db,
        &contact,
        &issue.issue.key,
        AddCommentRequest {
            body: board.blocker.reply,
            internal_only: false,
        },
    )?;
    for item in board.issues {
        let issue = IssueEngine::create_issue(
            db,
            actor,
            serde_json::from_value(json!({
                "project_key": project.key, "title": item.title, "description": item.description
            }))
            .map_err(bomcad_erp_core::ErpError::from)?,
        )?;
        IssueEngine::transition_issue(
            db,
            actor,
            &issue.issue.key,
            TransitionIssueRequest {
                budget_available_cents: None,
                fit_verification: None,
                expected_version: issue.issue.version,
                resolution: (item.status == "resolved").then_some(Resolution::Done),
                action: if item.status == "resolved" { "Resolve ticket" } else { "Start work" }.into(),
                comment: None,
            },
        )?;
    }
    for (index, id) in ["RT-HEND-WK", "RT-OAK-WK"].into_iter().enumerate() {
        schedule(
            JobSource::Route {
                route_id: id.to_owned(),
            },
            today + ChronoDuration::days(index as i64 + 1),
            chrono::NaiveTime::from_hms_opt(10 + index as u32, 30, 0),
            Some("North crew".to_string()),
            Some(VisitSeries {
                cadence: RouteCadence::Weekly,
                count: 12,
            }),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{resolve_sample_spec, seed_sample_workspace_db};
    use bomcad_books::{
        BatchInvoicingMode, BatchInvoicingRequest, CompleteVisit, complete_visit,
        list_customer_invoices, list_jobs, run_batch_invoicing,
    };
    use bomcad_issues::{IssueEngine, Resolution, TransitionIssueRequest};

    #[test]
    fn linked_job_waits_for_resolution_and_bills_the_reviewed_visit_once() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(tmp.path().join("workspace.sqlite")).unwrap());
        let spec = resolve_sample_spec("local_service").unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        seed_sample_workspace_db(
            spec,
            spec.default_slug,
            tmp.path(),
            &db,
            spec.default_legal_name,
            "owner",
            "Sam",
            Some(today),
        )
        .unwrap();
        let ws =
            open_books_workspace(tmp.path(), &db, &CompanyCode::new(spec.company_code)).unwrap();
        let job = list_jobs(&ws)
            .unwrap()
            .into_iter()
            .find(|j| !j.issues.is_empty())
            .unwrap();
        assert_eq!(job.visit.status, VisitStatus::Scheduled);
        let key = &job.issues[0].key;
        let id = &job.visit.visit_id;
        let invoice_count = || list_customer_invoices(&ws, today).unwrap().invoices.len();
        let before = invoice_count();
        let sign_off = ActionSignOff::owner_confirmed("owner");
        let actor = sign_off.require_confirmed(ws.company(), "resolve").unwrap();
        let transition = |status: &str| {
            let current = IssueEngine::get_issue(&db, &actor, key).unwrap();
            IssueEngine::transition_issue(
                &db,
                &actor,
                key,
                TransitionIssueRequest {
                    budget_available_cents: None,
                    fit_verification: None,
                    expected_version: current.issue.version,
                    action: match status {
                        "in_progress" => "Start work",
                        "resolved" => "Resolve ticket",
                        "open" => "Reopen",
                        _ => unreachable!(),
                    }.into(),
                    resolution: (status == "resolved").then_some(Resolution::Done),
                    comment: None,
                },
            )
            .unwrap()
        };
        let complete = || {
            complete_visit(
                &ws,
                CompleteVisit {
                    visit_id: id.clone(),
                    sign_off: sign_off.clone(),
                },
            )
        };
        assert!(complete().unwrap_err().to_string().contains(key));
        transition("in_progress");
        assert!(complete().is_err());
        transition("resolved");
        transition("open");
        assert!(complete().is_err());
        transition("resolved");
        assert_eq!(complete().unwrap().status, VisitStatus::Completed);
        assert_eq!(complete().unwrap().status, VisitStatus::Completed);
        let draft = list_jobs(&ws)
            .unwrap()
            .into_iter()
            .find(|j| j.visit.visit_id == *id)
            .unwrap();
        assert_eq!(draft.total, dec("185.00"));
        assert!(!draft.issues[0].open);
        assert!(draft.visit.billed_invoice_id.is_none());
        assert_eq!(invoice_count(), before);
        let request = BatchInvoicingRequest {
            batch_id: "POST-VISIT".to_string(),
            mode: BatchInvoicingMode::CompletedVisits,
            invoice_date: today,
            through_date: Some(today),
            filter_ids: vec![id.clone()],
            tax_zone_rates: Default::default(),
            invoice_prefix: None,
            sign_off,
        };
        let posted = run_batch_invoicing(&ws, request.clone()).unwrap();
        assert_eq!(posted.invoices.len(), 1);
        assert_eq!(posted.invoices[0].subtotal, draft.subtotal);
        assert_eq!(posted.invoices[0].tax_amount, draft.tax_amount);
        assert!(
            run_batch_invoicing(&ws, request.clone())
                .unwrap()
                .idempotent_replay
        );
        assert!(
            run_batch_invoicing(
                &ws,
                BatchInvoicingRequest {
                    batch_id: "BATCH".to_string(),
                    ..request
                }
            )
            .is_err()
        );
        assert_eq!(invoice_count(), before + 1);
    }
}
