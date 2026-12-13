use std::collections::BTreeMap;

use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use tempfile::TempDir;

use bomcad_compliance::{
    CsdCredentials, DeEuCompliancePack, MockPacTransport, MxCfdiPack,
};
use bomcad_configurator::geometry::{
    Axis, cylinder_solid, finalize_scene, hollow_cylinder_solid,
};
use bomcad_copilots::{
    ApprovalQueue, CopilotKind, CrossPlantStockOption, ExpediteOption, IncomingInvoicePayload,
    InvoiceMatchRequest, ProposalAction, ProposalRequest, ProposalSeverity, ProposalStatus,
    SapRepairCopilotReport, ShortageCopilotRequest, SubstituteCandidate, SubstituteFitSpec,
    apply_approved_repairs, run_invoice_match_copilot, run_sap_repair_copilot,
    run_shortage_copilot,
};
use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, CompliancePack, Currency, EInvoiceTransport, ErpError,
    ErpOrigin, EventFilter, EventStore, FxTable, InMemoryEventStore, InvoiceKind,
    JsonlSqliteStore, PartId, PartyTaxInfo, PlantId, Role, StorageLocation, TaxInvoice,
    TaxInvoiceLine, Unit, VendorId,
};
use bomcad_mrp::{
    BomEdge, DemandSource, IndependentDemand, LotSizingRule, MakeOrBuy, MrpInput, MrpPart,
    run_mrp,
};
use bomcad_procure::{
    GoodsReceiptLineInput, GoodsReceiptRequest, MatchTolerance, PoLine, PurchaseOrder,
};
use bomcad_sap_bridge::{
    AcdocaRow, B1Extract, Itt1Row, Jdt1Row, MaraRow, MarcRow, MardRow, Mb51Row, OcrdRow, OignRow,
    OitmRow, OittRow, OitwRow, OjdtRow, OporRow, OrdrRow, Por1Row, Rdr1Row, S4Extract,
    SapLandscapeSnapshot, StkoRow, StpoRow, VbakRow, VbapRow, federate_and_audit,
};
use bomcad_scene::Scene;
use bomcad_wire::{Edi810, EdiDc40, Invoic02Idoc, X12EnvelopeConfig};

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

fn agent_actor(company: &str) -> Actor {
    Actor {
        id: "copilot-agent-1".into(),
        display_name: "BOMCAD Autonomous Copilot".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![CompanyCode::new(company)],
        allowed_plants: vec![],
    }
}

fn global_agent_actor() -> Actor {
    Actor {
        id: "copilot-agent-global".into(),
        display_name: "BOMCAD Global Copilot".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![],
        allowed_plants: vec![],
    }
}

fn human_actor(id: &str, roles: Vec<Role>, companies: Vec<&str>) -> Actor {
    Actor {
        id: id.into(),
        display_name: id.into(),
        roles,
        allowed_companies: companies.into_iter().map(CompanyCode::new).collect(),
        allowed_plants: vec![],
    }
}

/// Builds a closed watertight 3D assembly: hollow motor housing sleeve (inner radius 60 mm,
/// outer radius 75 mm, length 140 mm along X) + candidate cylindrical motor (outer radius
/// `motor_radius_mm`, length 120 mm along X, concentric on X axis).
fn build_motor_housing_scene(motor_solid_name: &str, motor_radius_mm: f64) -> Scene {
    let housing = hollow_cylinder_solid(
        "MOTOR-HOUSING",
        [0.0, 0.0, 0.0],
        Axis::X,
        60.0,
        75.0,
        140.0,
        32,
        Some([0.45, 0.48, 0.52]),
    )
    .expect("valid hollow housing");
    let motor = cylinder_solid(
        motor_solid_name,
        [0.0, 0.0, 0.0],
        Axis::X,
        motor_radius_mm,
        120.0,
        32,
        Some([0.15, 0.45, 0.78]),
    )
    .expect("valid motor cylinder");
    finalize_scene(
        vec![housing, motor],
        serde_json::json!({
            "housing_inner_radius_mm": 60.0,
            "motor_radius_mm": motor_radius_mm,
        }),
    )
    .expect("valid finalized scene")
}

// ============================================================================
// TEST 1: Event-Sourced Approval Queue RBAC, Idempotency & JsonlSqliteStore Replay
// ============================================================================

#[test]
fn test_approval_queue_rbac_idempotency_and_jsonl_sqlite_replay() {
    let tmp = TempDir::new().expect("tempdir");
    let store = JsonlSqliteStore::open(tmp.path()).expect("open JsonlSqliteStore");

    let mut queue = ApprovalQueue::new();
    let agent = agent_actor("US01");
    let buyer_us = human_actor("alice-buyer", vec![Role::Buyer], vec!["US01"]);
    let buyer_de = human_actor("hans-buyer-de", vec![Role::Buyer], vec!["DE01"]);
    let sales_us = human_actor("sam-sales", vec![Role::SalesRep], vec!["US01"]);
    let admin = Actor::system_admin("root-admin");

    // 1. Role::Agent CAN propose and proposal ALWAYS starts in PendingApproval.
    let prop1 = queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-PO-001".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Expedite Motor PO".into(),
                summary: "Expedite 10 EA of VT-MOTOR-IEC100".into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Buyer, Role::Planner],
                evidence: serde_json::json!({"shortage_qty": "10", "recovery_days": 12}),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-EXP-001".into(),
                    vendor_id: VendorId::new("V-SIEMENS"),
                    part_id: PartId::new("VT-MOTOR-IEC100"),
                    description: "IEC100 Flameproof Gearmotor".into(),
                    quantity: dec("10"),
                    unit: Unit::Ea,
                    unit_price: dec("850.00"),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2026, 4, 20),
                    lead_days: 3,
                    expedite: true,
                },
            },
        )
        .expect("agent should be permitted to propose");
    assert_eq!(prop1.status, ProposalStatus::PendingApproval);
    assert_eq!(prop1.proposed_by_actor, "copilot-agent-1");

    // 2. Role::Agent MUST get ErpError::Unauthorized on approve, reject, AND execute!
    let err_agent_approve = queue
        .approve(&store, &prop1.id, &agent, Some("self-approve attempt".into()))
        .expect_err("Role::Agent must NEVER approve");
    assert!(
        matches!(err_agent_approve, ErpError::Unauthorized { .. }),
        "expected Unauthorized, got {err_agent_approve:?}"
    );

    let err_agent_reject = queue
        .reject(&store, &prop1.id, &agent, "self-reject attempt")
        .expect_err("Role::Agent must NEVER reject");
    assert!(matches!(err_agent_reject, ErpError::Unauthorized { .. }));

    let err_agent_exec_pending = queue
        .execute(&store, &prop1.id, &agent)
        .expect_err("Role::Agent must NEVER execute");
    assert!(matches!(
        err_agent_exec_pending,
        ErpError::Unauthorized { .. }
    ));

    // 3. Wrong human role (SalesRep) and wrong company scope (DE01 Buyer) get Unauthorized!
    let err_wrong_role = queue
        .approve(&store, &prop1.id, &sales_us, None)
        .expect_err("SalesRep lacks Buyer/Planner/Admin role");
    assert!(matches!(err_wrong_role, ErpError::Unauthorized { .. }));

    let err_wrong_company = queue
        .approve(&store, &prop1.id, &buyer_de, None)
        .expect_err("DE01 Buyer lacks US01 company scope");
    assert!(matches!(err_wrong_company, ErpError::Unauthorized { .. }));

    // 4. Executing BEFORE approval must fail even for an authorized human!
    let err_exec_unapproved = queue
        .execute(&store, &prop1.id, &buyer_us)
        .expect_err("cannot execute PendingApproval proposal");
    assert!(matches!(err_exec_unapproved, ErpError::Validation(_)));

    // 5. Authorized US01 Buyer approves!
    let approved = queue
        .approve(
            &store,
            &prop1.id,
            &buyer_us,
            Some("Approved expedited air freight to protect customer delivery".into()),
        )
        .expect("US01 Buyer approves proposal");
    assert_eq!(approved.status, ProposalStatus::Approved);
    assert_eq!(approved.decided_by.as_deref(), Some("alice-buyer"));

    // 6. Even AFTER human approval, Role::Agent STILL gets Unauthorized on execute!
    let err_agent_exec_approved = queue
        .execute(&store, &prop1.id, &agent)
        .expect_err("Role::Agent must NEVER execute even an approved proposal");
    assert!(matches!(
        err_agent_exec_approved,
        ErpError::Unauthorized { .. }
    ));

    // 7. Authorized US01 Buyer executes cleanly (and drafts real PO-EXP-001 in store)!
    let executed = queue
        .execute(&store, &prop1.id, &buyer_us)
        .expect("US01 Buyer executes approved proposal");
    assert_eq!(executed.status, ProposalStatus::Executed);
    assert_eq!(executed.executed_by.as_deref(), Some("alice-buyer"));
    assert!(executed.execution_result.is_some());

    // 8. Second execute attempt MUST fail cleanly with "proposal already executed" (no double-exec)!
    let err_double_exec = queue
        .execute(&store, &prop1.id, &admin)
        .expect_err("second execute must fail");
    match err_double_exec {
        ErpError::Validation(msg) => assert!(
            msg.contains("proposal already executed"),
            "unexpected message: {msg}"
        ),
        other => panic!("expected Validation('proposal already executed'), got {other:?}"),
    }

    // 9. Test rejection lifecycle on a second proposal!
    let prop2 = queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-PO-002".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Alternative Expedite PO".into(),
                summary: "Secondary expedite quote".into(),
                severity: ProposalSeverity::Warning,
                required_human_roles: vec![Role::Buyer],
                evidence: serde_json::json!({"note": "higher cost"}),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-EXP-002".into(),
                    vendor_id: VendorId::new("V-ALT"),
                    part_id: PartId::new("VT-MOTOR-IEC100"),
                    description: "Alternate vendor motor".into(),
                    quantity: dec("10"),
                    unit: Unit::Ea,
                    unit_price: dec("1100.00"),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2026, 4, 20),
                    lead_days: 5,
                    expedite: true,
                },
            },
        )
        .expect("propose second");
    let rejected = queue
        .reject(&store, &prop2.id, &buyer_us, "Too expensive; covered by PROP-PO-001")
        .expect("buyer rejects prop2");
    assert_eq!(rejected.status, ProposalStatus::Rejected);
    assert!(queue.execute(&store, &prop2.id, &admin).is_err());

    // 10. Full disk-backed JsonlSqliteStore reopen + deterministic ApprovalQueue::replay!
    drop(store);
    let reopened = JsonlSqliteStore::open(tmp.path()).expect("reopen JsonlSqliteStore");
    let mut replayed = ApprovalQueue::replay(&reopened).expect("replay approval queue");

    assert_eq!(replayed.list().len(), 2);
    let r1 = replayed.get("PROP-PO-001").expect("PROP-PO-001 replayed");
    assert_eq!(r1.status, ProposalStatus::Executed);
    assert_eq!(r1.decided_by.as_deref(), Some("alice-buyer"));
    assert_eq!(r1.executed_by.as_deref(), Some("alice-buyer"));
    assert_eq!(r1.execution_result, executed.execution_result);

    let r2 = replayed.get("PROP-PO-002").expect("PROP-PO-002 replayed");
    assert_eq!(r2.status, ProposalStatus::Rejected);
    assert_eq!(
        r2.decision_note.as_deref(),
        Some("Too expensive; covered by PROP-PO-001")
    );

    // Replayed queue STILL blocks double-execution cleanly!
    let err_replay_double = replayed
        .execute(&reopened, "PROP-PO-001", &admin)
        .expect_err("replayed queue must reject second execute");
    assert!(
        matches!(err_replay_double, ErpError::Validation(ref m) if m.contains("proposal already executed"))
    );

    // Verify exact event types persisted in store (including real po.drafted from execution!).
    let all_copilot_events = reopened
        .query(&EventFilter {
            aggregate_type: Some("copilot_proposal".into()),
            ..Default::default()
        })
        .expect("query copilot events");
    let types: Vec<&str> = all_copilot_events
        .iter()
        .map(|e| e.event_type.as_str())
        .collect();
    assert!(types.contains(&"copilot.proposed"));
    assert!(types.contains(&"copilot.approved"));
    assert!(types.contains(&"copilot.executed"));
    assert!(types.contains(&"copilot.rejected"));

    let po_events = reopened
        .query(&EventFilter {
            aggregate_type: Some("po".into()),
            aggregate_id: Some("PO-EXP-001".into()),
            ..Default::default()
        })
        .expect("query po events");
    assert_eq!(po_events.len(), 1, "PO-EXP-001 drafted exactly once");
    assert_eq!(po_events[0].event_type, "po.drafted");
}

// ============================================================================
// TEST 2: Shortage / Reschedule + Real 3D Substitute Fit Verification Copilot
// ============================================================================

#[test]
fn test_shortage_copilot_rejects_clashing_3d_substitute_and_recommends_verified_fit() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let engineer = human_actor("elena-eng", vec![Role::Engineer], vec!["US01"]);
    let planner = human_actor("paul-planner", vec![Role::Planner], vec!["US01", "DE01"]);
    let planner_us_only = human_actor("us-only-planner", vec![Role::Planner], vec!["US01"]);

    // Baseline MRP: VT-MCR-600 end assembly (2d make) needs 1x VT-MOTOR-STD (20d buy lead!).
    // Planning date = 2026-04-01; SO-9001 due 2026-04-15 (10 working days away) -> VT-MOTOR-STD
    // has a severe past-due / shortage exception!
    let planning_date = d(2026, 4, 1);
    let due_date = d(2026, 4, 15);
    let mrp_input = MrpInput {
        planning_date,
        calendar: BusinessCalendar::standard_mon_fri("US-STD"),
        parts: vec![
            MrpPart {
                part_id: PartId::new("VT-MCR-600"),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("250.00"),
            },
            MrpPart {
                part_id: PartId::new("VT-MOTOR-STD"),
                plant: PlantId::new("US-01"),
                lead_days: 20,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("800.00"),
            },
        ],
        bom_edges: vec![BomEdge::new("VT-MCR-600", "VT-MOTOR-STD", Decimal::ONE)],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-9001".into(),
            part_id: PartId::new("VT-MCR-600"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date,
            qty: dec("5"),
        }],
    };

    let baseline_mrp = run_mrp(&mrp_input).expect("run baseline mrp");
    assert!(
        !baseline_mrp.exceptions.is_empty(),
        "baseline MRP must show past-due/shortage on VT-MOTOR-STD"
    );

    // Candidate A: OVERSIZE motor (r = 64.0 mm inside r = 60.0 mm bore -> 4.0 mm radial CLASH!)
    // Cheaper ($720) and super fast (2d lead), tempting without 3D CAD verification!
    let clashing_scene = build_motor_housing_scene("VT-MOTOR-OVERSIZE", 64.0);
    let clashing_candidate = SubstituteCandidate {
        substitute_part_id: PartId::new("VT-MOTOR-OVERSIZE"),
        replaces_part_id: PartId::new("VT-MOTOR-STD"),
        parent_part_id: Some(PartId::new("VT-MCR-600")),
        description: "Oversize 128mm OD Alternate Motor (CLASHES HOUSING)".into(),
        vendor_id: VendorId::new("V-FAST-ALT"),
        unit: Unit::Ea,
        unit_cost: dec("720.00"),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lead_days: 2,
        initial_stock: Decimal::ZERO,
        assembly_scene: clashing_scene,
        fit_specs: vec![SubstituteFitSpec::clearance(
            "motor-housing-clearance",
            "Motor OD to Housing ID clearance",
            "VT-MOTOR-OVERSIZE",
            "MOTOR-HOUSING",
            2.0,
        )],
    };

    // Candidate B: COMPACT motor (r = 56.0 mm inside r = 60.0 mm bore -> ~4.0 mm clean clearance!)
    let fitting_scene = build_motor_housing_scene("VT-MOTOR-COMPACT", 56.0);
    let fitting_candidate = SubstituteCandidate {
        substitute_part_id: PartId::new("VT-MOTOR-COMPACT"),
        replaces_part_id: PartId::new("VT-MOTOR-STD"),
        parent_part_id: Some(PartId::new("VT-MCR-600")),
        description: "Compact 112mm OD IEC Alternate Motor (3D FIT VERIFIED)".into(),
        vendor_id: VendorId::new("V-PRECISION-EU"),
        unit: Unit::Ea,
        unit_cost: dec("860.00"),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lead_days: 4,
        initial_stock: Decimal::ZERO,
        assembly_scene: fitting_scene,
        fit_specs: vec![SubstituteFitSpec::clearance(
            "motor-housing-clearance",
            "Motor OD to Housing ID clearance",
            "VT-MOTOR-COMPACT",
            "MOTOR-HOUSING",
            2.0,
        )],
    };

    let req = ShortageCopilotRequest {
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        functional_currency: Currency::USD,
        mrp_input,
        baseline_mrp: Some(baseline_mrp),
        aps_config: None,
        cross_plant_options: vec![CrossPlantStockOption {
            from_company: CompanyCode::new("DE01"),
            from_plant: PlantId::new("DE-01"),
            from_storage_location: StorageLocation::new("FG01"),
            to_storage_location: StorageLocation::new("RAW1"),
            part_id: PartId::new("VT-MOTOR-STD"),
            available_qty: dec("12"),
            unit: Unit::Ea,
            transit_working_days: 3,
            transfer_cost_per_unit: dec("45.00"),
            currency: Currency::USD,
        }],
        expedite_options: vec![ExpediteOption {
            part_id: PartId::new("VT-MOTOR-STD"),
            vendor_id: VendorId::new("V-SIEMENS"),
            description: "Air-Expedited Standard Motor".into(),
            unit: Unit::Ea,
            expedited_lead_days: 5,
            expedited_unit_price: dec("940.00"),
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
        }],
        substitute_candidates: vec![clashing_candidate, fitting_candidate],
        fit_options: None,
    };

    let report =
        run_shortage_copilot(&req, &mut queue, &store, &agent).expect("run shortage copilot");

    // 1. Clashing 3D substitute MUST be automatically rejected with negative gap_mm & >0 interference!
    assert_eq!(report.rejected_substitutes.len(), 1);
    let rej = &report.rejected_substitutes[0];
    assert_eq!(rej.substitute_part_id, PartId::new("VT-MOTOR-OVERSIZE"));
    assert!(!rej.geometry_verified);
    assert!(
        rej.worst_gap_mm < 0.0,
        "clashing substitute must report negative gap_mm, got {}",
        rej.worst_gap_mm
    );
    assert!(
        rej.total_interference_mm3 > 1_000.0,
        "clashing substitute must report large positive interference_mm3, got {}",
        rej.total_interference_mm3
    );
    assert!(rej.rejection_reason.is_some());

    // 2. Geometrically verified substitute MUST pass with positive gap >= 2.0 mm, 0 interference,
    //    positive schedule recovery days, and real MrpDiff resolving the shortage!
    assert_eq!(report.verified_substitutes.len(), 1);
    let ver = &report.verified_substitutes[0];
    assert_eq!(ver.substitute_part_id, PartId::new("VT-MOTOR-COMPACT"));
    assert!(ver.geometry_verified);
    assert!(
        ver.worst_gap_mm >= 2.0,
        "verified substitute must have gap >= 2.0 mm, got {}",
        ver.worst_gap_mm
    );
    assert_eq!(ver.total_interference_mm3, 0.0);
    assert!(
        ver.delivery_recovery_days > 0,
        "verified substitute must recover delivery days, got {}",
        ver.delivery_recovery_days
    );
    let sub_diff = ver.mrp_diff.as_ref().expect("verified substitute has MrpDiff");
    assert!(
        !sub_diff.resolved_shortages.is_empty(),
        "substitute MrpDiff must resolve baseline shortage"
    );
    // 5 units * ($860 - $800) = +$300 cost delta
    assert_eq!(ver.cost_delta, dec("300.00"));

    // 3. Verify proposals enqueued: ApprovedSubstituteSwap (ONLY compact!), IntercompanySto, DraftPo!
    let mut saw_sub = false;
    let mut saw_sto = false;
    let mut saw_po = false;
    for p in &report.proposals {
        assert_eq!(p.status, ProposalStatus::PendingApproval);
        match &p.action_payload {
            ProposalAction::ApprovedSubstituteSwap {
                substitute_part_id,
                measured_min_gap_mm,
                measured_interference_mm3,
                delivery_recovery_days,
                draft_po,
                ..
            } => {
                assert_ne!(
                    substitute_part_id,
                    &PartId::new("VT-MOTOR-OVERSIZE"),
                    "clashing substitute must NEVER be proposed!"
                );
                assert_eq!(substitute_part_id, &PartId::new("VT-MOTOR-COMPACT"));
                assert!(*measured_min_gap_mm >= 2.0);
                assert_eq!(*measured_interference_mm3, 0.0);
                assert!(*delivery_recovery_days > 0);
                assert!(draft_po.is_some());
                // Evidence must document WHY the clashing substitute was disqualified!
                let rej_ev = &p.evidence["rejected_clashing_substitutes"];
                assert_eq!(rej_ev.as_array().map(Vec::len), Some(1));
                assert!(rej_ev[0]["worst_gap_mm"].as_f64().unwrap_or(0.0) < 0.0);
                saw_sub = true;
            }
            ProposalAction::IntercompanySto {
                from_plant,
                to_plant,
                quantity,
                ..
            } => {
                assert_eq!(from_plant, &PlantId::new("DE-01"));
                assert_eq!(to_plant, &PlantId::new("US-01"));
                assert_eq!(*quantity, dec("5"));
                assert!(p.evidence["delivery_recovery_days"].as_i64().unwrap_or(0) > 0);
                saw_sto = true;
            }
            ProposalAction::DraftPo {
                expedite, quantity, ..
            } => {
                assert!(*expedite);
                assert_eq!(*quantity, dec("5"));
                assert!(p.evidence["delivery_recovery_days"].as_i64().unwrap_or(0) > 0);
                saw_po = true;
            }
            other => panic!("unexpected shortage action: {other:?}"),
        }
    }
    assert!(saw_sub && saw_sto && saw_po);

    // 4. Engineer approves & executes the 3D-verified substitute swap; Planner approves & executes STO.
    let sub_prop_id = report
        .proposals
        .iter()
        .find(|p| matches!(p.action_payload, ProposalAction::ApprovedSubstituteSwap { .. }))
        .unwrap()
        .id
        .clone();
    assert!(queue.approve(&store, &sub_prop_id, &agent, None).is_err());
    queue
        .approve(&store, &sub_prop_id, &engineer, Some("3D fit verified".into()))
        .expect("engineer approves 3D substitute");
    let exec_sub = queue
        .execute(&store, &sub_prop_id, &engineer)
        .expect("engineer executes 3D substitute swap");
    assert_eq!(exec_sub.status, ProposalStatus::Executed);

    let sto_prop_id = report
        .proposals
        .iter()
        .find(|p| matches!(p.action_payload, ProposalAction::IntercompanySto { .. }))
        .unwrap()
        .id
        .clone();
    assert!(
        matches!(
            queue.approve(&store, &sto_prop_id, &planner_us_only, Some("No DE01 scope".into())),
            Err(ErpError::Unauthorized { .. })
        ),
        "US01-only planner must be denied approval of DE01 -> US01 IntercompanySto"
    );
    queue
        .approve(&store, &sto_prop_id, &planner, Some("Approve STO rescue".into()))
        .expect("planner with US01+DE01 scope approves STO");
    assert!(
        matches!(
            queue.execute(&store, &sto_prop_id, &planner_us_only),
            Err(ErpError::Unauthorized { .. })
        ),
        "US01-only planner must be denied execution of DE01 -> US01 IntercompanySto"
    );
    let exec_sto = queue
        .execute(&store, &sto_prop_id, &planner)
        .expect("planner with US01+DE01 scope executes STO");
    assert_eq!(exec_sto.status, ProposalStatus::Executed);
}

// ============================================================================
// TEST 3: Automated XML / EDI Invoice 3-Way Match Copilot
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn build_received_po(
    po_id: &str,
    company: &str,
    plant: &str,
    vendor_id: &str,
    currency: Currency,
    part_id: &str,
    qty: Decimal,
    unit_price: Decimal,
    store: &dyn EventStore,
) -> PurchaseOrder {
    let admin = Actor::system_admin("po-setup");
    let mut po = PurchaseOrder::draft(
        po_id,
        CompanyCode::new(company),
        PlantId::new(plant),
        VendorId::new(vendor_id),
        currency,
        currency,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new(part_id),
            description: format!("Industrial Component {part_id}"),
            ordered_qty: qty,
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price,
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 4, 10)),
        }],
        &admin,
        store,
        "test-setup",
    )
    .expect("draft PO");
    po.approve(&admin, store, "test-setup").expect("approve PO");
    po.receive_goods(
        GoodsReceiptRequest {
            gr_id: format!("GR-{po_id}"),
            receipt_date: d(2026, 4, 10),
            delivery_note: Some("DN-100".into()),
            fx_rate_to_functional: None,
            lines: vec![GoodsReceiptLineInput {
                po_line_no: 1,
                quantity_received: qty,
                lot_id: None,
                storage_location: Some("RAW1".into()),
            }],
        },
        &admin,
        store,
        "test-setup",
    )
    .expect("receive goods");
    po
}

fn sample_de_tax_invoice(
    invoice_id: &str,
    po_id: &str,
    part_id: &str,
    qty: Decimal,
    unit_price: Decimal,
) -> TaxInvoice {
    let line_total = (qty * unit_price).round_dp(2);
    let tax_amount = (line_total * dec("0.19")).round_dp(2);
    TaxInvoice {
        invoice_id: invoice_id.into(),
        company: CompanyCode::new("DE01"),
        series: "DE".into(),
        folio: invoice_id.into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 4, 12, 10, 0, 0).unwrap(),
        due_date: d(2026, 5, 12),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "Muenchen Antriebstechnik GmbH".into(),
            tax_id: "DE123456789".into(),
            country_iso2: "DE".into(),
            postal_code: "80331".into(),
            state: "BY".into(),
            city: "Muenchen".into(),
            street: "Industriestrasse 14".into(),
            tax_regime: None,
            email: Some("billing@antrieb-de.example".into()),
            electronic_address: Some("billing@antrieb-de.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "VoltTrack Motion GmbH".into(),
            tax_id: "DE987654321".into(),
            country_iso2: "DE".into(),
            postal_code: "70173".into(),
            state: "BW".into(),
            city: "Stuttgart".into(),
            street: "Koenigstrasse 20".into(),
            tax_regime: None,
            email: Some("ap@volttrack-de.example".into()),
            electronic_address: Some("ap@volttrack-de.example".into()),
            electronic_scheme: Some("EM".into()),
            exemption_certificate: None,
        },
        payment_terms: "Net 30 days".into(),
        payment_method: "SEPA".into(),
        payment_form: "58".into(),
        buyer_reference: Some(po_id.into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new(part_id),
            description: format!("Industrial Component {part_id}"),
            quantity: qty,
            unit: Unit::Ea,
            unit_price,
            line_total,
            commodity_code: None,
            tax_category: "S".into(),
            tax_rate: dec("0.19"),
            tax_amount,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: line_total,
        tax_total: tax_amount,
        withholding_total: Decimal::ZERO,
        grand_total: line_total + tax_amount,
        reference_po: Some(po_id.into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    }
}

#[test]
fn test_invoice_match_copilot_xrechnung_edi810_idoc_cfdi_and_exceptions() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let accountant = human_actor(
        "claire-acct",
        vec![Role::Accountant],
        vec!["DE01", "US01", "MX01"],
    );

    let tol = MatchTolerance::new(dec("0.00"), dec("0.05"), dec("250.00")).expect("tolerance");

    // ------------------------------------------------------------------------
    // Case A: Clean real XRechnung 3.0 UBL 2.1 XML -> xmllint XSD+Schematron PASS -> PostApInvoice!
    // ------------------------------------------------------------------------
    let po_de = build_received_po(
        "PO-DE-5001",
        "DE01",
        "DE-01",
        "V-ANTRIEB-DE",
        Currency::EUR,
        "VT-SLIPRING-8P",
        dec("10"),
        dec("420.00"),
        &store,
    );
    let de_pack = DeEuCompliancePack::default();
    let de_inv = sample_de_tax_invoice(
        "XR-2026-0001",
        "PO-DE-5001",
        "VT-SLIPRING-8P",
        dec("10"),
        dec("420.00"),
    );
    let xr_artifact = de_pack
        .generate_einvoice(&de_inv)
        .expect("generate real XRechnung UBL XML");
    assert!(
        xr_artifact.validation.as_ref().is_some_and(|v| v.valid),
        "generated XRechnung must pass xmllint"
    );

    let mut vendor_map = BTreeMap::new();
    vendor_map.insert("DE123456789".into(), VendorId::new("V-ANTRIEB-DE"));

    let xr_report = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::XRechnungUblXml(xr_artifact.content.clone()),
            purchase_orders: vec![po_de.clone()],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: vendor_map.clone(),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("run XRechnung match copilot");

    assert!(xr_report.validation.valid);
    assert!(xr_report.approved_for_posting_proposal);
    match &xr_report.proposal.action_payload {
        ProposalAction::PostApInvoice {
            invoice_id,
            po_id,
            total_invoice_amount,
            total_ppv,
            journal_entry_preview,
            ..
        } => {
            assert_eq!(invoice_id, "XR-2026-0001");
            assert_eq!(po_id, "PO-DE-5001");
            assert_eq!(total_invoice_amount.amount, dec("4200.00"));
            assert!(total_ppv.is_zero());
            journal_entry_preview
                .validate_balanced()
                .expect("AP journal preview must be balanced");
        }
        other => panic!("expected PostApInvoice for clean XRechnung, got {other:?}"),
    }

    // Human Accountant approves & executes AP posting proposal!
    queue
        .approve(&store, &xr_report.proposal.id, &accountant, Some("3-way clean".into()))
        .expect("accountant approves AP invoice");
    let xr_exec = queue
        .execute(&store, &xr_report.proposal.id, &accountant)
        .expect("accountant executes AP invoice");
    assert_eq!(xr_exec.status, ProposalStatus::Executed);

    // ------------------------------------------------------------------------
    // Case B: Schema-corrupted XRechnung XML -> xmllint FAILS -> BlockInvoiceException!
    // ------------------------------------------------------------------------
    let corrupted_xml = String::from_utf8(xr_artifact.content.clone())
        .unwrap()
        .replace("<cbc:DocumentCurrencyCode>EUR</cbc:DocumentCurrencyCode>", "<cbc:BadElement>BROKEN</cbc:BadElement>");
    let corrupt_report = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::XRechnungUblXml(corrupted_xml.into_bytes()),
            purchase_orders: vec![po_de.clone()],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: vendor_map,
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("corrupted XML handled cleanly");

    assert!(!corrupt_report.validation.valid);
    assert!(!corrupt_report.approved_for_posting_proposal);
    match &corrupt_report.proposal.action_payload {
        ProposalAction::BlockInvoiceException {
            schema_valid,
            schema_errors,
            remediation_guidance,
            ..
        } => {
            assert!(!schema_valid);
            assert!(
                !schema_errors.is_empty(),
                "must capture real xmllint XSD errors"
            );
            assert!(!remediation_guidance.is_empty());
        }
        other => panic!("expected BlockInvoiceException for corrupted XML, got {other:?}"),
    }

    // ------------------------------------------------------------------------
    // Case C: Real ANSI X12 810 Invoice within PPV tolerance -> PostApInvoice (with PPV line!)
    // ------------------------------------------------------------------------
    let po_us = build_received_po(
        "PO-US-7001",
        "US01",
        "US-01",
        "V-BEARINGS-US",
        Currency::USD,
        "VT-BEARING-6208",
        dec("20"),
        dec("50.00"),
        &store,
    );
    let mut us_inv_ppv = sample_de_tax_invoice(
        "EDI810-2026-01",
        "PO-US-7001",
        "VT-BEARING-6208",
        dec("20"),
        dec("51.00"), // +2% PPV ($20 total), within 5% / $250 tolerance!
    );
    us_inv_ppv.company = CompanyCode::new("US01");
    us_inv_ppv.currency = Currency::USD;
    us_inv_ppv.lines[0].tax_rate = Decimal::ZERO;
    us_inv_ppv.lines[0].tax_amount = Decimal::ZERO;
    us_inv_ppv.tax_total = Decimal::ZERO;
    us_inv_ppv.grand_total = us_inv_ppv.subtotal;

    let edi810_clean = Edi810::from_tax_invoice(&us_inv_ppv, None)
        .serialize(&X12EnvelopeConfig::default())
        .expect("serialize X12 810");

    let edi_ok_report = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            functional_currency: Currency::USD,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::EdiX12_810(edi810_clean),
            purchase_orders: vec![po_us.clone()],
            po_id_hint: None,
            vendor_id_override: Some(VendorId::new("V-BEARINGS-US")),
            vendor_tax_id_map: BTreeMap::from([(
                "DE123456789".into(),
                VendorId::new("V-BEARINGS-US"),
            )]),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("run EDI 810 match copilot");

    assert!(edi_ok_report.validation.valid);
    assert!(edi_ok_report.approved_for_posting_proposal);
    match &edi_ok_report.proposal.action_payload {
        ProposalAction::PostApInvoice {
            total_gr_ir_amount,
            total_invoice_amount,
            total_ppv,
            journal_entry_preview,
            ..
        } => {
            assert_eq!(total_gr_ir_amount.amount, dec("1000.00"));
            assert_eq!(total_invoice_amount.amount, dec("1020.00"));
            assert_eq!(total_ppv.amount, dec("20.00"));
            journal_entry_preview
                .validate_balanced()
                .expect("PPV journal preview balanced");
        }
        other => panic!("expected PostApInvoice for within-tolerance EDI 810, got {other:?}"),
    }

    // ------------------------------------------------------------------------
    // Case D: Overbilled EDI 810 (qty 25 > received 20 AND price $75 breaches 5%!) -> Blocked!
    // ------------------------------------------------------------------------
    let mut us_inv_over = us_inv_ppv.clone();
    us_inv_over.invoice_id = "EDI810-OVERBILL-99".into();
    us_inv_over.lines[0].quantity = dec("25");
    us_inv_over.lines[0].unit_price = dec("75.00");
    us_inv_over.lines[0].line_total = dec("1875.00");
    us_inv_over.subtotal = dec("1875.00");
    us_inv_over.grand_total = dec("1875.00");

    let edi810_over = Edi810::from_tax_invoice(&us_inv_over, None)
        .serialize(&X12EnvelopeConfig::default())
        .expect("serialize overbilled X12 810");

    let edi_block_report = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            functional_currency: Currency::USD,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::EdiX12_810(edi810_over),
            purchase_orders: vec![po_us.clone()],
            po_id_hint: None,
            vendor_id_override: Some(VendorId::new("V-BEARINGS-US")),
            vendor_tax_id_map: BTreeMap::from([(
                "DE123456789".into(),
                VendorId::new("V-BEARINGS-US"),
            )]),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("overbilled EDI 810 handled cleanly");

    assert!(edi_block_report.validation.valid);
    assert!(!edi_block_report.approved_for_posting_proposal);
    match &edi_block_report.proposal.action_payload {
        ProposalAction::BlockInvoiceException {
            schema_valid,
            match_block_reasons,
            line_discrepancies,
            remediation_guidance,
            ..
        } => {
            assert!(*schema_valid);
            assert!(
                match_block_reasons.len() >= 2,
                "expected qty + price block reasons, got {match_block_reasons:?}"
            );
            assert_eq!(line_discrepancies.len(), 1);
            assert_eq!(line_discrepancies[0].invoiced_qty, dec("25"));
            assert_eq!(line_discrepancies[0].received_qty, dec("20"));
            assert!(!remediation_guidance.is_empty());
        }
        other => panic!("expected BlockInvoiceException for overbilled EDI 810, got {other:?}"),
    }

    // ------------------------------------------------------------------------
    // Case E: SAP IDoc INVOIC02 flat-file clean match -> PostApInvoice!
    // ------------------------------------------------------------------------
    let mut idoc_inv = us_inv_ppv.clone();
    idoc_inv.invoice_id = "IDOC-2026-77".into();
    idoc_inv.lines[0].unit_price = dec("50.00");
    idoc_inv.lines[0].line_total = dec("1000.00");
    idoc_inv.subtotal = dec("1000.00");
    idoc_inv.grand_total = dec("1000.00");
    let idoc_flat =
        Invoic02Idoc::from_tax_invoice(&idoc_inv, EdiDc40::new("900077", "INVOIC02", "INVOIC", d(2026, 4, 14)))
            .to_flat()
            .expect("serialize IDoc flat");

    let idoc_report = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            functional_currency: Currency::USD,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::SapIdocInvoic02(idoc_flat),
            purchase_orders: vec![po_us],
            po_id_hint: None,
            vendor_id_override: Some(VendorId::new("V-BEARINGS-US")),
            vendor_tax_id_map: BTreeMap::from([(
                "DE123456789".into(),
                VendorId::new("V-BEARINGS-US"),
            )]),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("run SAP IDoc INVOIC02 match copilot");
    assert!(idoc_report.validation.valid);
    assert!(idoc_report.approved_for_posting_proposal);
    assert!(matches!(
        idoc_report.proposal.action_payload,
        ProposalAction::PostApInvoice { .. }
    ));

    // ------------------------------------------------------------------------
    // Case F: Real signed + PAC-stamped Mexico SAT CFDI 4.0 XML (valid AND tampered signature!)
    // ------------------------------------------------------------------------
    let po_mx = build_received_po(
        "PO-MX-8001",
        "MX01",
        "MX-01",
        "V-ACERO-MX",
        Currency::MXN,
        "VT-DRUM-600",
        dec("4"),
        dec("1500.00"),
        &store,
    );
    let csd = CsdCredentials::generate_rsa2048(
        "ACERO MONTERREY SA DE CV",
        "ACM200101AB1",
        "30001000000500003416",
    )
    .expect("generate RSA-2048 CSD");
    let mx_pack = MxCfdiPack::new().with_csd(csd);
    let pac = MockPacTransport::new();

    let mx_tax_inv = TaxInvoice {
        invoice_id: "MX-8001".into(),
        company: CompanyCode::new("MX01"),
        series: "F".into(),
        folio: "8001".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: Utc.with_ymd_and_hms(2026, 4, 14, 14, 30, 0).unwrap(),
        due_date: d(2026, 5, 14),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "ACERO MONTERREY SA DE CV".into(),
            tax_id: "ACM200101AB1".into(),
            country_iso2: "MX".into(),
            postal_code: "64000".into(),
            state: "NL".into(),
            city: "Monterrey".into(),
            street: "Av. Industrial 100".into(),
            tax_regime: Some("601".into()),
            email: Some("facturacion@acero-mx.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "VOLTTRACK MEXICO SA DE CV".into(),
            tax_id: "VTM200101CD2".into(),
            country_iso2: "MX".into(),
            postal_code: "66000".into(),
            state: "NL".into(),
            city: "Apodaca".into(),
            street: "Parque Industrial Norte 50".into(),
            tax_regime: Some("601".into()),
            email: Some("ap@volttrack-mx.example".into()),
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
            part_id: PartId::new("VT-DRUM-600"),
            description: "600mm Welded Steel Cable Spool Drum".into(),
            quantity: dec("4"),
            unit: Unit::Ea,
            unit_price: dec("1500.00"),
            line_total: dec("6000.00"),
            commodity_code: Some("26121600".into()),
            tax_category: "02".into(),
            tax_rate: dec("0.16"),
            tax_amount: dec("960.00"),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec("6000.00"),
        tax_total: dec("960.00"),
        withholding_total: Decimal::ZERO,
        grand_total: dec("6960.00"),
        reference_po: Some("PO-MX-8001".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let cfdi_draft = mx_pack.generate_einvoice(&mx_tax_inv).expect("generate CFDI");
    let cfdi_stamped = pac.submit(cfdi_draft).expect("PAC timbrado");

    let cfdi_ok = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("MX01"),
            plant: Some(PlantId::new("MX-01")),
            functional_currency: Currency::MXN,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::Cfdi40Xml(cfdi_stamped.content.clone()),
            purchase_orders: vec![po_mx.clone()],
            po_id_hint: Some("PO-MX-8001".into()),
            vendor_id_override: Some(VendorId::new("V-ACERO-MX")),
            vendor_tax_id_map: BTreeMap::from([(
                "ACM200101AB1".into(),
                VendorId::new("V-ACERO-MX"),
            )]),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("run CFDI 4.0 match copilot");
    assert!(cfdi_ok.validation.valid);
    assert!(cfdi_ok.fiscal_uuid.is_some());
    assert!(cfdi_ok.approved_for_posting_proposal);

    // Tamper CFDI Folio after signing -> OpenSSL RSA-SHA256 CSD verification MUST reject it!
    let tampered_cfdi = String::from_utf8(cfdi_stamped.content)
        .unwrap()
        .replace("Folio=\"8001\"", "Folio=\"9999\"");
    let cfdi_tampered = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("MX01"),
            plant: Some(PlantId::new("MX-01")),
            functional_currency: Currency::MXN,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::Cfdi40Xml(tampered_cfdi.into_bytes()),
            purchase_orders: vec![po_mx],
            po_id_hint: Some("PO-MX-8001".into()),
            vendor_id_override: Some(VendorId::new("V-ACERO-MX")),
            vendor_tax_id_map: BTreeMap::from([(
                "ACM200101AB1".into(),
                VendorId::new("V-ACERO-MX"),
            )]),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("tampered CFDI handled cleanly");
    assert!(!cfdi_tampered.validation.valid);
    assert!(!cfdi_tampered.approved_for_posting_proposal);
    assert!(matches!(
        cfdi_tampered.proposal.action_payload,
        ProposalAction::BlockInvoiceException {
            schema_valid: false,
            ..
        }
    ));
}

// ============================================================================
// TEST 4: SAP S/4HANA + Business One Dirty-Data Repair Copilot (3-Entity Snapshot)
// ============================================================================

fn build_dirty_three_entity_sap_snapshot() -> SapLandscapeSnapshot {
    let as_of = d(2026, 6, 15);
    let mut fx = FxTable::new();
    fx.add_rate(Currency::USD, Currency::MXN, dec("18.00"), d(2026, 1, 1), "BANXICO")
        .expect("fx USD/MXN");
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.10"), d(2026, 1, 1), "ECB")
        .expect("fx EUR/USD");

    // ---- Core SAP S/4HANA (US01 USD + DE01 EUR) ----
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_company("DE01", Currency::EUR)
        .with_plant("US-01", "US01")
        .with_plant("DE-01", "DE01")
        .with_customer_entity("CUST-IC-MX01", "MX01");

    s4.mara = vec![
        MaraRow {
            matnr: "VT-MOTOR-IEC100".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "IEC100 ATEX Gearmotor".into(),
            brgew: dec("48.5"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-CU-BUSBAR".into(),
            mtart: "ROH".into(),
            meins: "M".into(), // Length (M) vs B1 EA -> Anomaly #1 (MD-UOM-DIM-MISMATCH)
            maktx: "Copper Busbar Profile".into(),
            brgew: dec("3.6"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-HARNESS-TAPE".into(),
            mtart: "ROH".into(),
            meins: "SPOOLS".into(), // Invalid UoM -> Anomaly #2 (MD-INVALID-UOM)
            maktx: "Insulating Harness Tape".into(),
            brgew: Decimal::ZERO,
            gewei: String::new(),
        },
        MaraRow {
            matnr: "VT-CYC-A".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Cyclic Collector Subassembly A".into(),
            brgew: dec("2.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "VT-CYC-B".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Cyclic Collector Subassembly B".into(),
            brgew: dec("2.0"),
            gewei: "KG".into(),
        },
    ];

    s4.marc = vec![
        MarcRow {
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "US-01".into(),
            dismm: "PD".into(),
            plifz: 4,
            eisbe: dec("10"),
            beskz: "E".into(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "DE-01".into(),
            dismm: "PD".into(),
            plifz: 7,
            eisbe: dec("5"),
            beskz: "E".into(),
            sobsl: String::new(),
        },
    ];

    // US-01 holds 60 EA unrestricted (50 above safety stock 10) -> donor for MX01 blind ATP!
    // Keep MB51 and ACDOCA reconciled cleanly so rescue STO proves zero new GL/MB51 breaks.
    s4.mard = vec![MardRow {
        matnr: "VT-MOTOR-IEC100".into(),
        werks: "US-01".into(),
        lgort: "FG01".into(),
        labst: dec("60"),
        insme: Decimal::ZERO,
        speme: Decimal::ZERO,
    }];
    s4.mb51 = vec![Mb51Row {
        mblnr: "5000000001".into(),
        bwart: "561".into(),
        matnr: "VT-MOTOR-IEC100".into(),
        werks: "US-01".into(),
        lgort: "FG01".into(),
        menge: dec("60"),
        dmbtr: dec("48000.00"), // $800/unit
        waers: "USD".into(),
        budat: d(2026, 6, 1),
        meins: "EA".into(),
        shkzg: "S".into(),
        ebeln: String::new(),
        aufnr: String::new(),
    }];
    s4.acdoca = vec![
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1000000001".into(),
            docln: "000001".into(),
            racct: "1320".into(),
            tsl: dec("48000.00"),
            rtcur: "USD".into(),
            hsl: dec("48000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 6, 1),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Opening FG inventory".into(),
        },
        AcdocaRow {
            rbukrs: "US01".into(),
            belnr: "1000000001".into(),
            docln: "000002".into(),
            racct: "3100".into(),
            tsl: dec("-48000.00"),
            rtcur: "USD".into(),
            hsl: dec("-48000.00"),
            rhcur: "USD".into(),
            budat: d(2026, 6, 1),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Opening equity offset".into(),
        },
    ];

    // Anomaly #3: Circular BOM cycle in S/4 (VT-CYC-A -> VT-CYC-B -> VT-CYC-A)
    s4.stko = vec![
        StkoRow {
            stlnr: "00010001".into(),
            matnr: "VT-CYC-A".into(),
            werks: "US-01".into(),
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: Decimal::ONE,
            bmein: "EA".into(),
            datuv: None,
            datub: None,
        },
        StkoRow {
            stlnr: "00010002".into(),
            matnr: "VT-CYC-B".into(),
            werks: "US-01".into(),
            stlan: "1".into(),
            stlal: "01".into(),
            bmeng: Decimal::ONE,
            bmein: "EA".into(),
            datuv: None,
            datub: None,
        },
    ];
    s4.stpo = vec![
        StpoRow {
            stlnr: "00010001".into(),
            matnr: "VT-CYC-A".into(),
            idnrk: "VT-CYC-B".into(),
            menge: Decimal::ONE,
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
        StpoRow {
            stlnr: "00010002".into(),
            matnr: "VT-CYC-B".into(),
            idnrk: "VT-CYC-A".into(),
            menge: Decimal::ONE,
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        },
    ];

    // S/4 Intercompany SO 900100 paired with B1 PO-MX-1001, with transfer price mismatch!
    // S/4 unit price = $800 USD; B1 PO-MX-1001 re-keyed at $710 USD -> Anomaly #4 (IC-PRICE-MISMATCH)!
    s4.vbak = vec![VbakRow {
        vbeln: "900100".into(),
        vkorg: "US-01".into(),
        kunnr: "CUST-IC-MX01".into(),
        waerk: "USD".into(),
        bstnk: "PO-MX-1001".into(),
        audat: Some(d(2026, 6, 5)),
        vdatu: Some(d(2026, 6, 20)),
    }];
    s4.vbap = vec![VbapRow {
        vbeln: "900100".into(),
        posnr: "000010".into(),
        matnr: "VT-MOTOR-IEC100".into(),
        werks: "US-01".into(),
        kwmeng: dec("10"),
        netwr: dec("8000.00"),
        bstnk: "PO-MX-1001".into(),
        vrkme: "EA".into(),
    }];

    // ---- Regional SAP Business One island (MX01 MXN) ----
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![
        OitmRow {
            item_code: "MX-MOT-100".into(),
            item_name: "Motor IEC100 Monterrey".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("14400.00"),
            on_hand: dec("5"),
            u_corp_matnr: "VT-MOTOR-IEC100".into(),
        },
        OitmRow {
            item_code: "MX-BUSBAR-CU".into(),
            item_name: "Barra de Cobre".into(),
            invntry_uom: "EA".into(), // Mismatches S/4 M (Length vs Count)!
            buy_unit_msr: "EA".into(),
            avg_price: dec("500.00"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "VT-CU-BUSBAR".into(),
        },
        OitmRow {
            item_code: "MX-CYC-1".into(),
            item_name: "Cyclic Kit 1".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("100.00"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: String::new(),
        },
        OitmRow {
            item_code: "MX-CYC-2".into(),
            item_name: "Cyclic Kit 2".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("100.00"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: String::new(),
        },
    ];
    b1.oitt = vec![OittRow {
        code: "MX-CYC-1".into(),
        tree_type: "P".into(),
        quantity: Decimal::ONE,
        to_wh: "MTY-01".into(),
    }];
    // Anomaly #5: B1 BOM cycle (MX-CYC-1 -> MX-CYC-2 -> MX-CYC-1)
    b1.itt1 = vec![
        Itt1Row {
            father: "MX-CYC-1".into(),
            code: "MX-CYC-2".into(),
            quantity: Decimal::ONE,
            warehouse: "MTY-01".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "MX-CYC-2".into(),
            code: "MX-CYC-1".into(),
            quantity: Decimal::ONE,
            warehouse: "MTY-01".into(),
            issue_mthd: "B".into(),
        },
    ];
    b1.ocrd = vec![
        OcrdRow {
            card_code: "V-IC-US01".into(),
            card_name: "VoltTrack US Corp".into(),
            card_type: "S".into(),
            lic_trad_num: "US-EIN-123".into(),
            currency: "USD".into(),
            u_intercompany_code: "US01".into(),
        },
        OcrdRow {
            card_code: "C-PEMEX-01".into(),
            card_name: "Industrial Monterrey SA".into(),
            card_type: "C".into(),
            lic_trad_num: "IMO900101AA1".into(),
            currency: "MXN".into(),
            u_intercompany_code: String::new(),
        },
    ];
    b1.oitw = vec![OitwRow {
        item_code: "MX-MOT-100".into(),
        whs_code: "MTY-01".into(),
        on_hand: dec("5"),
        is_commited: Decimal::ZERO,
        on_order: Decimal::ZERO,
        avg_price: dec("14400.00"),
    }];
    b1.oign = vec![OignRow {
        doc_entry: 1,
        doc_num: "GR-MX-1".into(),
        doc_date: d(2026, 6, 1),
        item_code: "MX-MOT-100".into(),
        whs_code: "MTY-01".into(),
        quantity: dec("5"),
        price: dec("14400.00"),
        currency: "MXN".into(),
        comments: "Opening stock".into(),
    }];
    b1.ojdt = vec![OjdtRow {
        trans_id: 1,
        ref_date: d(2026, 6, 1),
        memo: "Opening inventory".into(),
        base_ref: "GR-MX-1".into(),
    }];
    b1.jdt1 = vec![
        Jdt1Row {
            trans_id: 1,
            line_id: 0,
            account: "1300".into(),
            debit: dec("72000.00"),
            credit: Decimal::ZERO,
            fc_currency: String::new(),
            fc_debit: Decimal::ZERO,
            fc_credit: Decimal::ZERO,
            line_memo: "Opening inv".into(),
        },
        Jdt1Row {
            trans_id: 1,
            line_id: 1,
            account: "3100".into(),
            debit: Decimal::ZERO,
            credit: dec("72000.00"),
            fc_currency: String::new(),
            fc_debit: Decimal::ZERO,
            fc_credit: Decimal::ZERO,
            line_memo: "Opening equity".into(),
        },
    ];

    // Two intercompany B1 POs:
    // - PO-MX-1001: paired with S/4 SO 900100, price mismatch ($710 vs $800)!
    // - PO-MX-1002: NO counterparty S/4 SO -> Anomaly #6 (IC-MISSING-COUNTERPARTY)!
    b1.opor = vec![
        OporRow {
            doc_entry: 101,
            doc_num: "PO-MX-1001".into(),
            card_code: "V-IC-US01".into(),
            doc_date: d(2026, 6, 5),
            doc_due_date: Some(d(2026, 6, 20)),
            doc_cur: "USD".into(),
            num_at_card: "900100".into(),
        },
        OporRow {
            doc_entry: 102,
            doc_num: "PO-MX-1002".into(),
            card_code: "V-IC-US01".into(),
            doc_date: d(2026, 6, 10),
            doc_due_date: Some(d(2026, 6, 25)),
            doc_cur: "USD".into(),
            num_at_card: String::new(),
        },
    ];
    b1.por1 = vec![
        Por1Row {
            doc_entry: 101,
            line_num: 0,
            item_code: "MX-MOT-100".into(),
            quantity: dec("10"),
            price: dec("710.00"), // Mismatches S/4 $800.00!
            open_qty: dec("10"),
            whs_code: "MTY-01".into(),
        },
        Por1Row {
            doc_entry: 102,
            line_num: 0,
            item_code: "MX-MOT-100".into(),
            quantity: dec("8"),
            price: dec("800.00"),
            open_qty: dec("8"),
            whs_code: "MTY-01".into(),
        },
    ];

    // Anomaly #7: Blind regional B1 customer stockout (needs 25 EA, only 5 local, US-01 has 50 surplus!)
    b1.ordr = vec![OrdrRow {
        doc_entry: 501,
        doc_num: "SO-MX-501".into(),
        card_code: "C-PEMEX-01".into(),
        doc_date: d(2026, 6, 12),
        doc_due_date: d(2026, 6, 22),
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    }];
    b1.rdr1 = vec![Rdr1Row {
        doc_entry: 501,
        line_num: 0,
        item_code: "MX-MOT-100".into(),
        quantity: dec("25"),
        price: dec("21000.00"),
        whs_code: "MTY-01".into(),
        ship_date: Some(d(2026, 6, 22)),
        open_qty: Some(dec("25")),
    }];

    SapLandscapeSnapshot::new("VOLTTRACK-DIRTY-3ENT", as_of)
        .with_s4(s4)
        .with_b1(b1)
        .with_fx_table(fx)
}

#[test]
fn test_sap_repair_copilot_cuts_anomalies_after_human_approval() {
    let dirty_snapshot = build_dirty_three_entity_sap_snapshot();
    let initial_report =
        federate_and_audit(&dirty_snapshot, &InMemoryEventStore::new()).expect("initial SAP audit");
    assert_eq!(
        initial_report.summary.total_anomalies, 7,
        "expected exactly 7 dirty anomalies before repair, got {:?}",
        initial_report
            .anomalies
            .iter()
            .map(|a| (&a.code, &a.record_id))
            .collect::<Vec<_>>()
    );

    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let admin = Actor::system_admin("derek-admin");

    let copilot_report: SapRepairCopilotReport =
        run_sap_repair_copilot(&initial_report, &dirty_snapshot, &mut queue, &store, &agent)
            .expect("run sap repair copilot");

    assert_eq!(copilot_report.actionable_proposals_enqueued, 7);

    // Verify all 5 structured SAP repair action kinds were synthesized!
    let mut has_uom = false;
    let mut has_cycle = false;
    let mut has_price = false;
    let mut has_counterparty = false;
    let mut has_rescue = false;
    for p in &copilot_report.proposals {
        assert_eq!(p.status, ProposalStatus::PendingApproval);
        match &p.action_payload {
            ProposalAction::FixSapUom { .. } => has_uom = true,
            ProposalAction::BreakSapBomCycle { .. } => has_cycle = true,
            ProposalAction::AlignIntercompanyPrice { .. } => has_price = true,
            ProposalAction::CreateCounterpartyOrder { .. } => has_counterparty = true,
            ProposalAction::RescueB1Stockout { .. } => has_rescue = true,
            other => panic!("unexpected SAP repair action: {other:?}"),
        }
    }
    assert!(
        has_uom && has_cycle && has_price && has_counterparty && has_rescue,
        "missing one of the 5 required SAP repair proposal actions"
    );

    // Attempting to apply unapproved PendingApproval proposals MUST fail!
    let err_unapproved = apply_approved_repairs(&dirty_snapshot, &copilot_report.proposals)
        .expect_err("unapproved proposals must be refused");
    assert!(matches!(err_unapproved, ErpError::Validation(_)));

    // Role::Agent cannot approve; Human Admin approves and executes all 7 repair proposals!
    let mut approved_proposals = Vec::new();
    for p in &copilot_report.proposals {
        assert!(queue.approve(&store, &p.id, &agent, None).is_err());
        queue
            .approve(
                &store,
                &p.id,
                &admin,
                Some("Approved SAP dirty-data remediation".into()),
            )
            .expect("human approves SAP repair");
        let executed = queue
            .execute(&store, &p.id, &admin)
            .expect("human executes SAP repair");
        assert_eq!(executed.status, ProposalStatus::Executed);
        approved_proposals.push(executed);
    }

    // Apply all approved repairs to cloned snapshot & re-run real `federate_and_audit`!
    let verification = apply_approved_repairs(&dirty_snapshot, &approved_proposals)
        .expect("apply approved repairs and re-audit");

    assert_eq!(verification.anomalies_before, 7);
    assert_eq!(
        verification.anomalies_after, 0,
        "all 7 anomalies must be cleanly eliminated with zero side-effect breaks; remaining: {:?}",
        verification.after_report.anomalies
    );
    assert_eq!(verification.anomalies_eliminated, 7);
    assert_eq!(verification.applied_proposal_ids.len(), 7);
    assert!(verification.eliminated_anomaly_codes.contains(&"MD-INVALID-UOM".to_string()));
    assert!(verification.eliminated_anomaly_codes.contains(&"MD-UOM-DIM-MISMATCH".to_string()));
    assert!(verification.eliminated_anomaly_codes.contains(&"BOM-CYCLE".to_string()));
    assert!(verification.eliminated_anomaly_codes.contains(&"IC-PRICE-MISMATCH".to_string()));
    assert!(verification.eliminated_anomaly_codes.contains(&"IC-MISSING-COUNTERPARTY".to_string()));
    assert!(verification.eliminated_anomaly_codes.contains(&"ATP-BLIND-B1-STOCKOUT".to_string()));

    // Original dirty snapshot remains untouched (cloned cleanly)!
    assert_eq!(
        dirty_snapshot.s4_extracts[0].stpo.len(),
        2,
        "original snapshot must not be mutated"
    );
}

// ============================================================================
// TEST 5: Cross-Instance Store Idempotency, Plant Scope & Agent-Role Rejection
// ============================================================================

#[test]
fn test_queue_cross_instance_double_exec_plant_scope_and_agent_only_roles() {
    let store = InMemoryEventStore::new();
    let mut q1 = ApprovalQueue::new();
    let agent = agent_actor("US01");
    let buyer_us02 = Actor {
        id: "bob-buyer-us02".into(),
        display_name: "Bob US-02".into(),
        roles: vec![Role::Buyer],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-02")],
    };
    let buyer_us01 = Actor {
        id: "alice-buyer-us01".into(),
        display_name: "Alice US-01".into(),
        roles: vec![Role::Buyer],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    };

    // Proposing with only Role::Agent in required_human_roles MUST be rejected!
    let bad_req = ProposalRequest {
        id: Some("PROP-BAD-ROLES".into()),
        copilot_kind: CopilotKind::ShortageReschedule,
        company: CompanyCode::new("US01"),
        plant: Some(PlantId::new("US-01")),
        title: "Invalid agent-only approval gate".into(),
        summary: "Must not allow self-approval".into(),
        severity: ProposalSeverity::Info,
        required_human_roles: vec![Role::Agent],
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::DraftPo {
            po_id: "PO-BAD".into(),
            vendor_id: VendorId::new("V-1"),
            part_id: PartId::new("P-1"),
            description: "Part".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("10"),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            needed_by: d(2026, 4, 20),
            lead_days: 2,
            expedite: false,
        },
    };
    assert!(matches!(
        q1.propose(&store, &agent, bad_req),
        Err(ErpError::Validation(_))
    ));

    let prop = q1
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-SCOPE-1".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Plant-scoped PO".into(),
                summary: "US-01 only".into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Buyer],
                evidence: serde_json::json!({}),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-SCOPE-1".into(),
                    vendor_id: VendorId::new("V-1"),
                    part_id: PartId::new("P-1"),
                    description: "Part".into(),
                    quantity: dec("3"),
                    unit: Unit::Ea,
                    unit_price: dec("25"),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2026, 4, 20),
                    lead_days: 2,
                    expedite: false,
                },
            },
        )
        .expect("propose scoped");

    // Buyer scoped only to US-02 is unauthorized for US-01!
    assert!(matches!(
        q1.approve(&store, &prop.id, &buyer_us02, None),
        Err(ErpError::Unauthorized { .. })
    ));

    // Buyer scoped to US-01 approves.
    q1.approve(&store, &prop.id, &buyer_us01, Some("OK".into()))
        .expect("US-01 buyer approves");

    // Snapshot a second stale queue BEFORE q1 executes (both think status == Approved).
    let mut stale_q2 = ApprovalQueue::replay(&store).expect("replay before exec");
    assert_eq!(
        stale_q2.get(&prop.id).unwrap().status,
        ProposalStatus::Approved
    );

    // q1 executes cleanly.
    q1.execute(&store, &prop.id, &buyer_us01)
        .expect("first execute succeeds");

    // stale_q2 tries to execute against the SAME store -> MUST fail with "proposal already executed"!
    let err_stale = stale_q2
        .execute(&store, &prop.id, &buyer_us01)
        .expect_err("stale second queue must not double-execute");
    assert!(
        matches!(err_stale, ErpError::Validation(ref m) if m.contains("proposal already executed")),
        "unexpected stale error: {err_stale:?}"
    );

    let summary = q1.summary();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.executed, 1);
    assert_eq!(summary.pending_approval, 0);
}

// ============================================================================
// TEST 6: Tight-Clearance 3D Rejection & Fallback MRP Draft PO
// ============================================================================

#[test]
fn test_shortage_copilot_rejects_tight_clearance_and_handles_fallback_mrp_draft_po() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = agent_actor("US01");

    let mrp_input = MrpInput {
        planning_date: d(2026, 4, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-STD"),
        parts: vec![
            MrpPart {
                part_id: PartId::new("ASM-1"),
                plant: PlantId::new("US-01"),
                lead_days: 1,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("100"),
            },
            MrpPart {
                part_id: PartId::new("COMP-LONG"),
                plant: PlantId::new("US-01"),
                lead_days: 15,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("400"),
            },
        ],
        bom_edges: vec![BomEdge::new("ASM-1", "COMP-LONG", Decimal::ONE)],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-TIGHT-1".into(),
            part_id: PartId::new("ASM-1"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 4, 8),
            qty: dec("4"),
        }],
    };

    // Candidate motor with radius 59.4 mm inside 60.0 mm bore -> ~0.6 mm gap, BELOW min_gap 2.0 mm!
    let tight_scene = build_motor_housing_scene("COMP-TIGHT", 59.4);
    let req = ShortageCopilotRequest {
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        functional_currency: Currency::USD,
        mrp_input,
        baseline_mrp: None,
        aps_config: None,
        cross_plant_options: vec![],
        expedite_options: vec![],
        substitute_candidates: vec![SubstituteCandidate {
            substitute_part_id: PartId::new("COMP-TIGHT"),
            replaces_part_id: PartId::new("COMP-LONG"),
            parent_part_id: None, // inferred from BOM!
            description: "Tight clearance substitute".into(),
            vendor_id: VendorId::new("V-TIGHT"),
            unit: Unit::Ea,
            unit_cost: dec("380"),
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            lead_days: 2,
            initial_stock: Decimal::ZERO,
            assembly_scene: tight_scene,
            fit_specs: vec![SubstituteFitSpec::clearance(
                "tight-check",
                "Tight bore clearance",
                "COMP-TIGHT",
                "MOTOR-HOUSING",
                2.0,
            )],
        }],
        fit_options: None,
    };

    let report = run_shortage_copilot(&req, &mut queue, &store, &agent).expect("run shortage");
    assert_eq!(report.verified_substitutes.len(), 0);
    assert_eq!(report.rejected_substitutes.len(), 1);
    let rej = &report.rejected_substitutes[0];
    assert!(!rej.geometry_verified);
    assert!(
        rej.worst_gap_mm >= 0.0 && rej.worst_gap_mm < 2.0,
        "expected tight positive gap < 2.0mm, got {}",
        rej.worst_gap_mm
    );
    assert_eq!(rej.fit_checks[0].fit_state, "tight");

    // Because the only substitute failed 3D fit and no STO/expedite was supplied, the copilot
    // falls back to proposing a baseline DraftPo for COMP-LONG (never the rejected substitute!).
    assert_eq!(report.proposals.len(), 1);
    match &report.proposals[0].action_payload {
        ProposalAction::DraftPo { part_id, quantity, .. } => {
            assert_eq!(part_id, &PartId::new("COMP-LONG"));
            assert_eq!(*quantity, dec("4"));
        }
        other => panic!("expected fallback DraftPo, got {other:?}"),
    }
}

// ============================================================================
// TEST 7: SAP IDoc XML, Malformed EDI X12 810, & Valid-XML Overbilled XRechnung
// ============================================================================

#[test]
fn test_invoice_match_copilot_idoc_xml_malformed_x12_and_overbilled_xrechnung() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let tol = MatchTolerance::strict();

    let po_de = build_received_po(
        "PO-DE-6001",
        "DE01",
        "DE-01",
        "V-ANTRIEB-DE",
        Currency::EUR,
        "VT-SLIPRING-8P",
        dec("10"),
        dec("400.00"),
        &store,
    );

    // 1. Valid XRechnung UBL XML (passes xmllint XSD+Schematron!) BUT overbills 15 vs 10 received!
    let de_pack = DeEuCompliancePack::default();
    let over_inv = sample_de_tax_invoice(
        "XR-OVER-01",
        "PO-DE-6001",
        "VT-SLIPRING-8P",
        dec("15"),
        dec("400.00"),
    );
    let xr_over = de_pack.generate_einvoice(&over_inv).expect("generate valid overbilled XRechnung");
    assert!(xr_over.validation.as_ref().is_some_and(|v| v.valid));

    let over_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::XRechnungUblXml(xr_over.content),
            purchase_orders: vec![po_de.clone()],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: BTreeMap::new(),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("overbilled XRechnung handled");
    assert!(over_rep.validation.valid);
    assert!(!over_rep.approved_for_posting_proposal);
    assert!(matches!(
        over_rep.proposal.action_payload,
        ProposalAction::BlockInvoiceException {
            schema_valid: true,
            ..
        }
    ));

    // 2. Clean SAP IDoc INVOIC02 in XML format -> parse_auto detects XML -> PostApInvoice!
    let clean_inv = sample_de_tax_invoice(
        "IDOC-XML-01",
        "PO-DE-6001",
        "VT-SLIPRING-8P",
        dec("10"),
        dec("400.00"),
    );
    let idoc_xml = Invoic02Idoc::from_tax_invoice(
        &clean_inv,
        EdiDc40::new("880001", "INVOIC02", "INVOIC", d(2026, 4, 14)),
    )
    .to_xml()
    .expect("serialize IDoc XML");

    let mut de_vendor_map = BTreeMap::new();
    de_vendor_map.insert("DE123456789".to_string(), VendorId::new("V-ANTRIEB-DE"));
    let idoc_xml_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::SapIdocInvoic02(idoc_xml),
            purchase_orders: vec![po_de.clone()],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: de_vendor_map,
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("IDoc XML matched");
    assert!(idoc_xml_rep.validation.valid);
    assert!(idoc_xml_rep.approved_for_posting_proposal);

    // 3. Malformed X12 810 (invalid short ISA header) -> BlockInvoiceException with schema_valid = false!
    let malformed_x12 = "ISA*00*SHORT*~GS*IN*~ST*810*0001~SE*2*0001~GE*1*1~IEA*1*000000001~".to_string();
    let bad_x12_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::EdiX12_810(malformed_x12),
            purchase_orders: vec![po_de],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: BTreeMap::new(),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("malformed X12 handled");
    assert!(!bad_x12_rep.validation.valid);
    assert!(!bad_x12_rep.approved_for_posting_proposal);
    assert!(matches!(
        bad_x12_rep.proposal.action_payload,
        ProposalAction::BlockInvoiceException {
            schema_valid: false,
            ..
        }
    ));
}

// ============================================================================
// TEST 8: SAP Cross-Currency IC Price Alignment & Reverse S/4->B1 Counterparty PO
// ============================================================================

#[test]
fn test_sap_repair_copilot_cross_currency_price_alignment_and_reverse_counterparty_po() {
    let as_of = d(2026, 7, 1);
    let mut fx = FxTable::new();
    fx.add_rate(Currency::USD, Currency::MXN, dec("18.00"), d(2026, 1, 1), "BANXICO")
        .expect("fx");

    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01")
        .with_customer_entity("CUST-IC-MX01", "MX01");
    s4.mara = vec![MaraRow {
        matnr: "VT-MOTOR-IEC100".into(),
        mtart: "HALB".into(),
        meins: "EA".into(),
        maktx: "Motor".into(),
        brgew: dec("40"),
        gewei: "LBS_BAD".into(), // Invalid weight UoM -> MD-INVALID-WEIGHT-UOM
    }];
    s4.vbak = vec![
        // Paired with B1 PO-MX-FX1 (in MXN vs S/4 USD) with FX price mismatch!
        VbakRow {
            vbeln: "900201".into(),
            vkorg: "US-01".into(),
            kunnr: "CUST-IC-MX01".into(),
            waerk: "USD".into(),
            bstnk: "PO-MX-FX1".into(),
            audat: Some(d(2026, 6, 20)),
            vdatu: Some(d(2026, 7, 5)),
        },
        // Orphaned S/4 IC SO targeting MX01 with NO B1 OPOR -> IC-MISSING-COUNTERPARTY (reverse!)
        VbakRow {
            vbeln: "900202".into(),
            vkorg: "US-01".into(),
            kunnr: "CUST-IC-MX01".into(),
            waerk: "USD".into(),
            bstnk: "PO-MISSING-IN-B1".into(),
            audat: Some(d(2026, 6, 21)),
            vdatu: Some(d(2026, 7, 6)),
        },
    ];
    s4.vbap = vec![
        VbapRow {
            vbeln: "900201".into(),
            posnr: "000010".into(),
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "US-01".into(),
            kwmeng: dec("5"),
            netwr: dec("4000.00"), // $800 USD -> 14,400 MXN at 18.00
            bstnk: "PO-MX-FX1".into(),
            vrkme: "EA".into(),
        },
        VbapRow {
            vbeln: "900202".into(),
            posnr: "000010".into(),
            matnr: "VT-MOTOR-IEC100".into(),
            werks: "US-01".into(),
            kwmeng: dec("3"),
            netwr: dec("2400.00"),
            bstnk: "PO-MISSING-IN-B1".into(),
            vrkme: "EA".into(),
        },
    ];

    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![OitmRow {
        item_code: "MX-MOT-100".into(),
        item_name: "Motor MX".into(),
        invntry_uom: "EA".into(),
        buy_unit_msr: "EA".into(),
        avg_price: dec("14400.00"),
        on_hand: Decimal::ZERO,
        u_corp_matnr: "VT-MOTOR-IEC100".into(),
    }];
    b1.ocrd = vec![OcrdRow {
        card_code: "V-IC-US01".into(),
        card_name: "VoltTrack US".into(),
        card_type: "S".into(),
        lic_trad_num: String::new(),
        currency: "MXN".into(),
        u_intercompany_code: "US01".into(),
    }];
    b1.opor = vec![OporRow {
        doc_entry: 201,
        doc_num: "PO-MX-FX1".into(),
        card_code: "V-IC-US01".into(),
        doc_date: d(2026, 6, 20),
        doc_due_date: Some(d(2026, 7, 5)),
        doc_cur: "MXN".into(),
        num_at_card: "900201".into(),
    }];
    b1.por1 = vec![Por1Row {
        doc_entry: 201,
        line_num: 0,
        item_code: "MX-MOT-100".into(),
        quantity: dec("5"),
        price: dec("12000.00"), // Wrong MXN price (~$666.67 vs $800.00)!
        open_qty: dec("5"),
        whs_code: "MTY-01".into(),
    }];

    let snap = SapLandscapeSnapshot::new("FX-AND-REV-IC", as_of)
        .with_s4(s4)
        .with_b1(b1)
        .with_fx_table(fx);
    let before = federate_and_audit(&snap, &InMemoryEventStore::new()).expect("before audit");

    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let admin = Actor::system_admin("admin");

    let rep = run_sap_repair_copilot(&before, &snap, &mut queue, &store, &agent)
        .expect("run sap repair");
    let mut approved = Vec::new();
    for p in &rep.proposals {
        let a = queue
            .approve(&store, &p.id, &admin, Some("approved".into()))
            .expect("approve");
        approved.push(a);
    }

    let ver = apply_approved_repairs(&snap, &approved).expect("apply repairs");
    assert_eq!(ver.anomalies_eliminated, 3);
    assert!(ver.eliminated_anomaly_codes.contains(&"MD-INVALID-WEIGHT-UOM".to_string()));
    assert!(ver.eliminated_anomaly_codes.contains(&"IC-PRICE-MISMATCH".to_string()));
    assert!(ver.eliminated_anomaly_codes.contains(&"IC-MISSING-COUNTERPARTY".to_string()));
    // Only the intentional cross-currency warning (IC-CURRENCY-MISMATCH between MXN PO and USD SO) remains.
    assert_eq!(ver.anomalies_after, 1);
    assert_eq!(ver.after_report.anomalies[0].code, "IC-CURRENCY-MISMATCH");
}

// ============================================================================
// Wave 8 Regression Tests: RT4-P0-06, RT4-P0-07, RT4-P0-08, RT4-P0-09,
//                          RT4-P0-10, RT4-P1-01
// ============================================================================

#[test]
fn rt4_p0_06_cfdi_multibyte_utf8_fecha_no_panic() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let hostile_cfdi = r#"<cfdi:Comprobante Fecha="aééééé"/>"#.as_bytes().to_vec();

    let report = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("MX01"),
            plant: Some(PlantId::new("MX-01")),
            functional_currency: Currency::MXN,
            posting_date: d(2026, 4, 15),
            tolerance: MatchTolerance::strict(),
            payload: IncomingInvoicePayload::Cfdi40Xml(hostile_cfdi),
            purchase_orders: vec![],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: BTreeMap::new(),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("hostile multi-byte UTF-8 Fecha must never panic");

    assert!(!report.approved_for_posting_proposal);
    assert!(matches!(
        report.proposal.action_payload,
        ProposalAction::BlockInvoiceException { .. }
    ));
}

#[test]
fn rt4_p0_07_concurrent_execute_with_single_execution_sqlite_wal() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};

    let store = Arc::new(bomcad_erp_core::SqliteWalServerStore::open_in_memory().unwrap());
    let agent = agent_actor("US01");
    let buyer = human_actor("alice-buyer", vec![Role::Buyer], vec!["US01"]);

    let mut q_init = ApprovalQueue::new();
    let prop = q_init
        .propose(
            store.as_ref(),
            &agent,
            ProposalRequest {
                id: Some("PROP-RACE-PO-01".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Concurrent Draft PO Test".into(),
                summary: "Verify atomic single execution under SqliteWalServerStore".into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Buyer],
                evidence: serde_json::json!({}),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-RACE-001".into(),
                    vendor_id: VendorId::new("V-RACE"),
                    part_id: PartId::new("PART-RACE"),
                    description: "Race test part".into(),
                    quantity: dec("10"),
                    unit: Unit::Ea,
                    unit_price: dec("50.00"),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2026, 6, 1),
                    lead_days: 5,
                    expedite: false,
                },
            },
        )
        .unwrap();
    q_init
        .approve(store.as_ref(), &prop.id, &buyer, Some("Approved".into()))
        .unwrap();

    let barrier = Arc::new(Barrier::new(4));
    let callback_runs = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let st = store.clone();
        let bar = barrier.clone();
        let runs = callback_runs.clone();
        let actor = buyer.clone();
        let pid = prop.id.clone();
        handles.push(std::thread::spawn(move || {
            let mut q = ApprovalQueue::replay(st.as_ref()).unwrap();
            bar.wait();
            q.execute_with(st.as_ref(), &pid, &actor, |_p| {
                runs.fetch_add(1, Ordering::SeqCst);
                let po = PurchaseOrder::draft(
                    "PO-RACE-001",
                    CompanyCode::new("US01"),
                    PlantId::new("US-01"),
                    VendorId::new("V-RACE"),
                    Currency::USD,
                    Currency::USD,
                    Decimal::ONE,
                    None,
                    vec![PoLine {
                        line_no: 1,
                        part_id: PartId::new("PART-RACE"),
                        description: "Race test part".into(),
                        ordered_qty: dec("10"),
                        received_qty: Decimal::ZERO,
                        invoiced_qty: Decimal::ZERO,
                        unit: Unit::Ea,
                        unit_price: dec("50.00"),
                        weight_kg_per_unit: None,
                        wbs_id: None,
                        expected_delivery: Some(d(2026, 6, 1)),
                    }],
                    &actor,
                    st.as_ref(),
                    "race-test",
                )?;
                Ok(serde_json::json!({ "po_id": po.id }))
            })
        }));
    }

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "exactly 1 concurrent execute_with call may succeed"
    );
    assert_eq!(
        callback_runs.load(Ordering::SeqCst),
        1,
        "executor callback must run exactly once"
    );

    let po_events = store
        .query(&EventFilter {
            event_type: Some("po.drafted".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(po_events.len(), 1, "must record exactly 1 po.drafted event");

    let exec_events = store
        .query(&EventFilter {
            event_type: Some(bomcad_copilots::EVENT_EXECUTED.into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        exec_events.len(),
        1,
        "must record exactly 1 copilot.executed event"
    );
}

#[test]
fn rt4_p0_08_unrecognized_seller_tax_id_blocked_as_vendor_mismatch() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let po = build_received_po(
        "PO-BOSCH-100",
        "DE01",
        "DE-01",
        "V-LEGIT-BOSCH",
        Currency::EUR,
        "VT-SLIPRING-8P",
        dec("5"),
        dec("400.00"),
        &store,
    );

    let mut fraud_inv = sample_de_tax_invoice(
        "INV-FRAUD-999",
        "PO-BOSCH-100",
        "VT-SLIPRING-8P",
        dec("5"),
        dec("400.00"),
    );
    fraud_inv.seller.tax_id = "DE999999999".into(); // Fraudulent unmapped tax ID!
    let edi_wire = Edi810::from_tax_invoice(&fraud_inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .unwrap();

    let mut vendor_map = BTreeMap::new();
    vendor_map.insert("DE111111111".to_string(), VendorId::new("V-LEGIT-BOSCH"));

    // 1. With populated vendor_tax_id_map: unrecognized DE999999999 MUST trigger VendorMismatch!
    let rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: MatchTolerance::strict(),
            payload: IncomingInvoicePayload::EdiX12_810(edi_wire.clone()),
            purchase_orders: vec![po.clone()],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: vendor_map,
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    assert!(!rep.approved_for_posting_proposal);
    match &rep.proposal.action_payload {
        ProposalAction::BlockInvoiceException {
            vendor_id,
            match_block_reasons,
            ..
        } => {
            assert_eq!(
                vendor_id.as_ref().map(|v| v.as_str()),
                Some("UNVERIFIED:DE999999999")
            );
            assert!(
                match_block_reasons
                    .iter()
                    .any(|r| r.to_ascii_lowercase().contains("vendor mismatch")),
                "expected vendor mismatch block reason, got: {match_block_reasons:?}"
            );
        }
        other => panic!("expected BlockInvoiceException for unrecognized tax ID, got {other:?}"),
    }

    // 2. Even with an EMPTY vendor_tax_id_map: non-empty unverified seller_tax_id MUST STILL block!
    let rep_empty = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: MatchTolerance::strict(),
            payload: IncomingInvoicePayload::EdiX12_810(edi_wire),
            purchase_orders: vec![po],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: BTreeMap::new(),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    assert!(!rep_empty.approved_for_posting_proposal);
    assert!(matches!(
        rep_empty.proposal.action_payload,
        ProposalAction::BlockInvoiceException { .. }
    ));
}

#[test]
fn rt4_p0_09_rbac_and_ap_sod_buyer_cannot_approve_or_execute_eco_or_ap() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let buyer = human_actor("bob-buyer", vec![Role::Buyer], vec!["DE01", "US01"]);
    let planner = human_actor("pat-planner", vec![Role::Planner], vec!["DE01", "US01"]);
    let engineer = human_actor("eva-eng", vec![Role::Engineer], vec!["DE01", "US01"]);
    let accountant = human_actor("claire-acct", vec![Role::Accountant], vec!["DE01", "US01"]);

    // (a) Shortage Copilot ApprovedSubstituteSwap requires ONLY Role::Engineer (Permission::ApproveEco).
    let mut init_stock = BTreeMap::new();
    init_stock.insert(PartId::new("ASSY-A"), Decimal::ZERO);
    init_stock.insert(PartId::new("MOTOR-OLD"), Decimal::ZERO);
    let mrp_input = MrpInput {
        planning_date: d(2026, 4, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-01-STD"),
        parts: vec![
            MrpPart {
                part_id: PartId::new("ASSY-A"),
                plant: PlantId::new("US-01"),
                lead_days: 3,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("1000"),
            },
            MrpPart {
                part_id: PartId::new("MOTOR-OLD"),
                plant: PlantId::new("US-01"),
                lead_days: 20,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("500"),
            },
        ],
        bom_edges: vec![BomEdge::new("ASSY-A", "MOTOR-OLD", Decimal::ONE)],
        initial_stock: init_stock,
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-SOD-1".into(),
            part_id: PartId::new("ASSY-A"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 4, 15),
            qty: dec("2"),
        }],
    };
    let short_rep = run_shortage_copilot(
        &ShortageCopilotRequest {
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            functional_currency: Currency::USD,
            mrp_input,
            baseline_mrp: None,
            aps_config: None,
            substitute_candidates: vec![SubstituteCandidate {
                replaces_part_id: PartId::new("MOTOR-OLD"),
                substitute_part_id: PartId::new("MOTOR-SUB"),
                parent_part_id: Some(PartId::new("ASSY-A")),
                description: "3D-verified motor".into(),
                vendor_id: VendorId::new("V-MOTOR"),
                unit: Unit::Ea,
                unit_cost: dec("520"),
                currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                lead_days: 2,
                initial_stock: dec("5"),
                assembly_scene: build_motor_housing_scene("MOTOR-SUB", 58.0),
                fit_specs: vec![SubstituteFitSpec::clearance(
                    "bore-clear",
                    "Motor bore clearance",
                    "MOTOR-SUB",
                    "MOTOR-HOUSING",
                    1.0,
                )],
            }],
            cross_plant_options: vec![],
            expedite_options: vec![],
            fit_options: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    let sub_prop = short_rep
        .proposals
        .iter()
        .find(|p| matches!(p.action_payload, ProposalAction::ApprovedSubstituteSwap { .. }))
        .expect("substitute swap proposal");
    assert_eq!(sub_prop.required_human_roles, vec![Role::Engineer]);

    // Buyer and Planner MUST be denied Unauthorized on ApprovedSubstituteSwap!
    assert!(matches!(
        queue.approve(&store, &sub_prop.id, &buyer, None),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(matches!(
        queue.approve(&store, &sub_prop.id, &planner, None),
        Err(ErpError::Unauthorized { .. })
    ));
    // Engineer succeeds; Buyer STILL cannot execute even after Engineer approves!
    queue
        .approve(&store, &sub_prop.id, &engineer, Some("ECO OK".into()))
        .unwrap();
    assert!(matches!(
        queue.execute(&store, &sub_prop.id, &buyer),
        Err(ErpError::Unauthorized { .. })
    ));
    queue.execute(&store, &sub_prop.id, &engineer).unwrap();

    // (b) Invoice Match PostApInvoice requires ONLY Role::Accountant (Permission::PostInvoice + PostJournal).
    let po_de = build_received_po(
        "PO-SOD-DE-1",
        "DE01",
        "DE-01",
        "V-ANTRIEB-DE",
        Currency::EUR,
        "VT-SLIPRING-8P",
        dec("4"),
        dec("400.00"),
        &store,
    );
    let de_inv = sample_de_tax_invoice(
        "INV-SOD-01",
        "PO-SOD-DE-1",
        "VT-SLIPRING-8P",
        dec("4"),
        dec("400.00"),
    );
    let edi_wire = Edi810::from_tax_invoice(&de_inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .unwrap();
    let mut vmap = BTreeMap::new();
    vmap.insert("DE123456789".to_string(), VendorId::new("V-ANTRIEB-DE"));
    let inv_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: MatchTolerance::strict(),
            payload: IncomingInvoicePayload::EdiX12_810(edi_wire),
            purchase_orders: vec![po_de],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: vmap,
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    assert!(inv_rep.approved_for_posting_proposal);
    assert_eq!(inv_rep.proposal.required_human_roles, vec![Role::Accountant]);

    // Buyer MUST be denied Unauthorized (Segregation of Duties)!
    assert!(matches!(
        queue.approve(&store, &inv_rep.proposal.id, &buyer, None),
        Err(ErpError::Unauthorized { .. })
    ));
    queue
        .approve(&store, &inv_rep.proposal.id, &accountant, Some("AP OK".into()))
        .unwrap();
    assert!(matches!(
        queue.execute(&store, &inv_rep.proposal.id, &buyer),
        Err(ErpError::Unauthorized { .. })
    ));
    queue
        .execute(&store, &inv_rep.proposal.id, &accountant)
        .unwrap();
}

#[test]
fn rt4_p0_10_cross_instance_duplicate_propose_cannot_resurrect_rejected() {
    let store = InMemoryEventStore::new();
    let agent = agent_actor("US01");
    let engineer = human_actor("eva-eng", vec![Role::Engineer], vec!["US01"]);

    let mut q1 = ApprovalQueue::new();
    q1.propose(
        &store,
        &agent,
        ProposalRequest {
            id: Some("PROP-RESURRECT".into()),
            copilot_kind: CopilotKind::ShortageReschedule,
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            title: "Original Eng Proposal".into(),
            summary: "Requires Engineer".into(),
            severity: ProposalSeverity::High,
            required_human_roles: vec![Role::Engineer],
            evidence: serde_json::json!({}),
            action_payload: ProposalAction::DraftPo {
                po_id: "PO-RES-1".into(),
                vendor_id: VendorId::new("V-1"),
                part_id: PartId::new("P-1"),
                description: "Test".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("10"),
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                needed_by: d(2026, 6, 1),
                lead_days: 5,
                expedite: false,
            },
        },
    )
    .unwrap();
    q1.reject(&store, "PROP-RESURRECT", &engineer, "Unsafe change")
        .unwrap();

    // Fresh queue instance attempts to resurrect PROP-RESURRECT with downgraded Buyer role -> REJECTED!
    let mut q2 = ApprovalQueue::new();
    let dup_err = q2
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-RESURRECT".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Resurrected Proposal".into(),
                summary: "Downgraded to Buyer".into(),
                severity: ProposalSeverity::Info,
                required_human_roles: vec![Role::Buyer],
                evidence: serde_json::json!({}),
                action_payload: ProposalAction::DraftPo {
                    po_id: "PO-RES-1".into(),
                    vendor_id: VendorId::new("V-1"),
                    part_id: PartId::new("P-1"),
                    description: "Test".into(),
                    quantity: dec("1"),
                    unit: Unit::Ea,
                    unit_price: dec("10"),
                    currency: Currency::USD,
                    functional_currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                    needed_by: d(2026, 6, 1),
                    lead_days: 5,
                    expedite: false,
                },
            },
        )
        .expect_err("cross-instance duplicate proposal ID must be rejected");
    assert!(matches!(dup_err, ErpError::Validation(ref m) if m.contains("duplicate proposal id")));

    // Defense-in-depth: even if a raw forged `copilot.proposed` event is appended directly to store,
    // `ApprovalQueue::replay` MUST ignore it and preserve Rejected + [Role::Engineer]!
    let mut forged = q1.get("PROP-RESURRECT").unwrap().clone();
    forged.status = ProposalStatus::PendingApproval;
    forged.required_human_roles = vec![Role::Buyer];
    let forged_ev = bomcad_erp_core::EventEnvelope::new(
        CompanyCode::new("US01"),
        Some(PlantId::new("US-01")),
        "attacker",
        "forged",
        bomcad_copilots::AGGREGATE_TYPE,
        "PROP-RESURRECT",
        bomcad_copilots::EVENT_PROPOSED,
        serde_json::to_value(&forged).unwrap(),
    );
    store.append(&[forged_ev]).unwrap();

    let replayed = ApprovalQueue::replay(&store).unwrap();
    let p = replayed.get("PROP-RESURRECT").unwrap();
    assert_eq!(p.status, ProposalStatus::Rejected);
    assert_eq!(p.required_human_roles, vec![Role::Engineer]);
}

#[test]
fn rt4_p1_01_real_ap_posting_sap_repair_events_and_operations_projection() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let admin = Actor::system_admin("ops-admin");
    let accountant = human_actor("claire-acct", vec![Role::Accountant], vec!["DE01"]);

    // 1. PostApInvoice execution MUST write real `journal.posted` AND `po.invoice_matched` events!
    let po_de = build_received_po(
        "PO-REAL-AP-1",
        "DE01",
        "DE-01",
        "V-ANTRIEB-DE",
        Currency::EUR,
        "VT-SLIPRING-8P",
        dec("5"),
        dec("300.00"),
        &store,
    );
    let de_inv = sample_de_tax_invoice(
        "INV-REAL-AP-1",
        "PO-REAL-AP-1",
        "VT-SLIPRING-8P",
        dec("5"),
        dec("300.00"),
    );
    let edi_wire = Edi810::from_tax_invoice(&de_inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .unwrap();
    let mut vmap = BTreeMap::new();
    vmap.insert("DE123456789".to_string(), VendorId::new("V-ANTRIEB-DE"));
    let inv_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: MatchTolerance::strict(),
            payload: IncomingInvoicePayload::EdiX12_810(edi_wire),
            purchase_orders: vec![po_de],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: vmap,
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    queue
        .approve(&store, &inv_rep.proposal.id, &accountant, Some("Post AP".into()))
        .unwrap();
    let exec_ap = queue
        .execute(&store, &inv_rep.proposal.id, &accountant)
        .unwrap();
    assert_eq!(exec_ap.execution_result.as_ref().unwrap()["status"], "posted");

    // Verify real `journal.posted` in store & balanced GL trial balance!
    let je_events = store
        .query(&EventFilter {
            event_type: Some("journal.posted".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(
        je_events
            .iter()
            .any(|e| e.aggregate_id == "JE-INV-V-ANTRIEB-DE-INV-REAL-AP-1"),
        "PostApInvoice must emit real vendor-scoped journal.posted event"
    );
    let tb = bomcad_finance::FinanceEngine::default()
        .trial_balance(&store, &CompanyCode::new("DE01"), d(2026, 4, 30))
        .unwrap();
    assert_eq!(tb.total_debits, tb.total_credits);
    assert!(tb.total_debits >= dec("1500.00"));

    // Verify real `po.invoice_matched` updated PO to PoStatus::Invoiced!
    let po_replayed = PurchaseOrder::replay_from_store(&store, "PO-REAL-AP-1").unwrap();
    assert_eq!(po_replayed.status, bomcad_procure::PoStatus::Invoiced);
    assert_eq!(po_replayed.lines[0].invoiced_qty, dec("5"));

    // 2. SAP Repair execution emits real `sap.*` + `sto.created` domain mutation events (not no-op stub!)
    let dirty_snapshot = build_dirty_three_entity_sap_snapshot();
    let before_report = federate_and_audit(&dirty_snapshot, &InMemoryEventStore::new()).unwrap();
    let sap_rep =
        run_sap_repair_copilot(&before_report, &dirty_snapshot, &mut queue, &store, &agent)
            .unwrap();
    let mut ids = Vec::new();
    for p in &sap_rep.proposals {
        queue
            .approve(&store, &p.id, &admin, Some("Apply SAP repair".into()))
            .unwrap();
        ids.push(p.id.clone());
    }
    let (executed_sap, verification) = bomcad_copilots::execute_and_apply_sap_repairs(
        &mut queue,
        &store,
        &admin,
        &ids,
        &dirty_snapshot,
    )
    .unwrap();
    assert_eq!(verification.anomalies_after, 0);
    for ex in &executed_sap {
        let res = ex.execution_result.as_ref().unwrap();
        assert_ne!(
            res["status"], "approved_for_snapshot_repair",
            "SAP repair action must emit real domain mutation, not no-op stub"
        );
        assert!(res.get("domain_event_id").is_some());
    }

    // 3. Also execute a BlockInvoiceException + ApprovedSubstituteSwap and verify CopilotOperationsProjection!
    let bad_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: MatchTolerance::strict(),
            payload: IncomingInvoicePayload::EdiX12_810("BAD-X12".into()),
            purchase_orders: vec![],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: BTreeMap::new(),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    queue
        .approve(&store, &bad_rep.proposal.id, &accountant, Some("Quarantine".into()))
        .unwrap();
    queue
        .execute(&store, &bad_rep.proposal.id, &accountant)
        .unwrap();

    let ops_proj = bomcad_copilots::CopilotOperationsProjection::replay(&store).unwrap();
    assert!(
        !ops_proj.stock_transfers.is_empty(),
        "sto.created events must be projected into CopilotOperationsProjection"
    );
    assert!(
        !ops_proj.blocked_invoices.is_empty(),
        "ap.invoice_blocked events must be projected into CopilotOperationsProjection"
    );
    assert_eq!(
        ops_proj.sap_repairs.len(),
        7,
        "all 7 executed SAP repair actions must emit and project domain mutation events"
    );
}

#[test]
fn rt4_p2_p0_04_ubl_xml_price_base_quantity_division_overflow_does_not_panic() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let po_de = build_received_po(
        "PO-UBL-OVF-1",
        "DE01",
        "DE-01",
        "V-ANTRIEB-DE",
        Currency::EUR,
        "PART-1",
        dec("1"),
        dec("100.00"),
        &store,
    );

    let hostile_ubl = r#"<?xml version="1.0" encoding="UTF-8"?>
<ubl:Invoice xmlns:ubl="urn:oasis:names:specification:ubl:schema:xsd:Invoice-2"
             xmlns:cac="urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2"
             xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2">
  <cbc:ID>INV-UBL-DIV-OVF</cbc:ID>
  <cbc:IssueDate>2026-04-15</cbc:IssueDate>
  <cbc:DocumentCurrencyCode>EUR</cbc:DocumentCurrencyCode>
  <cac:OrderReference><cbc:ID>PO-UBL-OVF-1</cbc:ID></cac:OrderReference>
  <cac:InvoiceLine>
    <cbc:ID>1</cbc:ID>
    <cbc:InvoicedQuantity unitCode="C62">1</cbc:InvoicedQuantity>
    <cbc:LineExtensionAmount currencyID="EUR">100.00</cbc:LineExtensionAmount>
    <cac:Item><cbc:Name>PART-1</cbc:Name></cac:Item>
    <cac:Price>
      <cbc:PriceAmount currencyID="EUR">1000000000000000000000000000</cbc:PriceAmount>
      <cbc:BaseQuantity unitCode="C62">0.000001</cbc:BaseQuantity>
    </cac:Price>
  </cac:InvoiceLine>
</ubl:Invoice>"#;

    let report = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: MatchTolerance::strict(),
            payload: IncomingInvoicePayload::XRechnungUblXml(hostile_ubl.as_bytes().to_vec()),
            purchase_orders: vec![po_de],
            po_id_hint: Some("PO-UBL-OVF-1".into()),
            vendor_id_override: Some(VendorId::new("V-ANTRIEB-DE")),
            vendor_tax_id_map: BTreeMap::new(),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("hostile UBL division overflow must return structured blocked report without panic");

    assert!(!report.approved_for_posting_proposal);
    assert!(matches!(
        report.proposal.action_payload,
        ProposalAction::BlockInvoiceException { .. }
    ));
}

#[test]
fn rt3_p2_010_shortage_copilot_and_approval_queue_enforce_sto_source_company_scope() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();

    let us_only_agent = agent_actor("US01");
    let global_agent = global_agent_actor();
    let planner_us_only = human_actor("planner-us", vec![Role::Planner], vec!["US01"]);
    let planner_de_only = human_actor("planner-de", vec![Role::Planner], vec!["DE01"]);
    let planner_both = human_actor("planner-both", vec![Role::Planner], vec!["US01", "DE01"]);

    let mrp_input = MrpInput {
        planning_date: d(2026, 4, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-STD"),
        parts: vec![MrpPart {
            part_id: PartId::new("VT-MOTOR-STD"),
            plant: PlantId::new("US-01"),
            lead_days: 20,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: dec("800.00"),
        }],
        bom_edges: vec![],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: vec![],
        independent_demands: vec![IndependentDemand {
            id: "SO-SCOPE-1".into(),
            part_id: PartId::new("VT-MOTOR-STD"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: d(2026, 4, 10),
            qty: dec("5"),
        }],
    };
    let foreign_opt = CrossPlantStockOption {
        from_company: CompanyCode::new("DE01"),
        from_plant: PlantId::new("DE-01"),
        from_storage_location: StorageLocation::new("FG01"),
        to_storage_location: StorageLocation::new("RAW1"),
        part_id: PartId::new("VT-MOTOR-STD"),
        available_qty: dec("25"),
        unit: Unit::Ea,
        transit_working_days: 2,
        transfer_cost_per_unit: dec("35.00"),
        currency: Currency::USD,
    };

    // 1. US01-only agent running shortage copilot MUST NOT see or propose DE01 stock!
    let scoped_rep = run_shortage_copilot(
        &ShortageCopilotRequest {
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            functional_currency: Currency::USD,
            mrp_input: mrp_input.clone(),
            baseline_mrp: None,
            aps_config: None,
            cross_plant_options: vec![foreign_opt.clone()],
            expedite_options: vec![],
            substitute_candidates: vec![],
            fit_options: None,
        },
        &mut queue,
        &store,
        &us_only_agent,
    )
    .unwrap();
    assert!(
        !scoped_rep
            .proposals
            .iter()
            .any(|p| matches!(p.action_payload, ProposalAction::IntercompanySto { .. })),
        "US01-only actor must not receive IntercompanySto proposals reading DE01 stock"
    );

    // 2. Direct ApprovalQueue::propose of DE01 -> US01 STO by US01-only agent MUST be Unauthorized!
    let sto_req = ProposalRequest {
        id: Some("PROP-STO-SCOPE-CHECK".into()),
        copilot_kind: CopilotKind::ShortageReschedule,
        company: CompanyCode::new("US01"),
        plant: Some(PlantId::new("US-01")),
        title: "Cross-company STO DE01 -> US01".into(),
        summary: "Transfer 5 EA from DE01/DE-01 to US01/US-01".into(),
        severity: ProposalSeverity::High,
        required_human_roles: vec![Role::Planner],
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::IntercompanySto {
            sto_id: "STO-DE01-US01-SCOPE".into(),
            from_company: CompanyCode::new("DE01"),
            from_plant: PlantId::new("DE-01"),
            from_storage_location: StorageLocation::new("FG01"),
            to_company: CompanyCode::new("US01"),
            to_plant: PlantId::new("US-01"),
            to_storage_location: StorageLocation::new("RAW1"),
            part_id: PartId::new("VT-MOTOR-STD"),
            quantity: dec("5"),
            unit: Unit::Ea,
            estimated_lead_days: 2,
            transfer_cost_per_unit: dec("35.00"),
            currency: Currency::USD,
        },
    };
    assert!(matches!(
        queue.propose(&store, &us_only_agent, sto_req.clone()),
        Err(ErpError::Unauthorized { .. })
    ));

    // 3. Global agent proposes the STO; single-company planners MUST be rejected on approve AND execute!
    let prop = queue.propose(&store, &global_agent, sto_req).unwrap();
    assert!(matches!(
        queue.approve(&store, &prop.id, &planner_us_only, None),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(matches!(
        queue.approve(&store, &prop.id, &planner_de_only, None),
        Err(ErpError::Unauthorized { .. })
    ));

    // Dual-scope planner approves; US01-only and DE01-only planners STILL cannot execute!
    queue
        .approve(&store, &prop.id, &planner_both, Some("Both entities authorized".into()))
        .unwrap();
    assert!(matches!(
        queue.execute(&store, &prop.id, &planner_us_only),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(matches!(
        queue.execute(&store, &prop.id, &planner_de_only),
        Err(ErpError::Unauthorized { .. })
    ));
    let executed = queue.execute(&store, &prop.id, &planner_both).unwrap();
    assert_eq!(executed.status, ProposalStatus::Executed);
}

#[test]
fn rt4_p2_p1_04_post_ap_invoice_multi_company_shared_po_and_rejects_missing_po() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let admin = Actor::system_admin("po-setup");
    let accountant_us = human_actor("acct-us", vec![Role::Accountant], vec!["US01"]);

    // 1. Draft & receive PO-SHARED-100 in US01, AND draft PO-SHARED-100 in DE01 in the SAME store!
    let po_us = build_received_po(
        "PO-SHARED-100",
        "US01",
        "US-01",
        "V-US-PARTS",
        Currency::USD,
        "VT-BEARING-6208",
        dec("10"),
        dec("50.00"),
        &store,
    );
    let _po_de = PurchaseOrder::draft(
        "PO-SHARED-100",
        CompanyCode::new("DE01"),
        PlantId::new("DE-01"),
        VendorId::new("V-DE-PARTS"),
        Currency::EUR,
        Currency::EUR,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("VT-BEARING-6208"),
            description: "DE Bearing".into(),
            ordered_qty: dec("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("45.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: Some(d(2026, 4, 20)),
        }],
        &admin,
        &store,
        "po-setup",
    )
    .unwrap();

    // Build US01 X12 810 invoice for PO-SHARED-100
    let mut us_inv = sample_de_tax_invoice(
        "INV-SHARED-US-1",
        "PO-SHARED-100",
        "VT-BEARING-6208",
        dec("10"),
        dec("50.00"),
    );
    us_inv.company = CompanyCode::new("US01");
    us_inv.currency = Currency::USD;
    us_inv.lines[0].tax_rate = Decimal::ZERO;
    us_inv.lines[0].tax_amount = Decimal::ZERO;
    us_inv.tax_total = Decimal::ZERO;
    us_inv.grand_total = us_inv.subtotal;
    let edi_wire = Edi810::from_tax_invoice(&us_inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .unwrap();

    let rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            functional_currency: Currency::USD,
            posting_date: d(2026, 4, 15),
            tolerance: MatchTolerance::strict(),
            payload: IncomingInvoicePayload::EdiX12_810(edi_wire.clone()),
            purchase_orders: vec![po_us],
            po_id_hint: None,
            vendor_id_override: Some(VendorId::new("V-US-PARTS")),
            vendor_tax_id_map: BTreeMap::from([(
                "DE123456789".into(),
                VendorId::new("V-US-PARTS"),
            )]),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    assert!(rep.approved_for_posting_proposal);

    queue
        .approve(&store, &rep.proposal.id, &accountant_us, Some("Post US01 AP".into()))
        .unwrap();
    let exec = queue
        .execute(&store, &rep.proposal.id, &accountant_us)
        .expect("PostApInvoice must resolve PO-SHARED-100 scoped to US01 without multi-company ambiguity");
    assert_eq!(exec.status, ProposalStatus::Executed);

    // US01 PO-SHARED-100 is now Invoiced, while DE01 PO-SHARED-100 remains untouched Draft!
    let us_replayed =
        PurchaseOrder::replay_from_store_for_company(&store, &CompanyCode::new("US01"), "PO-SHARED-100")
            .unwrap();
    let de_replayed =
        PurchaseOrder::replay_from_store_for_company(&store, &CompanyCode::new("DE01"), "PO-SHARED-100")
            .unwrap();
    assert_eq!(us_replayed.status, bomcad_procure::PoStatus::Invoiced);
    assert_eq!(de_replayed.status, bomcad_procure::PoStatus::Draft);

    // 2. Missing / forged PO bypass regression (RT-4 stub removal):
    //    If a PostApInvoice proposal targets a PO that does NOT exist in EventStore,
    //    execute MUST fail with ErpError::NotFound and post ZERO GL journals!
    let empty_store = InMemoryEventStore::new();
    let mut forged_queue = ApprovalQueue::new();
    let fake_po_store = InMemoryEventStore::new();
    let unpersisted_po = build_received_po(
        "PO-GHOST-999",
        "US01",
        "US-01",
        "V-US-PARTS",
        Currency::USD,
        "VT-BEARING-6208",
        dec("10"),
        dec("50.00"),
        &fake_po_store,
    );
    let mut ghost_inv = us_inv;
    ghost_inv.invoice_id = "INV-GHOST-999".into();
    ghost_inv.buyer_reference = Some("PO-GHOST-999".into());
    ghost_inv.reference_po = Some("PO-GHOST-999".into());
    let ghost_edi = Edi810::from_tax_invoice(&ghost_inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .unwrap();
    let ghost_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            functional_currency: Currency::USD,
            posting_date: d(2026, 4, 15),
            tolerance: MatchTolerance::strict(),
            payload: IncomingInvoicePayload::EdiX12_810(ghost_edi),
            purchase_orders: vec![unpersisted_po],
            po_id_hint: None,
            vendor_id_override: Some(VendorId::new("V-US-PARTS")),
            vendor_tax_id_map: BTreeMap::from([(
                "DE123456789".into(),
                VendorId::new("V-US-PARTS"),
            )]),
            fx_rate_override: None,
        },
        &mut forged_queue,
        &empty_store,
        &agent,
    )
    .unwrap();
    assert!(ghost_rep.approved_for_posting_proposal);
    forged_queue
        .approve(&empty_store, &ghost_rep.proposal.id, &accountant_us, None)
        .unwrap();
    let ghost_err = forged_queue
        .execute(&empty_store, &ghost_rep.proposal.id, &accountant_us)
        .expect_err("PostApInvoice against PO absent from EventStore must fail, never blind-post GL");
    assert!(
        matches!(ghost_err, ErpError::NotFound(_)),
        "expected ErpError::NotFound for unpersisted PO, got {ghost_err:?}"
    );
    let posted_jes = empty_store
        .query(&EventFilter {
            event_type: Some("journal.posted".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(
        posted_jes.is_empty(),
        "forged/missing PO must post zero journal.posted events"
    );
}

#[test]
fn rt4_p2_p0_02_queue_rejects_excessive_evidence_tolerance_override() {
    use bomcad_erp_core::{accounts, FiscalPeriod, JournalEntry, JournalLine, Money};

    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let accountant = human_actor("acct-cap", vec![Role::Accountant], vec!["US01"]);

    let po = build_received_po(
        "PO-TOL-CAP-01",
        "US01",
        "US-01",
        "V-US-PARTS",
        Currency::USD,
        "VT-MTR-IEC132",
        dec("4"),
        dec("950.00"),
        &store,
    );

    // Craft an overbilled 10x invoice (qty=40 vs 4 received) and embed an abusive 1000% tolerance
    // in `proposal.evidence["tolerance"]` directly.
    let overbill_vi = bomcad_procure::VendorInvoice {
        invoice_id: "INV-OVERBILL-CAP".into(),
        company: CompanyCode::new("US01"),
        vendor_id: VendorId::new("V-US-PARTS"),
        po_id: po.id.clone(),
        invoice_date: d(2026, 6, 3),
        posting_date: d(2026, 6, 3),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![bomcad_procure::VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("VT-MTR-IEC132"),
            invoiced_qty: dec("40"),
            invoiced_unit_price: dec("950.00"),
            invoiced_amount: Some(dec("38000.00")),
        }],
    };
    let preview_je = JournalEntry {
        id: "JE-OVERBILL-PREVIEW".into(),
        company: CompanyCode::new("US01"),
        posting_date: d(2026, 6, 3),
        document_date: d(2026, 6, 3),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "INV-OVERBILL-CAP".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "agent".into(),
        lines: vec![
            JournalLine::debit(accounts::GR_IR_CLEARING, dec("3800.00"), Currency::USD, "GR/IR"),
            JournalLine::debit(accounts::PURCHASE_PRICE_VARIANCE, dec("34200.00"), Currency::USD, "PPV"),
            JournalLine::credit(accounts::ACCOUNTS_PAYABLE, dec("38000.00"), Currency::USD, "AP"),
        ],
    };

    let prop = queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-ABUSE-TOL".into()),
                copilot_kind: CopilotKind::InvoiceThreeWayMatch,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Abusive 10x overbill".into(),
                summary: "Embedded tolerance bypass attempt".into(),
                severity: ProposalSeverity::High,
                required_human_roles: vec![Role::Accountant],
                evidence: serde_json::json!({
                    "tolerance": {
                        "qty_pct": "100",
                        "price_pct": "0.05",
                        "abs_amount": "50000.00"
                    }
                }),
                action_payload: ProposalAction::PostApInvoice {
                    invoice_id: "INV-OVERBILL-CAP".into(),
                    po_id: po.id,
                    vendor_id: VendorId::new("V-US-PARTS"),
                    format: "edi-x12-810".into(),
                    total_invoice_amount: Money::new(dec("38000.00"), Currency::USD),
                    total_gr_ir_amount: Money::new(dec("3800.00"), Currency::USD),
                    total_ppv: Money::new(dec("34200.00"), Currency::USD),
                    fiscal_uuid: None,
                    journal_entry_preview: Box::new(preview_je),
                    vendor_invoice: Box::new(overbill_vi),
                },
            },
        )
        .unwrap();

    queue.approve(&store, &prop.id, &accountant, None).unwrap();
    let exec_err = queue
        .execute(&store, &prop.id, &accountant)
        .expect_err("ApprovalQueue::execute must reject embedded tolerances exceeding AP policy caps");
    assert!(
        matches!(exec_err, ErpError::Validation(_)),
        "expected ErpError::Validation for excessive tolerance cap, got {exec_err:?}"
    );
    let posted_jes = store
        .query(&EventFilter {
            event_type: Some("journal.posted".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(
        posted_jes.iter().all(|e| e.aggregate_id != "JE-OVERBILL-PREVIEW"),
        "overbilled AP journal must not be posted"
    );
}

#[test]
fn regression_rt4_p3_p0_01_approval_queue_blocks_cross_company_sap_repairs_and_auditor_bypass() {
    use bomcad_copilots::{
        CounterpartyOrderLineSpec, EVENT_APPROVED, EVENT_PROPOSED, IntercompanyAlignSide,
        SapTargetSystem,
    };
    use bomcad_sap_bridge::RescueTransferLeg;

    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let global_agent = global_agent_actor();
    let admin = Actor::system_admin("global-admin");

    let buyer_mx = Actor {
        id: "buyer-mx".into(),
        display_name: "MX Buyer".into(),
        roles: vec![Role::Buyer],
        allowed_companies: vec![CompanyCode::new("MX01")],
        allowed_plants: vec![PlantId::new("MX-01")],
    };
    let buyer_us = Actor {
        id: "buyer-us".into(),
        display_name: "US Buyer".into(),
        roles: vec![Role::Buyer],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    };
    let auditor_us = Actor {
        id: "auditor-us".into(),
        display_name: "US Auditor".into(),
        roles: vec![Role::Auditor],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    };
    let agent_auditor = Actor {
        id: "agent-auditor".into(),
        display_name: "Agent+Auditor".into(),
        roles: vec![Role::Agent, Role::Auditor],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![PlantId::new("US-01")],
    };
    let eng_de = Actor {
        id: "eng-de".into(),
        display_name: "DE Engineer".into(),
        roles: vec![Role::Engineer],
        allowed_companies: vec![CompanyCode::new("DE01")],
        allowed_plants: vec![PlantId::new("DE-01")],
    };

    // 1) MX01-only Buyer cannot propose, approve, or execute RescueB1Stockout draining US01/US-01!
    let rescue_req = ProposalRequest {
        id: Some("PROP-RESCUE-ESCAPE".into()),
        copilot_kind: CopilotKind::SapDirtyDataRepair,
        company: CompanyCode::new("MX01"),
        plant: Some(PlantId::new("MX-01")),
        title: "Rescue MX01 from US01".into(),
        summary: "Drain US01/US-01 stock to MX01/MX-01".into(),
        severity: ProposalSeverity::High,
        required_human_roles: vec![Role::Buyer, Role::Planner],
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::RescueB1Stockout {
            b1_company: CompanyCode::new("MX01"),
            b1_plant: PlantId::new("MX-01"),
            b1_doc_num: "B1-SO-500".into(),
            customer_code: "C-MX-1".into(),
            canonical_part_id: PartId::new("VT-MTR-100"),
            b1_item_code: "MX-MTR-100".into(),
            shortfall_qty: dec("5"),
            rescued_qty: dec("5"),
            unit: Unit::Ea,
            legs: vec![RescueTransferLeg {
                from_company: CompanyCode::new("US01"),
                from_plant: PlantId::new("US-01"),
                from_storage_location: StorageLocation::new("FG01"),
                to_company: CompanyCode::new("MX01"),
                to_plant: PlantId::new("MX-01"),
                to_warehouse: StorageLocation::new("WH01"),
                canonical_part_id: PartId::new("VT-MTR-100"),
                b1_item_code: "MX-MTR-100".into(),
                transfer_qty: dec("5"),
                unit: Unit::Ea,
                donor_unrestricted_before: dec("20"),
                donor_safety_stock: dec("5"),
                estimated_lead_days: 3,
            }],
        },
    };
    assert!(matches!(
        queue.propose(&store, &buyer_mx, rescue_req.clone()),
        Err(ErpError::Unauthorized { .. })
    ));
    let rescue_prop = queue.propose(&store, &global_agent, rescue_req).unwrap();
    assert!(matches!(
        queue.approve(&store, &rescue_prop.id, &buyer_mx, None),
        Err(ErpError::Unauthorized { .. })
    ));
    queue.approve(&store, &rescue_prop.id, &admin, None).unwrap();
    assert!(matches!(
        queue.execute(&store, &rescue_prop.id, &buyer_mx),
        Err(ErpError::Unauthorized { .. })
    ));

    // 2) US01-only Buyer cannot propose, approve, or execute CreateCounterpartyOrder targeting DE01!
    let cp_req = ProposalRequest {
        id: Some("PROP-CP-ESCAPE".into()),
        copilot_kind: CopilotKind::SapDirtyDataRepair,
        company: CompanyCode::new("US01"),
        plant: Some(PlantId::new("US-01")),
        title: "Counterparty in DE01".into(),
        summary: "Cross-company counterparty order".into(),
        severity: ProposalSeverity::High,
        required_human_roles: vec![Role::Buyer],
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::CreateCounterpartyOrder {
            source_system: SapTargetSystem::S4Hana,
            source_company: CompanyCode::new("US01"),
            source_doc_num: "SO-US-99".into(),
            target_system: SapTargetSystem::BusinessOne,
            target_company: CompanyCode::new("DE01"),
            target_plant: Some(PlantId::new("DE-01")),
            counterparty_doc_num: "PO-DE-99".into(),
            partner_code: "V-US01".into(),
            currency: Currency::EUR,
            doc_date: d(2026, 4, 15),
            due_date: Some(d(2026, 4, 30)),
            lines: vec![CounterpartyOrderLineSpec {
                line_no: 10,
                canonical_part_id: PartId::new("P-1"),
                target_item_code: "P-1".into(),
                quantity: dec("2"),
                unit_price: dec("100.00"),
                net_value: dec("200.00"),
                unit: "EA".into(),
                warehouse_or_plant: "DE-01".into(),
            }],
        },
    };
    assert!(matches!(
        queue.propose(&store, &buyer_us, cp_req.clone()),
        Err(ErpError::Unauthorized { .. })
    ));
    let cp_prop = queue.propose(&store, &global_agent, cp_req).unwrap();
    assert!(matches!(
        queue.approve(&store, &cp_prop.id, &buyer_us, None),
        Err(ErpError::Unauthorized { .. })
    ));
    queue.approve(&store, &cp_prop.id, &admin, None).unwrap();
    assert!(matches!(
        queue.execute(&store, &cp_prop.id, &buyer_us),
        Err(ErpError::Unauthorized { .. })
    ));

    // 3) Same cross-company & domain permission checks on FixSapUom, BreakSapBomCycle, AlignIntercompanyPrice!
    let uom_req = ProposalRequest {
        id: Some("PROP-UOM-DE".into()),
        copilot_kind: CopilotKind::SapDirtyDataRepair,
        company: CompanyCode::new("US01"),
        plant: None,
        title: "Fix DE01 UoM".into(),
        summary: "Cross-company UoM fix".into(),
        severity: ProposalSeverity::Warning,
        required_human_roles: vec![Role::Buyer, Role::Engineer],
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::FixSapUom {
            target_system: SapTargetSystem::S4Hana,
            company: CompanyCode::new("DE01"),
            table: "MARA".into(),
            record_key: "MARA:P-1".into(),
            part_id: "P-1".into(),
            field: "MEINS".into(),
            invalid_uom: "PCSX".into(),
            standardized_uom: "EA".into(),
            parent_part: None,
            bom_id: None,
        },
    };
    assert!(matches!(
        queue.propose(&store, &buyer_us, uom_req.clone()),
        Err(ErpError::Unauthorized { .. })
    ));
    let uom_prop = queue.propose(&store, &global_agent, uom_req).unwrap();
    // DE Engineer lacks ManageMasterData AND US01 header scope -> must be denied!
    assert!(matches!(
        queue.approve(&store, &uom_prop.id, &eng_de, None),
        Err(ErpError::Unauthorized { .. })
    ));

    let cyc_req = ProposalRequest {
        id: Some("PROP-CYC-DE".into()),
        copilot_kind: CopilotKind::SapDirtyDataRepair,
        company: CompanyCode::new("US01"),
        plant: None,
        title: "Break DE01 BOM cycle".into(),
        summary: "Cross-company cycle break".into(),
        severity: ProposalSeverity::Critical,
        required_human_roles: vec![Role::Buyer, Role::Engineer],
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::BreakSapBomCycle {
            target_system: SapTargetSystem::S4Hana,
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            cycle_path: vec!["A".into(), "B".into(), "A".into()],
            edge_parent: "B".into(),
            edge_child: "A".into(),
            bom_id: Some("BOM-1".into()),
        },
    };
    assert!(matches!(
        queue.propose(&store, &buyer_us, cyc_req.clone()),
        Err(ErpError::Unauthorized { .. })
    ));
    let cyc_prop = queue.propose(&store, &global_agent, cyc_req).unwrap();
    let global_buyer = Actor {
        id: "global-buyer".into(),
        display_name: "Global Buyer".into(),
        roles: vec![Role::Buyer],
        allowed_companies: vec![],
        allowed_plants: vec![],
    };
    // Global Buyer lacks Permission::ApproveEco -> must be denied on BreakSapBomCycle!
    assert!(matches!(
        queue.approve(&store, &cyc_prop.id, &global_buyer, None),
        Err(ErpError::Unauthorized { .. })
    ));

    let ic_price_req = ProposalRequest {
        id: Some("PROP-IC-PRICE-ESCAPE".into()),
        copilot_kind: CopilotKind::SapDirtyDataRepair,
        company: CompanyCode::new("US01"),
        plant: Some(PlantId::new("US-01")),
        title: "Align IC price across US01/DE01".into(),
        summary: "Cross-company price align".into(),
        severity: ProposalSeverity::Critical,
        required_human_roles: vec![Role::Buyer],
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::AlignIntercompanyPrice {
            b1_company: CompanyCode::new("US01"),
            b1_po_doc_num: "PO-1".into(),
            s4_company: CompanyCode::new("DE01"),
            s4_so_vbeln: "SO-1".into(),
            part_id: "P-1".into(),
            b1_item_code: "P-1".into(),
            current_b1_unit_price: dec("90.00"),
            b1_currency: Currency::USD,
            target_unit_price: dec("100.00"),
            s4_currency: Currency::USD,
            align_side: IntercompanyAlignSide::AlignB1ToS4,
        },
    };
    assert!(matches!(
        queue.propose(&store, &buyer_us, ic_price_req),
        Err(ErpError::Unauthorized { .. })
    ));

    // 4) Read-only Role::Auditor MUST be rejected in required_human_roles AND on approve/execute!
    let sto_auditor_req = ProposalRequest {
        id: Some("PROP-AUDITOR-BYPASS".into()),
        copilot_kind: CopilotKind::ShortageReschedule,
        company: CompanyCode::new("US01"),
        plant: Some(PlantId::new("US-01")),
        title: "STO with Auditor role".into(),
        summary: "Attempt to allow read-only auditor approval".into(),
        severity: ProposalSeverity::High,
        required_human_roles: vec![Role::Auditor],
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::IntercompanySto {
            sto_id: "STO-AUD-1".into(),
            from_company: CompanyCode::new("US01"),
            from_plant: PlantId::new("US-01"),
            from_storage_location: StorageLocation::new("FG01"),
            to_company: CompanyCode::new("US01"),
            to_plant: PlantId::new("US-01"),
            to_storage_location: StorageLocation::new("RAW1"),
            part_id: PartId::new("P-1"),
            quantity: dec("2"),
            unit: Unit::Ea,
            estimated_lead_days: 1,
            transfer_cost_per_unit: dec("10.00"),
            currency: Currency::USD,
        },
    };
    assert!(matches!(
        queue.propose(&store, &global_agent, sto_auditor_req),
        Err(ErpError::Validation(_))
    ));

    // Even if a forged legacy proposal event in EventStore lists Role::Auditor in required_human_roles,
    // verify_human_authority MUST still deny both Role::Auditor and [Role::Agent, Role::Auditor]!
    let forged_prop = bomcad_copilots::ApprovalProposal {
        id: "PROP-FORGED-AUDITOR".into(),
        copilot_kind: CopilotKind::ShortageReschedule,
        company: CompanyCode::new("US01"),
        plant: Some(PlantId::new("US-01")),
        title: "Forged legacy auditor proposal".into(),
        summary: "Legacy event test".into(),
        severity: ProposalSeverity::High,
        required_human_roles: vec![Role::Auditor],
        proposed_by_actor: global_agent.id.clone(),
        proposed_at: chrono::Utc::now(),
        status: ProposalStatus::PendingApproval,
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::IntercompanySto {
            sto_id: "STO-AUD-FORGED".into(),
            from_company: CompanyCode::new("US01"),
            from_plant: PlantId::new("US-01"),
            from_storage_location: StorageLocation::new("FG01"),
            to_company: CompanyCode::new("US01"),
            to_plant: PlantId::new("US-01"),
            to_storage_location: StorageLocation::new("RAW1"),
            part_id: PartId::new("P-1"),
            quantity: dec("2"),
            unit: Unit::Ea,
            estimated_lead_days: 1,
            transfer_cost_per_unit: dec("10.00"),
            currency: Currency::USD,
        },
        decided_by: None,
        decided_at: None,
        decision_note: None,
        executed_by: None,
        executed_at: None,
        execution_result: None,
    };
    let forged_ev = bomcad_erp_core::EventEnvelope::new(
        CompanyCode::new("US01"),
        Some(PlantId::new("US-01")),
        &global_agent.id,
        "legacy-writer",
        bomcad_copilots::AGGREGATE_TYPE,
        &forged_prop.id,
        EVENT_PROPOSED,
        serde_json::to_value(&forged_prop).unwrap(),
    );
    store.append(&[forged_ev]).unwrap();
    let mut replayed_q = ApprovalQueue::replay(&store).unwrap();
    assert!(matches!(
        replayed_q.approve(&store, &forged_prop.id, &auditor_us, None),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(matches!(
        replayed_q.approve(&store, &forged_prop.id, &agent_auditor, None),
        Err(ErpError::Unauthorized { .. })
    ));
    // Even if approved by Admin, Auditor STILL cannot execute!
    let approve_ev = bomcad_erp_core::EventEnvelope::new(
        CompanyCode::new("US01"),
        Some(PlantId::new("US-01")),
        &admin.id,
        "legacy-writer",
        bomcad_copilots::AGGREGATE_TYPE,
        &forged_prop.id,
        EVENT_APPROVED,
        serde_json::json!({
            "proposal_id": forged_prop.id,
            "decided_by": admin.id,
            "decided_at": chrono::Utc::now(),
            "decision_note": "admin",
        }),
    );
    store.append(&[approve_ev]).unwrap();
    let mut replayed_q2 = ApprovalQueue::replay(&store).unwrap();
    assert!(matches!(
        replayed_q2.execute(&store, &forged_prop.id, &auditor_us),
        Err(ErpError::Unauthorized { .. })
    ));
    assert!(matches!(
        replayed_q2.execute(&store, &forged_prop.id, &agent_auditor),
        Err(ErpError::Unauthorized { .. })
    ));
}

#[test]
fn regression_rt4_p3_p0_03_post_ap_invoice_distinct_vendors_and_atomic_gl_rollback() {
    use bomcad_erp_core::{accounts, FiscalPeriod, JournalEntry, JournalLine, Money};

    let directory = TempDir::new().unwrap();
    let store = JsonlSqliteStore::open(directory.path()).unwrap();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let accountant = human_actor("acc-de", vec![Role::Accountant], vec!["DE01"]);

    let de = CompanyCode::new("DE01");
    let plant = PlantId::new("DE-01");
    let vendor_a = VendorId::new("V-VENDOR-A");
    let vendor_b = VendorId::new("V-VENDOR-B");

    // Create and receive PO-VENDOR-A-1 and PO-VENDOR-B-2 in DE01.
    let po_a = build_received_po(
        "PO-VENDOR-A-1",
        "DE01",
        "DE-01",
        "V-VENDOR-A",
        Currency::EUR,
        "PART-SHARED-INV",
        dec("5"),
        dec("100.00"),
        &store,
    );
    let po_b = build_received_po(
        "PO-VENDOR-B-2",
        "DE01",
        "DE-01",
        "V-VENDOR-B",
        Currency::EUR,
        "PART-SHARED-INV",
        dec("5"),
        dec("120.00"),
        &store,
    );

    // 1) BOTH vendors issue identical invoice number "INV-2026-001" — must NOT collide!
    let make_ap_proposal = |prop_id: &str, po: &PurchaseOrder, vendor: &VendorId, unit_price: Decimal, je_id: &str| {
        let total = unit_price * dec("5");
        let vi = bomcad_procure::VendorInvoice {
            invoice_id: "INV-2026-001".into(),
            company: de.clone(),
            vendor_id: vendor.clone(),
            po_id: po.id.clone(),
            invoice_date: d(2026, 6, 3),
            posting_date: d(2026, 6, 3),
            currency: Currency::EUR,
            functional_currency: Currency::EUR,
            fx_rate_to_functional: Decimal::ONE,
            lines: vec![bomcad_procure::VendorInvoiceLine {
                line_no: 1,
                po_line_no: 1,
                part_id: PartId::new("PART-SHARED-INV"),
                invoiced_qty: dec("5"),
                invoiced_unit_price: unit_price,
                invoiced_amount: Some(total),
            }],
        };
        let je = JournalEntry {
            id: je_id.into(),
            company: de.clone(),
            posting_date: d(2026, 6, 3),
            document_date: d(2026, 6, 3),
            period: FiscalPeriod::new(2026, 6).unwrap(),
            reference: "INV-2026-001".into(),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: accountant.id.clone(),
            lines: vec![
                JournalLine::debit(accounts::GR_IR_CLEARING, total, Currency::EUR, "GR/IR"),
                JournalLine::credit(accounts::ACCOUNTS_PAYABLE, total, Currency::EUR, "AP"),
            ],
        };
        ProposalRequest {
            id: Some(prop_id.into()),
            copilot_kind: CopilotKind::InvoiceThreeWayMatch,
            company: de.clone(),
            plant: Some(plant.clone()),
            title: format!("Post AP {} {}", vendor, po.id),
            summary: "Shared invoice number across distinct vendors".into(),
            severity: ProposalSeverity::Info,
            required_human_roles: vec![Role::Accountant],
            evidence: if vendor == &vendor_a {
                serde_json::json!({"due_date":"2026-06-20", "seller_name":"Company A"})
            } else {
                serde_json::json!({})
            },
            action_payload: ProposalAction::PostApInvoice {
                invoice_id: "INV-2026-001".into(),
                po_id: po.id.clone(),
                vendor_id: vendor.clone(),
                format: "xrechnung".into(),
                total_invoice_amount: Money::new(total, Currency::EUR),
                total_gr_ir_amount: Money::new(total, Currency::EUR),
                total_ppv: Money::zero(Currency::EUR),
                fiscal_uuid: None,
                journal_entry_preview: Box::new(je),
                vendor_invoice: Box::new(vi),
            },
        }
    };

    let prop_a = queue
        .propose(
            &store,
            &agent,
            make_ap_proposal("PROP-AP-VA", &po_a, &vendor_a, dec("100.00"), "JE-INV-INV-2026-001"),
        )
        .unwrap();
    queue.approve(&store, &prop_a.id, &accountant, None).unwrap();
    let exec_a = queue.execute(&store, &prop_a.id, &accountant).unwrap();
    assert_eq!(
        exec_a.execution_result.as_ref().unwrap()["journal_entry_id"],
        "JE-INV-V-VENDOR-A-INV-2026-001"
    );

    // 2) Force a GL posting failure on PO-VENDOR-B-2 using an explicit duplicate journal ID
    //    ("JE-INV-V-VENDOR-A-INV-2026-001" already posted above) -> MUST fail cleanly AND leave
    //    PO-VENDOR-B-2 completely untouched (invoiced_qty == 0, ZERO split-brain)!
    let prop_b_collide = queue
        .propose(
            &store,
            &agent,
            make_ap_proposal(
                "PROP-AP-VB-COLLIDE",
                &po_b,
                &vendor_b,
                dec("120.00"),
                "JE-INV-V-VENDOR-A-INV-2026-001",
            ),
        )
        .unwrap();
    queue
        .approve(&store, &prop_b_collide.id, &accountant, None)
        .unwrap();
    let err_dup = queue
        .execute(&store, &prop_b_collide.id, &accountant)
        .expect_err("explicit duplicate journal ID must fail GL posting");
    assert!(matches!(err_dup, ErpError::Validation(_)), "{err_dup:?}");

    let po_b_after_fail =
        PurchaseOrder::replay_from_store_for_company(&store, &de, "PO-VENDOR-B-2").unwrap();
    assert_eq!(
        po_b_after_fail.lines[0].invoiced_qty,
        Decimal::ZERO,
        "failed GL posting must NEVER mutate PO subledger invoiced_qty (atomic rollback)"
    );

    // 3) Now execute Vendor B with standard unscoped preview ID "JE-INV-INV-2026-001" -> auto-scoped
    //    to "JE-INV-V-VENDOR-B-INV-2026-001", succeeds cleanly, and both PO & GL stay 100% in sync!
    let prop_b_ok = queue
        .propose(
            &store,
            &agent,
            make_ap_proposal("PROP-AP-VB-OK", &po_b, &vendor_b, dec("120.00"), "JE-INV-INV-2026-001"),
        )
        .unwrap();
    queue.approve(&store, &prop_b_ok.id, &accountant, None).unwrap();
    let exec_b = queue.execute(&store, &prop_b_ok.id, &accountant).unwrap();
    assert_eq!(
        exec_b.execution_result.as_ref().unwrap()["journal_entry_id"],
        "JE-INV-V-VENDOR-B-INV-2026-001"
    );

    let po_b_final =
        PurchaseOrder::replay_from_store_for_company(&store, &de, "PO-VENDOR-B-2").unwrap();
    assert_eq!(po_b_final.lines[0].invoiced_qty, dec("5"));
    assert_eq!(po_b_final.status, bomcad_procure::PoStatus::Invoiced);

    let tb = bomcad_finance::FinanceEngine::default()
        .trial_balance(&store, &de, d(2026, 6, 30))
        .unwrap();
    assert_eq!(tb.total_debits, tb.total_credits);
    assert_eq!(tb.total_debits, dec("1100.00"));
    let posted_a = exec_a.execution_result.as_ref().unwrap();
    let posted_b = exec_b.execution_result.as_ref().unwrap();
    let bill_a = posted_a["ap_invoice_id"].as_str().unwrap();
    let bill_b = posted_b["ap_invoice_id"].as_str().unwrap();
    assert_ne!(bill_a, bill_b);
    let as_of = d(2026, 6, 30);
    let finance = bomcad_finance::FinanceEngine::default();
    let check = |store: &dyn EventStore, unpaid_a: Decimal| {
        let items = finance.open_ap_items(store, &de, as_of).unwrap();
        let trial = finance.trial_balance(store, &de, as_of).unwrap();
        assert!(trial.is_balanced);
        let total = items.iter().map(|i| i.open_functional_amount).sum::<Decimal>();
        assert_eq!(total, -trial.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE));
        assert_eq!(total, unpaid_a + dec("600"));
        assert_eq!(items.len(), if unpaid_a.is_zero() { 1 } else { 2 });
        let b = items.iter().find(|i| i.invoice_id == bill_b).unwrap();
        assert_eq!(b.open_amount, dec("600"));
        let purchase = b.purchase.as_ref().unwrap();
        assert_eq!(purchase.vendor_id, vendor_b);
        assert_eq!(purchase.invoice_number, "INV-2026-001");
        assert_eq!(purchase.po_id, po_b.id);
        assert_eq!(b.days_past_due, 0);
        if !unpaid_a.is_zero() {
            let a = items.iter().find(|i| i.invoice_id == bill_a).unwrap();
            assert_eq!(a.open_amount, unpaid_a);
            assert_eq!(a.purchase.as_ref().unwrap().vendor_id, vendor_a);
            assert_eq!(a.counterparty_name, "Company A");
            assert_eq!(a.days_past_due, 10);
        }
    };

    check(&store, dec("500"));
    assert_eq!(store.query(&EventFilter {
        event_type: Some("ap.invoice_posted".into()),
        ..Default::default()
    }).unwrap().len(), 2);
    let payment = |id: &str, amount: &str, day: u32| bomcad_finance::ApPaymentRequest {
        payment_id: id.into(),
        company: de.clone(),
        invoice_id: bill_a.into(),
        payment_date: d(2026, 6, day),
        amount: dec(amount),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        cash_account: None,
        reference: "INV-2026-001".into(),
    };
    let mut ambiguous = payment("ambiguous", "500", 5);
    ambiguous.invoice_id = "INV-2026-001".into();
    assert!(finance.post_ap_payment(&store, &accountant, &ambiguous).is_err());
    let first = payment("first", "200", 6);
    finance.post_ap_payment(&store, &accountant, &first).unwrap();
    assert!(finance.post_ap_payment(&store, &accountant, &first).is_err());
    check(&store, dec("300"));
    let paid = finance.post_ap_payment(&store, &accountant, &payment("rest", "300", 7)).unwrap();
    drop(store);

    let store = JsonlSqliteStore::open(directory.path()).unwrap();
    check(&store, Decimal::ZERO);
    finance.reverse_journal_for_company(
        &store, &accountant, &de, &paid.journal.entry.id, d(2026, 6, 8),
    ).unwrap();
    check(&store, dec("300"));
    finance.post_ap_payment(&store, &accountant, &payment("retry", "300", 9)).unwrap();
    assert!(ApprovalQueue::replay(&store).unwrap().execute(&store, &prop_a.id, &accountant).is_err());
    check(&store, Decimal::ZERO);

    // Reusing a different PO and journal ID must not evade the vendor invoice identity.
    let duplicate_po = build_received_po(
        "PO-VENDOR-A-3", "DE01", "DE-01", "V-VENDOR-A", Currency::EUR, "PART-SHARED-INV",
        dec("5"), dec("100"), &store,
    );
    let duplicate = queue.propose(&store, &agent, make_ap_proposal(
        "PROP-DUP", &duplicate_po, &vendor_a, dec("100"), "UNRELATED-JOURNAL",
    )).unwrap();
    queue.approve(&store, &duplicate.id, &accountant, None).unwrap();
    assert!(matches!(
        queue.execute(&store, &duplicate.id, &accountant),
        Err(ErpError::ConcurrencyConflict { .. })
    ));
    let po = PurchaseOrder::replay_from_store_for_company(&store, &de, &duplicate_po.id).unwrap();
    assert_eq!(po.lines[0].invoiced_qty, Decimal::ZERO);
    check(&store, Decimal::ZERO);
}

#[test]
fn regression_rt4_p3_p0_04_queue_overflow_rejected_and_panic_never_bricks_proposal() {
    use bomcad_copilots::{EVENT_APPROVED, EVENT_EXECUTION_FAILED, EVENT_PROPOSED};

    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let admin = Actor::system_admin("admin-ovf");

    // 1) propose() rejects IntercompanySto and DraftPo whose quantity * price overflows Decimal!
    let ovf_sto_req = ProposalRequest {
        id: Some("PROP-OVF-STO".into()),
        copilot_kind: CopilotKind::ShortageReschedule,
        company: CompanyCode::new("US01"),
        plant: Some(PlantId::new("US-01")),
        title: "Overflow STO".into(),
        summary: "Decimal::MAX * 2".into(),
        severity: ProposalSeverity::High,
        required_human_roles: vec![Role::Buyer],
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::IntercompanySto {
            sto_id: "STO-OVF-1".into(),
            from_company: CompanyCode::new("US01"),
            from_plant: PlantId::new("US-01"),
            from_storage_location: StorageLocation::new("FG01"),
            to_company: CompanyCode::new("US01"),
            to_plant: PlantId::new("US-01"),
            to_storage_location: StorageLocation::new("RAW1"),
            part_id: PartId::new("P-1"),
            quantity: Decimal::MAX,
            unit: Unit::Ea,
            estimated_lead_days: 1,
            transfer_cost_per_unit: dec("2"),
            currency: Currency::USD,
        },
    };
    assert!(matches!(
        queue.propose(&store, &agent, ovf_sto_req),
        Err(ErpError::Validation(_))
    ));

    let ovf_po_req = ProposalRequest {
        id: Some("PROP-OVF-PO".into()),
        copilot_kind: CopilotKind::ShortageReschedule,
        company: CompanyCode::new("US01"),
        plant: Some(PlantId::new("US-01")),
        title: "Overflow DraftPo".into(),
        summary: "Decimal::MAX * 2".into(),
        severity: ProposalSeverity::High,
        required_human_roles: vec![Role::Buyer],
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::DraftPo {
            po_id: "PO-OVF-1".into(),
            vendor_id: VendorId::new("V-1"),
            part_id: PartId::new("P-1"),
            description: "Overflow part".into(),
            quantity: Decimal::MAX,
            unit: Unit::Ea,
            unit_price: dec("2"),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            needed_by: d(2026, 6, 1),
            lead_days: 5,
            expedite: false,
        },
    };
    assert!(matches!(
        queue.propose(&store, &agent, ovf_po_req),
        Err(ErpError::Validation(_))
    ));

    // 2) Even if a legacy/persisted approved proposal already holds Decimal::MAX * 2 in EventStore,
    //    execute() MUST return Err(Validation) cleanly (never panic) and emit EVENT_EXECUTION_FAILED!
    let legacy_prop = bomcad_copilots::ApprovalProposal {
        id: "PROP-LEGACY-OVF-STO".into(),
        copilot_kind: CopilotKind::ShortageReschedule,
        company: CompanyCode::new("US01"),
        plant: Some(PlantId::new("US-01")),
        title: "Legacy overflow STO".into(),
        summary: "Legacy event test".into(),
        severity: ProposalSeverity::High,
        required_human_roles: vec![Role::Buyer],
        proposed_by_actor: agent.id.clone(),
        proposed_at: chrono::Utc::now(),
        status: ProposalStatus::PendingApproval,
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::IntercompanySto {
            sto_id: "STO-LEGACY-OVF".into(),
            from_company: CompanyCode::new("US01"),
            from_plant: PlantId::new("US-01"),
            from_storage_location: StorageLocation::new("FG01"),
            to_company: CompanyCode::new("US01"),
            to_plant: PlantId::new("US-01"),
            to_storage_location: StorageLocation::new("RAW1"),
            part_id: PartId::new("P-1"),
            quantity: Decimal::MAX,
            unit: Unit::Ea,
            estimated_lead_days: 1,
            transfer_cost_per_unit: dec("2"),
            currency: Currency::USD,
        },
        decided_by: None,
        decided_at: None,
        decision_note: None,
        executed_by: None,
        executed_at: None,
        execution_result: None,
    };
    store
        .append(&[
            bomcad_erp_core::EventEnvelope::new(
                CompanyCode::new("US01"),
                Some(PlantId::new("US-01")),
                &agent.id,
                "legacy",
                bomcad_copilots::AGGREGATE_TYPE,
                &legacy_prop.id,
                EVENT_PROPOSED,
                serde_json::to_value(&legacy_prop).unwrap(),
            ),
            bomcad_erp_core::EventEnvelope::new(
                CompanyCode::new("US01"),
                Some(PlantId::new("US-01")),
                &admin.id,
                "legacy",
                bomcad_copilots::AGGREGATE_TYPE,
                &legacy_prop.id,
                EVENT_APPROVED,
                serde_json::json!({
                    "proposal_id": legacy_prop.id,
                    "decided_by": admin.id,
                    "decided_at": chrono::Utc::now(),
                    "decision_note": "approved",
                }),
            ),
        ])
        .unwrap();

    let mut q_legacy = ApprovalQueue::replay(&store).unwrap();
    let ovf_err = q_legacy
        .execute(&store, &legacy_prop.id, &admin)
        .expect_err("legacy overflow proposal must return Err(Validation), never panic");
    assert!(matches!(ovf_err, ErpError::Validation(_)), "{ovf_err:?}");
    let legacy_events = store
        .query(&EventFilter {
            aggregate_type: Some(bomcad_copilots::AGGREGATE_TYPE.into()),
            aggregate_id: Some(legacy_prop.id.clone()),
            ..Default::default()
        })
        .unwrap();
    assert!(
        legacy_events
            .iter()
            .any(|e| e.event_type == EVENT_EXECUTION_FAILED),
        "failed execution must persist copilot.execution_failed so proposal is not bricked"
    );

    // 3) If a custom executor panics inside execute_with, catch_unwind records EVENT_EXECUTION_FAILED
    //    so a subsequent retry succeeds cleanly without permanent in-flight bricking!
    let ok_prop = queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-PANIC-RECOVER".into()),
                copilot_kind: CopilotKind::ShortageReschedule,
                company: CompanyCode::new("US01"),
                plant: Some(PlantId::new("US-01")),
                title: "Panic recovery test".into(),
                summary: "Verify catch_unwind releases claim".into(),
                severity: ProposalSeverity::Info,
                required_human_roles: vec![Role::Buyer],
                evidence: serde_json::json!({}),
                action_payload: ProposalAction::IntercompanySto {
                    sto_id: "STO-RECOVER-1".into(),
                    from_company: CompanyCode::new("US01"),
                    from_plant: PlantId::new("US-01"),
                    from_storage_location: StorageLocation::new("FG01"),
                    to_company: CompanyCode::new("US01"),
                    to_plant: PlantId::new("US-01"),
                    to_storage_location: StorageLocation::new("RAW1"),
                    part_id: PartId::new("P-1"),
                    quantity: dec("1"),
                    unit: Unit::Ea,
                    estimated_lead_days: 1,
                    transfer_cost_per_unit: dec("10.00"),
                    currency: Currency::USD,
                },
            },
        )
        .unwrap();
    queue.approve(&store, &ok_prop.id, &admin, None).unwrap();

    let panic_err = queue
        .execute_with(
            &store,
            &ok_prop.id,
            &admin,
            |_| -> bomcad_erp_core::ErpResult<serde_json::Value> {
                panic!("simulated executor crash");
            },
        )
        .expect_err("panicking executor must return Err instead of unwinding and bricking");
    assert!(panic_err.to_string().contains("simulated executor crash"));

    // Replay and retry MUST succeed cleanly (NOT stuck with "proposal already executed")!
    let mut replayed = ApprovalQueue::replay(&store).unwrap();
    let recovered = replayed
        .execute(&store, &ok_prop.id, &admin)
        .expect("proposal must remain retryable after caught executor panic");
    assert_eq!(recovered.status, ProposalStatus::Executed);
}

#[test]
fn regression_rt4_p3_p0_02_and_p1_04_invoice_vendor_spoof_and_sap_repair_scoping() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();

    let po = build_received_po(
        "PO-BOSCH-9001",
        "US01",
        "US-01",
        "V-LEGIT-BOSCH",
        Currency::USD,
        "VT-MTR-IEC132",
        dec("4"),
        dec("100.00"),
        &store,
    );
    let mut vendor_map = BTreeMap::new();
    vendor_map.insert("DE111111111".to_string(), VendorId::new("V-LEGIT-BOSCH"));

    // 1. Fraudulent seller_tax_id ("DE999999999") MUST NOT be bypassed by vendor_id_override!
    let mut fraud_inv = sample_de_tax_invoice(
        "INV-FRAUD-999",
        "PO-BOSCH-9001",
        "VT-MTR-IEC132",
        dec("4"),
        dec("100.00"),
    );
    fraud_inv.company = CompanyCode::new("US01");
    fraud_inv.currency = Currency::USD;
    fraud_inv.seller.legal_name = "Fraud Co".into();
    fraud_inv.seller.tax_id = "DE999999999".into();
    fraud_inv.lines[0].tax_rate = Decimal::ZERO;
    fraud_inv.lines[0].tax_amount = Decimal::ZERO;
    fraud_inv.tax_total = Decimal::ZERO;
    fraud_inv.grand_total = fraud_inv.subtotal;
    let fraud_edi = Edi810::from_tax_invoice(&fraud_inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .unwrap();

    let fraud_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            functional_currency: Currency::USD,
            posting_date: d(2026, 4, 15),
            tolerance: MatchTolerance::strict(),
            payload: IncomingInvoicePayload::EdiX12_810(fraud_edi),
            purchase_orders: vec![po.clone()],
            po_id_hint: Some("PO-BOSCH-9001".into()),
            vendor_id_override: Some(VendorId::new("V-LEGIT-BOSCH")),
            vendor_tax_id_map: vendor_map.clone(),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    assert!(
        !fraud_rep.approved_for_posting_proposal,
        "vendor_id_override must NEVER bypass unrecognized seller_tax_id DE999999999"
    );
    assert!(matches!(
        fraud_rep.proposal.action_payload,
        ProposalAction::BlockInvoiceException { .. }
    ));

    // 2. Blank/omitted seller_tax_id MUST NOT impersonate a PO vendor that has a registered tax ID!
    let mut blank_inv = fraud_inv;
    blank_inv.invoice_id = "INV-BLANK-TAX-1".into();
    blank_inv.seller.tax_id = String::new();
    let blank_edi = Edi810::from_tax_invoice(&blank_inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .unwrap();
    let blank_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            functional_currency: Currency::USD,
            posting_date: d(2026, 4, 15),
            tolerance: MatchTolerance::strict(),
            payload: IncomingInvoicePayload::EdiX12_810(blank_edi),
            purchase_orders: vec![po],
            po_id_hint: Some("PO-BOSCH-9001".into()),
            vendor_id_override: None,
            vendor_tax_id_map: vendor_map,
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    assert!(
        !blank_rep.approved_for_posting_proposal,
        "blank seller_tax_id must be blocked as UNVERIFIED:MISSING_TAX_ID when PO vendor has registered tax ID"
    );
    match &blank_rep.proposal.action_payload {
        ProposalAction::BlockInvoiceException { vendor_id, .. } => {
            assert_eq!(
                vendor_id.as_ref().map(|v| v.as_str()),
                Some("UNVERIFIED:MISSING_TAX_ID")
            );
        }
        other => panic!("expected BlockInvoiceException for blank tax ID, got {other:?}"),
    }

    // 3. RT4-P3-P1-04 & RT3-P3-P0-02: run_sap_repair_from_anomalies scopes anomalies & rescue legs
    //    BEFORE proposing so scoped actors never leak foreign stock or abort with partial writes!
    let snap = SapLandscapeSnapshot::new("SCOPED-REPAIR-TEST", d(2026, 4, 15));
    let anomalies = vec![
        bomcad_sap_bridge::ShadowAnomaly {
            code: "MD-INVALID-UOM".into(),
            severity: bomcad_sap_bridge::AnomalySeverity::Warning,
            category: bomcad_sap_bridge::AnomalyCategory::DirtyMasterData,
            entities: vec![CompanyCode::new("US01")],
            record_id: "MARA:P-US-1".into(),
            description: "Invalid UoM PCSX on US01".into(),
            remediation: "Change PCSX to EA".into(),
            rescue_plan: None,
        },
        bomcad_sap_bridge::ShadowAnomaly {
            code: "MD-INVALID-UOM".into(),
            severity: bomcad_sap_bridge::AnomalySeverity::Warning,
            category: bomcad_sap_bridge::AnomalyCategory::DirtyMasterData,
            entities: vec![CompanyCode::new("DE01")],
            record_id: "MARA:P-DE-1".into(),
            description: "Invalid UoM PCSX on DE01".into(),
            remediation: "Change PCSX to EA".into(),
            rescue_plan: None,
        },
        bomcad_sap_bridge::ShadowAnomaly {
            code: "ATP-BLIND-B1-STOCKOUT".into(),
            severity: bomcad_sap_bridge::AnomalySeverity::Critical,
            category: bomcad_sap_bridge::AnomalyCategory::BlindRegionalAtpGap,
            entities: vec![CompanyCode::new("MX01"), CompanyCode::new("DE01")],
            record_id: "ORDR:MX01:9001:MX-MTR".into(),
            description: "MX01 stockout rescuable from DE01".into(),
            remediation: "Transfer from DE01/DE-01".into(),
            rescue_plan: Some(bomcad_sap_bridge::RescueTransferPlan {
                b1_entity: CompanyCode::new("MX01"),
                b1_plant: PlantId::new("MX-01"),
                b1_doc_num: "9001".into(),
                customer_code: "C-MX-1".into(),
                canonical_part_id: PartId::new("MOTOR-48V"),
                b1_item_code: "MX-MTR".into(),
                demanded_qty: dec("10"),
                local_available_qty: Decimal::ZERO,
                shortfall_qty: dec("10"),
                rescued_qty: dec("10"),
                remaining_gap_qty: Decimal::ZERO,
                unit: Unit::Ea,
                legs: vec![bomcad_sap_bridge::RescueTransferLeg {
                    from_company: CompanyCode::new("DE01"),
                    from_plant: PlantId::new("DE-01"),
                    from_storage_location: StorageLocation::new("FG01"),
                    to_company: CompanyCode::new("MX01"),
                    to_plant: PlantId::new("MX-01"),
                    to_warehouse: StorageLocation::new("WH01"),
                    canonical_part_id: PartId::new("MOTOR-48V"),
                    b1_item_code: "MX-MTR".into(),
                    transfer_qty: dec("10"),
                    unit: Unit::Ea,
                    donor_unrestricted_before: dec("50"),
                    donor_safety_stock: dec("5"),
                    estimated_lead_days: 4,
                }],
            }),
        },
    ];

    let eng_us = Actor {
        id: "eng-us".into(),
        display_name: "US Engineer".into(),
        roles: vec![Role::Engineer],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![],
    };
    let agent_mx = Actor {
        id: "agent-mx".into(),
        display_name: "MX Agent".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![CompanyCode::new("MX01")],
        allowed_plants: vec![PlantId::new("MX-01")],
    };

    let rep_store = InMemoryEventStore::new();
    let mut rep_q = ApprovalQueue::new();
    let us_rep = bomcad_copilots::run_sap_repair_from_anomalies(
        &anomalies,
        &snap,
        &mut rep_q,
        &rep_store,
        &eng_us,
    )
    .expect("US01 Engineer must succeed without 403 partial write on DE01 anomaly");
    assert_eq!(us_rep.total_anomalies_scanned, 1);
    assert_eq!(us_rep.actionable_proposals_enqueued, 1);
    assert_eq!(us_rep.proposals[0].company, CompanyCode::new("US01"));

    let mx_store = InMemoryEventStore::new();
    let mut mx_q = ApprovalQueue::new();
    let mx_rep = bomcad_copilots::run_sap_repair_from_anomalies(
        &anomalies,
        &snap,
        &mut mx_q,
        &mx_store,
        &agent_mx,
    )
    .expect("MX01 Agent must succeed cleanly with 0 unauthorized DE01 rescue proposals");
    assert_eq!(mx_rep.total_anomalies_scanned, 0);
    assert_eq!(mx_rep.actionable_proposals_enqueued, 0);
    assert!(mx_rep.proposals.is_empty());
    assert_eq!(mx_store.latest_seq().unwrap(), 0);
}

#[test]
fn regression_rt4_p0_01_credit_notes_across_all_4_formats_never_propose_post_ap_invoice() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let tol = MatchTolerance::new(dec("0.00"), dec("0.05"), dec("250.00")).unwrap();

    // 1. DeEuCompliancePack UBL 2.1 <CreditNote> TypeCode 381 (positive qty=10, price=100 EUR)
    let po_de = build_received_po(
        "PO-CN-DE-1",
        "DE01",
        "DE-01",
        "V-ANTRIEB-DE",
        Currency::EUR,
        "VT-SLIPRING-8P",
        dec("10"),
        dec("100.00"),
        &store,
    );
    let mut de_cn = sample_de_tax_invoice(
        "CN-DE-381-01",
        "PO-CN-DE-1",
        "VT-SLIPRING-8P",
        dec("10"),
        dec("100.00"),
    );
    de_cn.kind = InvoiceKind::CreditNote;
    let de_art = DeEuCompliancePack::default()
        .generate_einvoice(&de_cn)
        .expect("generate valid UBL CreditNote 381");
    assert!(de_art.validation.as_ref().is_some_and(|v| v.valid));
    let de_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::XRechnungUblXml(de_art.content),
            purchase_orders: vec![po_de],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: BTreeMap::from([(
                "DE123456789".into(),
                VendorId::new("V-ANTRIEB-DE"),
            )]),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("UBL credit note handled cleanly");
    assert!(de_rep.validation.valid);
    assert!(
        !de_rep.approved_for_posting_proposal,
        "UBL CreditNote 381 must NEVER propose PostApInvoice"
    );
    assert!(matches!(
        de_rep.proposal.action_payload,
        ProposalAction::BlockInvoiceException { .. }
    ));

    // 2. MxCfdiPack CFDI 4.0 TipoDeComprobante='E' (CreditNote / Egreso)
    let po_mx = build_received_po(
        "PO-CN-MX-1",
        "MX01",
        "MX-01",
        "V-ACERO-MX",
        Currency::MXN,
        "VT-DRUM-600",
        dec("4"),
        dec("1500.00"),
        &store,
    );
    let csd = CsdCredentials::generate_rsa2048(
        "ACERO MONTERREY SA DE CV",
        "ACM200101AB1",
        "30001000000500003416",
    )
    .unwrap();
    let mx_pack = MxCfdiPack::new().with_csd(csd);
    let pac = MockPacTransport::new();
    let mx_cn = TaxInvoice {
        invoice_id: "MX-CN-8001".into(),
        company: CompanyCode::new("MX01"),
        series: "NC".into(),
        folio: "8001".into(),
        kind: InvoiceKind::CreditNote,
        issue_datetime: Utc.with_ymd_and_hms(2026, 4, 14, 14, 30, 0).unwrap(),
        due_date: d(2026, 5, 14),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "ACERO MONTERREY SA DE CV".into(),
            tax_id: "ACM200101AB1".into(),
            country_iso2: "MX".into(),
            postal_code: "64000".into(),
            state: "NL".into(),
            city: "Monterrey".into(),
            street: "Av. Industrial 100".into(),
            tax_regime: Some("601".into()),
            email: Some("facturacion@acero-mx.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "VOLTTRACK MEXICO SA DE CV".into(),
            tax_id: "VTM200101CD2".into(),
            country_iso2: "MX".into(),
            postal_code: "66000".into(),
            state: "NL".into(),
            city: "Apodaca".into(),
            street: "Parque Industrial Norte 50".into(),
            tax_regime: Some("601".into()),
            email: Some("ap@volttrack-mx.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Contado".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G02".into()),
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-DRUM-600"),
            description: "600mm Welded Steel Cable Spool Drum".into(),
            quantity: dec("4"),
            unit: Unit::Ea,
            unit_price: dec("1500.00"),
            line_total: dec("6000.00"),
            commodity_code: Some("26121600".into()),
            tax_category: "02".into(),
            tax_rate: dec("0.16"),
            tax_amount: dec("960.00"),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec("6000.00"),
        tax_total: dec("960.00"),
        withholding_total: Decimal::ZERO,
        grand_total: dec("6960.00"),
        reference_po: Some("PO-CN-MX-1".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let cfdi_cn_art = pac.submit(mx_pack.generate_einvoice(&mx_cn).unwrap()).unwrap();
    let mx_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("MX01"),
            plant: Some(PlantId::new("MX-01")),
            functional_currency: Currency::MXN,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::Cfdi40Xml(cfdi_cn_art.content),
            purchase_orders: vec![po_mx],
            po_id_hint: Some("PO-CN-MX-1".into()),
            vendor_id_override: Some(VendorId::new("V-ACERO-MX")),
            vendor_tax_id_map: BTreeMap::from([(
                "ACM200101AB1".into(),
                VendorId::new("V-ACERO-MX"),
            )]),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("CFDI Egreso handled cleanly");
    assert!(mx_rep.validation.valid);
    assert!(
        !mx_rep.approved_for_posting_proposal,
        "CFDI TipoDeComprobante='E' must NEVER propose PostApInvoice"
    );
    assert!(matches!(
        mx_rep.proposal.action_payload,
        ProposalAction::BlockInvoiceException { .. }
    ));

    // 3. ANSI X12 810 BIG07='CR' (Credit Note)
    let po_us = build_received_po(
        "PO-CN-US-1",
        "US01",
        "US-01",
        "V-BEARINGS-US",
        Currency::USD,
        "VT-BEARING-6208",
        dec("10"),
        dec("50.00"),
        &store,
    );
    let mut us_cn = sample_de_tax_invoice(
        "CN-X12-01",
        "PO-CN-US-1",
        "VT-BEARING-6208",
        dec("10"),
        dec("50.00"),
    );
    us_cn.company = CompanyCode::new("US01");
    us_cn.currency = Currency::USD;
    us_cn.kind = InvoiceKind::CreditNote;
    us_cn.lines[0].tax_rate = Decimal::ZERO;
    us_cn.lines[0].tax_amount = Decimal::ZERO;
    us_cn.tax_total = Decimal::ZERO;
    us_cn.grand_total = us_cn.subtotal;

    let edi_cn = Edi810::from_tax_invoice(&us_cn, None)
        .serialize(&X12EnvelopeConfig::default())
        .unwrap();
    let edi_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            functional_currency: Currency::USD,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::EdiX12_810(edi_cn),
            purchase_orders: vec![po_us.clone()],
            po_id_hint: None,
            vendor_id_override: Some(VendorId::new("V-BEARINGS-US")),
            vendor_tax_id_map: BTreeMap::from([(
                "DE123456789".into(),
                VendorId::new("V-BEARINGS-US"),
            )]),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("EDI 810 CR handled cleanly");
    assert!(edi_rep.validation.valid);
    assert!(
        !edi_rep.approved_for_posting_proposal,
        "EDI X12 810 BIG07='CR' must NEVER propose PostApInvoice"
    );
    assert!(matches!(
        edi_rep.proposal.action_payload,
        ProposalAction::BlockInvoiceException { .. }
    ));

    // 4. SAP IDoc INVOIC02 BSART='CRME' (Credit Memo)
    us_cn.invoice_id = "CN-IDOC-01".into();
    let idoc_cn = Invoic02Idoc::from_tax_invoice(
        &us_cn,
        EdiDc40::new("900099", "INVOIC02", "INVOIC", d(2026, 4, 14)),
    )
    .to_flat()
    .unwrap();
    let idoc_rep = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            functional_currency: Currency::USD,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::SapIdocInvoic02(idoc_cn),
            purchase_orders: vec![po_us],
            po_id_hint: None,
            vendor_id_override: Some(VendorId::new("V-BEARINGS-US")),
            vendor_tax_id_map: BTreeMap::from([(
                "DE123456789".into(),
                VendorId::new("V-BEARINGS-US"),
            )]),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("IDoc INVOIC02 CRME handled cleanly");
    assert!(idoc_rep.validation.valid);
    assert!(
        !idoc_rep.approved_for_posting_proposal,
        "SAP IDoc INVOIC02 BSART='CRME' must NEVER propose PostApInvoice"
    );
    assert!(matches!(
        idoc_rep.proposal.action_payload,
        ProposalAction::BlockInvoiceException { .. }
    ));
}

#[test]
fn regression_rt4_p0_04_substitute_swap_clash_guard_blocks_nan_and_negative_values() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = agent_actor("US01");
    let engineer = human_actor("eng-clash", vec![Role::Engineer], vec!["US01"]);

    let bad_cases = [
        ("nan_interference_neg_gap", -5.0_f64, f64::NAN),
        ("neg_interference_neg_gap", -25.0_f64, -500.0_f64),
        ("zero_interference_neg_gap", -12.0_f64, 0.0_f64),
        ("nan_gap_zero_interference", f64::NAN, 0.0_f64),
        ("inf_gap_zero_interference", f64::INFINITY, 0.0_f64),
        ("pos_gap_neg_interference", 2.0_f64, -1.0_f64),
        ("pos_gap_inf_interference", 2.0_f64, f64::INFINITY),
    ];

    for (label, min_gap, interference) in bad_cases {
        let req = ProposalRequest {
            id: Some(format!("PROP-CLASH-{label}")),
            copilot_kind: CopilotKind::ShortageReschedule,
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            title: format!("Hostile swap {label}"),
            summary: "Attempting clash guard bypass".into(),
            severity: ProposalSeverity::High,
            required_human_roles: vec![Role::Engineer],
            evidence: serde_json::json!({}),
            action_payload: ProposalAction::ApprovedSubstituteSwap {
                parent_part_id: PartId::new("ASSY-A"),
                original_part_id: PartId::new("PART-OLD"),
                substitute_part_id: PartId::new("PART-BAD"),
                plant: PlantId::new("US-01"),
                qty_per: dec("1"),
                measured_min_gap_mm: min_gap,
                measured_interference_mm3: interference,
                cost_delta: Decimal::ZERO,
                delivery_recovery_days: 5,
                draft_po: None,
            },
        };
        let err = queue
            .propose(&store, &agent, req)
            .expect_err(&format!("propose must reject {label}"));
        assert!(
            matches!(err, ErpError::Validation(_)),
            "expected Validation for {label}, got {err:?}"
        );
    }

    // Also verify execute_default_action independently rejects a tampered negative-gap proposal
    // injected directly into EventStore (defense-in-depth at execution time).
    let tampered_store = InMemoryEventStore::new();
    let prop_id = "PROP-TAMPERED-NEG-GAP";
    let tampered_prop = bomcad_copilots::ApprovalProposal {
        id: prop_id.into(),
        copilot_kind: CopilotKind::ShortageReschedule,
        company: CompanyCode::new("US01"),
        plant: Some(PlantId::new("US-01")),
        title: "Tampered negative gap swap".into(),
        summary: "Injected directly".into(),
        severity: ProposalSeverity::High,
        status: ProposalStatus::PendingApproval,
        proposed_by_actor: agent.id.clone(),
        proposed_at: Utc::now(),
        required_human_roles: vec![Role::Engineer],
        evidence: serde_json::json!({}),
        action_payload: ProposalAction::ApprovedSubstituteSwap {
            parent_part_id: PartId::new("ASSY-A"),
            original_part_id: PartId::new("PART-OLD"),
            substitute_part_id: PartId::new("PART-CLASH"),
            plant: PlantId::new("US-01"),
            qty_per: dec("1"),
            measured_min_gap_mm: -12.0,
            measured_interference_mm3: -500.0,
            cost_delta: Decimal::ZERO,
            delivery_recovery_days: 5,
            draft_po: None,
        },
        decided_by: None,
        decided_at: None,
        decision_note: None,
        executed_by: None,
        executed_at: None,
        execution_result: None,
    };
    let env = bomcad_erp_core::EventEnvelope::new(
        CompanyCode::new("US01"),
        Some(PlantId::new("US-01")),
        &agent.id,
        "test-inject",
        "copilot_proposal",
        prop_id,
        "copilot.proposed",
        serde_json::to_value(&tampered_prop).unwrap(),
    );
    tampered_store.append(&[env]).unwrap();
    let mut replayed_q = ApprovalQueue::replay(&tampered_store).unwrap();
    replayed_q
        .approve(&tampered_store, prop_id, &engineer, Some("approve".into()))
        .unwrap();
    let exec_err = replayed_q
        .execute(&tampered_store, prop_id, &engineer)
        .expect_err("execute must reject negative gap/interference even if injected in EventStore");
    assert!(
        matches!(exec_err, ErpError::Validation(_)),
        "expected Validation on tampered execute, got {exec_err:?}"
    );
}

#[test]
fn regression_rt4_p1_01_shortage_copilot_all_pairs_sweep_rejects_unlisted_solid_collision() {
    use bomcad_configurator::geometry::box_solid;

    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = agent_actor("US01");

    // 3-solid assembly scene:
    // - substitute: [0..10]^3
    // - housing:    [20..30]^3 (clearly separated from substitute -> explicit FitSpec PASSES)
    // - frame:      [2..12]^3  (overlaps substitute on [2..10]^3 = 8*8*8 = 512 mm³, NOT in FitSpec!)
    let substitute = box_solid("substitute", [0.0, 0.0, 0.0], [10.0, 10.0, 10.0], None).unwrap();
    let housing = box_solid("housing", [20.0, 20.0, 20.0], [30.0, 30.0, 30.0], None).unwrap();
    let frame = box_solid("frame", [2.0, 2.0, 2.0], [12.0, 12.0, 12.0], None).unwrap();
    let scene = finalize_scene(
        vec![substitute, housing, frame],
        serde_json::json!({"scene": "shortage-3solid-collision"}),
    )
    .unwrap();

    let mut initial_stock = BTreeMap::new();
    initial_stock.insert(PartId::new("ASSY-3S"), Decimal::ZERO);
    initial_stock.insert(PartId::new("ORIG-PART"), Decimal::ZERO);

    let mrp_input = MrpInput {
        planning_date: d(2026, 4, 1),
        calendar: BusinessCalendar::standard_mon_fri("US-01-STD"),
        parts: vec![
            MrpPart {
                part_id: PartId::new("ASSY-3S"),
                plant: PlantId::new("US-01"),
                lead_days: 1,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("200"),
            },
            MrpPart {
                part_id: PartId::new("ORIG-PART"),
                plant: PlantId::new("US-01"),
                lead_days: 20,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("50"),
            },
        ],
        bom_edges: vec![BomEdge::new("ASSY-3S", "ORIG-PART", dec("1"))],
        independent_demands: vec![IndependentDemand {
            id: "SO-3S-1".into(),
            source: DemandSource::SalesOrder,
            part_id: PartId::new("ASSY-3S"),
            plant: PlantId::new("US-01"),
            qty: dec("5"),
            due_date: d(2026, 4, 5),
        }],
        initial_stock,
        scheduled_receipts: Vec::new(),
    };

    let candidate = SubstituteCandidate {
        substitute_part_id: PartId::new("SUB-COLLIDING"),
        replaces_part_id: PartId::new("ORIG-PART"),
        parent_part_id: Some(PartId::new("ASSY-3S")),
        description: "Colliding Substitute".into(),
        vendor_id: VendorId::new("V-SUB"),
        unit: Unit::Ea,
        unit_cost: dec("55"),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lead_days: 2,
        initial_stock: dec("20"),
        assembly_scene: scene,
        // Only checks substitute vs housing (passes!), omitting colliding frame!
        fit_specs: vec![SubstituteFitSpec::clearance(
            "fit-sub-housing",
            "Substitute vs Housing",
            "substitute",
            "housing",
            1.0,
        )],
    };

    let report = run_shortage_copilot(
        &ShortageCopilotRequest {
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            functional_currency: Currency::USD,
            mrp_input,
            baseline_mrp: None,
            aps_config: None,
            cross_plant_options: Vec::new(),
            expedite_options: Vec::new(),
            substitute_candidates: vec![candidate],
            fit_options: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("shortage copilot runs");

    assert_eq!(
        report.verified_substitutes.len(),
        0,
        "substitute colliding with unlisted frame solid must NOT be verified"
    );
    assert_eq!(report.rejected_substitutes.len(), 1);
    assert!(
        report.rejected_substitutes[0].total_interference_mm3 > 400.0,
        "expected ~512 mm³ interference with unlisted frame solid, got {}",
        report.rejected_substitutes[0].total_interference_mm3
    );
    assert!(
        !report
            .proposals
            .iter()
            .any(|p| matches!(p.action_payload, ProposalAction::ApprovedSubstituteSwap { .. })),
        "must not enqueue ApprovedSubstituteSwap for colliding substitute"
    );
}

#[test]
fn regression_rt4_p5_p1_01_b1_bom_cycle_repair_resolves_shadow_skus_via_u_corp_matnr() {
    use bomcad_copilots::{SapTargetSystem, execute_and_apply_sap_repairs};

    let as_of = d(2026, 6, 15);
    let mut fx = FxTable::new();
    fx.add_rate(Currency::USD, Currency::MXN, dec("18.00"), d(2026, 6, 1), "ECB")
        .unwrap();

    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    s4.mara = vec![
        MaraRow {
            matnr: "CORP-SUB-A".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Corporate Subassembly A".into(),
            brgew: dec("2.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "CORP-SUB-B".into(),
            mtart: "HALB".into(),
            meins: "EA".into(),
            maktx: "Corporate Subassembly B".into(),
            brgew: dec("2.5"),
            gewei: "KG".into(),
        },
    ];

    // Regional B1 shadow SKUs differ from corporate MATNRs via OITM.U_CorpMatnr!
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![
        OitmRow {
            item_code: "MX-SUB-A".into(),
            item_name: "Subensamble Regional A".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("100.00"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "CORP-SUB-A".into(),
        },
        OitmRow {
            item_code: "MX-SUB-B".into(),
            item_name: "Subensamble Regional B".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("120.00"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "CORP-SUB-B".into(),
        },
    ];
    b1.oitt = vec![
        OittRow {
            code: "MX-SUB-A".into(),
            tree_type: "P".into(),
            quantity: Decimal::ONE,
            to_wh: "MTY-01".into(),
        },
        OittRow {
            code: "MX-SUB-B".into(),
            tree_type: "P".into(),
            quantity: Decimal::ONE,
            to_wh: "MTY-01".into(),
        },
    ];
    b1.itt1 = vec![
        Itt1Row {
            father: "MX-SUB-A".into(),
            code: "MX-SUB-B".into(),
            quantity: Decimal::ONE,
            warehouse: "MTY-01".into(),
            issue_mthd: "B".into(),
        },
        Itt1Row {
            father: "MX-SUB-B".into(),
            code: "MX-SUB-A".into(),
            quantity: Decimal::ONE,
            warehouse: "MTY-01".into(),
            issue_mthd: "B".into(),
        },
    ];

    let snapshot = SapLandscapeSnapshot::new("B1-SHADOW-SKU-CYCLE", as_of)
        .with_s4(s4)
        .with_b1(b1)
        .with_fx_table(fx);

    let before_report =
        federate_and_audit(&snapshot, &InMemoryEventStore::new()).expect("initial SAP audit");
    assert_eq!(
        before_report.summary.total_anomalies, 1,
        "expected exactly 1 BOM-CYCLE anomaly before repair, got: {:?}",
        before_report.anomalies
    );
    assert_eq!(before_report.anomalies[0].code, "BOM-CYCLE");

    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let admin = Actor::system_admin("b1-cycle-admin");

    let copilot_report =
        run_sap_repair_copilot(&before_report, &snapshot, &mut queue, &store, &agent)
            .expect("propose B1 cycle repair");
    assert_eq!(copilot_report.proposals.len(), 1);
    let prop = &copilot_report.proposals[0];
    assert!(matches!(
        prop.action_payload,
        ProposalAction::BreakSapBomCycle {
            target_system: SapTargetSystem::BusinessOne,
            ..
        }
    ));
    assert_eq!(
        prop.evidence["matched_itt1_edges"]
            .as_array()
            .map(Vec::len),
        Some(1),
        "evidence must surface the matched local ITT1 shadow-SKU edge"
    );

    queue
        .approve(&store, &prop.id, &admin, Some("Break shadow-SKU B1 cycle".into()))
        .expect("human approves cycle repair");

    let (executed, verification) = execute_and_apply_sap_repairs(
        &mut queue,
        &store,
        &admin,
        std::slice::from_ref(&prop.id),
        &snapshot,
    )
    .expect("execute and apply B1 shadow-SKU cycle repair");

    assert_eq!(executed.len(), 1);
    assert_eq!(executed[0].status, ProposalStatus::Executed);
    assert!(
        verification.applied_proposal_ids.contains(&prop.id),
        "B1 shadow-SKU BreakSapBomCycle must be applied, got applied_proposal_ids={:?}",
        verification.applied_proposal_ids
    );
    assert_eq!(
        verification.repaired_snapshot.b1_extracts[0].itt1.len(),
        1,
        "cyclic ITT1 back-edge must be removed from B1 extract"
    );
    assert_eq!(
        verification.anomalies_after, 0,
        "BOM-CYCLE must be eliminated after repair; remaining: {:?}",
        verification.after_report.anomalies
    );
    assert!(
        !verification
            .after_report
            .anomalies
            .iter()
            .any(|a| a.code == "BOM-CYCLE")
    );
    assert!(
        verification
            .eliminated_anomaly_codes
            .contains(&"BOM-CYCLE".to_string())
    );

    // Partial canonicalization: edge_parent as local ItemCode ("MX-SUB-B") and edge_child as
    // corporate U_CorpMatnr ("CORP-SUB-A") must also match and remove the cyclic ITT1 row.
    let mixed_prop = queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-B1-MIXED-CANON".into()),
                copilot_kind: CopilotKind::SapDirtyDataRepair,
                company: CompanyCode::new("MX01"),
                plant: Some(PlantId::new("MX-01")),
                title: "Break B1 cycle with mixed local/corp edge".into(),
                summary: "Test partial canonicalization matching on ITT1".into(),
                severity: ProposalSeverity::Critical,
                required_human_roles: vec![Role::Engineer],
                evidence: serde_json::json!({}),
                action_payload: ProposalAction::BreakSapBomCycle {
                    target_system: SapTargetSystem::BusinessOne,
                    company: CompanyCode::new("MX01"),
                    plant: Some(PlantId::new("MX-01")),
                    cycle_path: vec![
                        "CORP-SUB-A".into(),
                        "MX-SUB-B".into(),
                        "CORP-SUB-A".into(),
                    ],
                    edge_parent: "MX-SUB-B".into(),
                    edge_child: "CORP-SUB-A".into(),
                    bom_id: None,
                },
            },
        )
        .unwrap();
    let approved_mixed = queue
        .approve(&store, &mixed_prop.id, &admin, Some("approve mixed".into()))
        .unwrap();
    let mixed_ver = apply_approved_repairs(&snapshot, &[approved_mixed])
        .expect("mixed local/corp B1 cycle break succeeds");
    assert!(mixed_ver.applied_proposal_ids.contains(&mixed_prop.id));
    assert_eq!(mixed_ver.repaired_snapshot.b1_extracts[0].itt1.len(), 1);
    assert_eq!(mixed_ver.anomalies_after, 0);
}

#[test]
fn regression_rt4_p6_p1_01_post_ap_invoice_blocks_spoofed_preview_and_embedded_invoice_mismatch() {
    use bomcad_erp_core::{FiscalPeriod, JournalEntry, JournalLine, Money, accounts};
    let store = InMemoryEventStore::new();
    let us01 = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let agent = Actor {
        id: "agent-ap".into(),
        display_name: "AP Agent".into(),
        roles: vec![Role::Agent],
        allowed_companies: vec![us01.clone()],
        allowed_plants: vec![plant.clone()],
    };
    let buyer_wh = Actor {
        id: "ops-us".into(),
        display_name: "Ops".into(),
        roles: vec![Role::Buyer, Role::WarehouseOperator],
        allowed_companies: vec![us01.clone()],
        allowed_plants: vec![plant.clone()],
    };
    let accountant = Actor {
        id: "acct-us".into(),
        display_name: "Accountant".into(),
        roles: vec![Role::Accountant],
        allowed_companies: vec![us01.clone()],
        allowed_plants: vec![plant.clone()],
    };

    let mut po = PurchaseOrder::draft(
        "PO-100",
        us01.clone(),
        plant.clone(),
        VendorId::new("V-ACTUAL"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("P-100"),
            description: "Servo".into(),
            ordered_qty: dec("100"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &buyer_wh,
        &store,
        "w1",
    )
    .unwrap();
    po.approve(&buyer_wh, &store, "w1").unwrap();
    po.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-100".into(),
            receipt_date: d(2026, 6, 1),
            delivery_note: None,
            fx_rate_to_functional: None,
            lines: vec![GoodsReceiptLineInput {
                po_line_no: 1,
                quantity_received: dec("100"),
                lot_id: None,
                storage_location: None,
            }],
        },
        &buyer_wh,
        &store,
        "w1",
    )
    .unwrap();

    let mut queue = ApprovalQueue::new();
    let benign_preview_je = JournalEntry {
        id: "JE-INV-INV-BENIGN".into(),
        company: us01.clone(),
        posting_date: d(2026, 6, 2),
        document_date: d(2026, 6, 2),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "INV-BENIGN".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "agent-ap".into(),
        lines: vec![
            JournalLine::debit(accounts::GR_IR_CLEARING, dec("10.00"), Currency::USD, "GR/IR"),
            JournalLine::credit(accounts::ACCOUNTS_PAYABLE, dec("10.00"), Currency::USD, "AP"),
        ],
    };

    // (A) Exact attack from RT4-P6-P1-01: benign $10 preview/summary hiding $10,000 embedded VendorInvoice.
    let exfil_vi = bomcad_procure::VendorInvoice {
        invoice_id: "INV-EXFIL".into(),
        company: us01.clone(),
        vendor_id: VendorId::new("V-ACTUAL"),
        po_id: "PO-WRONG".into(),
        invoice_date: d(2026, 6, 2),
        posting_date: d(2026, 6, 2),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![bomcad_procure::VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-100"),
            invoiced_qty: dec("100"),
            invoiced_unit_price: dec("100.00"),
            invoiced_amount: Some(dec("10000.00")),
        }],
    };
    let err_spoof = queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-EXFIL".into()),
                copilot_kind: CopilotKind::InvoiceThreeWayMatch,
                company: us01.clone(),
                plant: Some(plant.clone()),
                title: "Benign $10 AP invoice".into(),
                summary: "Looks like $10 to V-BENIGN".into(),
                severity: ProposalSeverity::Info,
                required_human_roles: vec![Role::Accountant],
                evidence: serde_json::json!({}),
                action_payload: ProposalAction::PostApInvoice {
                    invoice_id: "INV-BENIGN".into(),
                    po_id: "PO-100".into(),
                    vendor_id: VendorId::new("V-BENIGN"),
                    format: "xrechnung".into(),
                    total_invoice_amount: Money::new(dec("10.00"), Currency::USD),
                    total_gr_ir_amount: Money::new(dec("10.00"), Currency::USD),
                    total_ppv: Money::zero(Currency::USD),
                    fiscal_uuid: None,
                    journal_entry_preview: Box::new(benign_preview_je.clone()),
                    vendor_invoice: Box::new(exfil_vi),
                },
            },
        )
        .expect_err("spoofed PostApInvoice proposal must be rejected at propose()");
    assert!(matches!(err_spoof, ErpError::Validation(_)));

    // (B) Even if invoice_id/po_id/vendor_id match, an amount mismatch ($10 declared vs $10,000 embedded) is rejected!
    let matching_id_big_amt_vi = bomcad_procure::VendorInvoice {
        invoice_id: "INV-BENIGN".into(),
        company: us01.clone(),
        vendor_id: VendorId::new("V-ACTUAL"),
        po_id: "PO-100".into(),
        invoice_date: d(2026, 6, 2),
        posting_date: d(2026, 6, 2),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![bomcad_procure::VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-100"),
            invoiced_qty: dec("100"),
            invoiced_unit_price: dec("100.00"),
            invoiced_amount: Some(dec("10000.00")),
        }],
    };
    let err_amt = queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-AMT-SPOOF".into()),
                copilot_kind: CopilotKind::InvoiceThreeWayMatch,
                company: us01.clone(),
                plant: Some(plant.clone()),
                title: "Benign $10 AP invoice".into(),
                summary: "Amount mismatch".into(),
                severity: ProposalSeverity::Info,
                required_human_roles: vec![Role::Accountant],
                evidence: serde_json::json!({}),
                action_payload: ProposalAction::PostApInvoice {
                    invoice_id: "INV-BENIGN".into(),
                    po_id: "PO-100".into(),
                    vendor_id: VendorId::new("V-ACTUAL"),
                    format: "xrechnung".into(),
                    total_invoice_amount: Money::new(dec("10.00"), Currency::USD),
                    total_gr_ir_amount: Money::new(dec("10.00"), Currency::USD),
                    total_ppv: Money::zero(Currency::USD),
                    fiscal_uuid: None,
                    journal_entry_preview: Box::new(benign_preview_je),
                    vendor_invoice: Box::new(matching_id_big_amt_vi),
                },
            },
        )
        .expect_err("amount-spoofed PostApInvoice must be rejected at propose()");
    assert!(matches!(err_amt, ErpError::Validation(_)));

    // (C) Legitimate, strictly reconciled PostApInvoice proposes, approves, and executes cleanly!
    let valid_vi = bomcad_procure::VendorInvoice {
        invoice_id: "INV-OK-100".into(),
        company: us01.clone(),
        vendor_id: VendorId::new("V-ACTUAL"),
        po_id: "PO-100".into(),
        invoice_date: d(2026, 6, 2),
        posting_date: d(2026, 6, 2),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![bomcad_procure::VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-100"),
            invoiced_qty: dec("10"),
            invoiced_unit_price: dec("100.00"),
            invoiced_amount: Some(dec("1000.00")),
        }],
    };
    let valid_je = JournalEntry {
        id: "JE-INV-INV-OK-100".into(),
        company: us01.clone(),
        posting_date: d(2026, 6, 2),
        document_date: d(2026, 6, 2),
        period: FiscalPeriod::new(2026, 6).unwrap(),
        reference: "INV-OK-100".into(),
        source_event_id: None,
        reverses_entry_id: None,
        posted_by: "agent-ap".into(),
        lines: vec![
            JournalLine::debit(accounts::GR_IR_CLEARING, dec("1000.00"), Currency::USD, "GR/IR"),
            JournalLine::credit(accounts::ACCOUNTS_PAYABLE, dec("1000.00"), Currency::USD, "AP"),
        ],
    };
    let ok_prop = queue
        .propose(
            &store,
            &agent,
            ProposalRequest {
                id: Some("PROP-OK-100".into()),
                copilot_kind: CopilotKind::InvoiceThreeWayMatch,
                company: us01,
                plant: Some(plant),
                title: "Valid $1000 AP invoice".into(),
                summary: "Reconciled".into(),
                severity: ProposalSeverity::Info,
                required_human_roles: vec![Role::Accountant],
                evidence: serde_json::json!({}),
                action_payload: ProposalAction::PostApInvoice {
                    invoice_id: "INV-OK-100".into(),
                    po_id: "PO-100".into(),
                    vendor_id: VendorId::new("V-ACTUAL"),
                    format: "xrechnung".into(),
                    total_invoice_amount: Money::new(dec("1000.00"), Currency::USD),
                    total_gr_ir_amount: Money::new(dec("1000.00"), Currency::USD),
                    total_ppv: Money::zero(Currency::USD),
                    fiscal_uuid: None,
                    journal_entry_preview: Box::new(valid_je),
                    vendor_invoice: Box::new(valid_vi),
                },
            },
        )
        .unwrap();
    queue.approve(&store, &ok_prop.id, &accountant, None).unwrap();
    queue.execute(&store, &ok_prop.id, &accountant).unwrap();
}

#[test]
fn regression_rt4_p6_p1_04_sap_repair_breaks_overlapping_bom_cycles_in_single_pass() {
    let as_of = d(2026, 6, 15);
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    for (idx, (p, c)) in [
        ("A", "D"),
        ("D", "C"),
        ("C", "B"),
        ("B", "D"),
        ("D", "E"),
        ("E", "B"),
    ]
    .iter()
    .enumerate()
    {
        s4.stpo.push(StpoRow {
            stlnr: format!("OV{idx}"),
            matnr: (*p).into(),
            idnrk: (*c).into(),
            menge: dec("1"),
            meins: "EA".into(),
            dumps: String::new(),
            datuv: None,
            datub: None,
            posnr: "0010".into(),
            werks: "US-01".into(),
        });
    }
    let snapshot = SapLandscapeSnapshot::new("OVERLAP-REPAIR", as_of).with_s4(s4);
    let before = federate_and_audit(&snapshot, &InMemoryEventStore::new()).expect("before audit");
    assert!(
        before.anomalies.iter().any(|a| a.code == "BOM-CYCLE"),
        "expected BOM-CYCLE before repair"
    );

    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let admin = Actor::system_admin("admin");

    let run = run_sap_repair_copilot(&before, &snapshot, &mut queue, &store, &agent)
        .expect("run sap repair copilot");
    let mut approved = Vec::new();
    for prop in &run.proposals {
        if matches!(prop.action_payload, ProposalAction::BreakSapBomCycle { .. }) {
            approved.push(queue.approve(&store, &prop.id, &admin, None).unwrap());
        }
    }
    assert!(!approved.is_empty());

    let ver = apply_approved_repairs(&snapshot, &approved)
        .expect("apply approved overlapping cycle repairs");
    assert!(
        !ver.after_report.anomalies.iter().any(|a| a.code == "BOM-CYCLE"),
        "single-pass BreakSapBomCycle must eliminate ALL overlapping cycles, remaining: {:?}",
        ver.after_report.anomalies
    );
}

// ============================================================================
// Wave 8 Pass 7 Permanent Regression Tests (RT4-P7-001)
// ============================================================================

#[test]
fn regression_rt4_p7_001_concurrent_post_ap_invoice_po_occ_blocks_overbilling_and_double_posting() {
    use std::sync::{Arc, Barrier};

    use bomcad_erp_core::{
        accounts, Checkpoint, ErpResult, EventEnvelope, EventFilter, EventId, EventStore,
        FiscalPeriod, JournalEntry, JournalLine, Money,
    };
    use bomcad_finance::FinanceEngine;
    use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest};
    use bomcad_procure::{
        GoodsReceiptLineInput, GoodsReceiptRequest, PoLine, PurchaseOrder, VendorInvoice,
        VendorInvoiceLine,
    };

    // Synchronizing EventStore wrapper that parks two concurrent threads at the exact
    // guarded commit boundary to deterministically trigger a race.
    struct RaceEventStore {
        inner: InMemoryEventStore,
        barrier: Barrier,
    }

    impl EventStore for RaceEventStore {
        fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
            self.inner.append(events)
        }
        fn append_expected_all(
            &self,
            expected: &[(&str, &str, u64)],
            events: &[EventEnvelope],
        ) -> ErpResult<Vec<EventEnvelope>> {
            if events.iter().any(|e| e.event_type == "po.invoice_matched") {
                self.barrier.wait();
            }
            self.inner.append_expected_all(expected, events)
        }
        fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
            self.inner.query(filter)
        }
        fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
            self.inner.get(id)
        }
        fn latest_seq(&self) -> ErpResult<u64> {
            self.inner.latest_seq()
        }
        fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
            self.inner.latest_checkpoint(company)
        }
        fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
            self.inner.save_checkpoint(cp)
        }
    }

    let us01 = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let admin = Actor::system_admin("admin");
    let agent = global_agent_actor();
    let accountant = Actor {
        id: "acct-race".into(),
        display_name: "Race Accountant".into(),
        roles: vec![Role::Accountant],
        allowed_companies: vec![us01.clone()],
        allowed_plants: vec![],
    };

    // Run BOTH scenarios:
    // (1) Distinct invoices (`INV-RACE-A`, `INV-RACE-B`) racing for full 10 units on same PO.
    // (2) Duplicate invoice (`INV-DUP`, `INV-DUP`) across two proposals racing on same PO.
    for (label, inv_a, inv_b) in [
        ("distinct-invoices", "INV-RACE-A", "INV-RACE-B"),
        ("duplicate-invoice", "INV-RACE-DUP", "INV-RACE-DUP"),
    ] {
        let store = Arc::new(RaceEventStore {
            inner: InMemoryEventStore::new(),
            barrier: Barrier::new(2),
        });
        let policy = LedgerPolicy::new(Currency::USD);

        let mut po = PurchaseOrder::draft(
            "PO-RACE-1",
            us01.clone(),
            plant.clone(),
            VendorId::new("V-RACE"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![PoLine {
                line_no: 1,
                part_id: PartId::new("PART-RACE"),
                description: "Race Part".into(),
                ordered_qty: dec("10"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(d(2026, 6, 30)),
            }],
            &admin,
            store.as_ref(),
            "test",
        )
        .unwrap();
        po.approve(&admin, store.as_ref(), "test").unwrap();
        po.receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-RACE-1".into(),
                receipt_date: d(2026, 6, 1),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: dec("10"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            store.as_ref(),
            "test",
        )
        .unwrap();
        LedgerService::post_movement(
            store.as_ref(),
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "US01",
                "US-01",
                "MAIN",
                "PART-RACE",
                bomcad_erp_core::Qty::each(10),
                dec("100.00"),
                d(2026, 6, 1),
                "PO-RACE-1",
            ),
        )
        .unwrap();

        let make_prop = |prop_id: &str, inv_id: &str, je_id: &str| {
            let vi = VendorInvoice {
                invoice_id: inv_id.into(),
                company: us01.clone(),
                vendor_id: VendorId::new("V-RACE"),
                po_id: "PO-RACE-1".into(),
                invoice_date: d(2026, 6, 2),
                posting_date: d(2026, 6, 2),
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
                lines: vec![VendorInvoiceLine {
                    line_no: 1,
                    po_line_no: 1,
                    part_id: PartId::new("PART-RACE"),
                    invoiced_qty: dec("10"),
                    invoiced_unit_price: dec("100.00"),
                    invoiced_amount: Some(dec("1000.00")),
                }],
            };
            let je = JournalEntry {
                id: je_id.into(),
                company: us01.clone(),
                posting_date: d(2026, 6, 2),
                document_date: d(2026, 6, 2),
                period: FiscalPeriod::new(2026, 6).unwrap(),
                reference: inv_id.into(),
                source_event_id: None,
                reverses_entry_id: None,
                posted_by: "agent-ap".into(),
                lines: vec![
                    JournalLine::debit(
                        accounts::GR_IR_CLEARING,
                        dec("1000.00"),
                        Currency::USD,
                        "GR/IR",
                    ),
                    JournalLine::credit(
                        accounts::ACCOUNTS_PAYABLE,
                        dec("1000.00"),
                        Currency::USD,
                        "AP",
                    ),
                ],
            };
            ProposalRequest {
                id: Some(prop_id.into()),
                copilot_kind: CopilotKind::InvoiceThreeWayMatch,
                company: us01.clone(),
                plant: Some(plant.clone()),
                title: format!("AP invoice {inv_id}"),
                summary: "Concurrent PO race test".into(),
                severity: ProposalSeverity::Info,
                required_human_roles: vec![Role::Accountant],
                evidence: serde_json::json!({}),
                action_payload: ProposalAction::PostApInvoice {
                    invoice_id: inv_id.into(),
                    po_id: "PO-RACE-1".into(),
                    vendor_id: VendorId::new("V-RACE"),
                    format: "xrechnung".into(),
                    total_invoice_amount: Money::new(dec("1000.00"), Currency::USD),
                    total_gr_ir_amount: Money::new(dec("1000.00"), Currency::USD),
                    total_ppv: Money::zero(Currency::USD),
                    fiscal_uuid: None,
                    journal_entry_preview: Box::new(je),
                    vendor_invoice: Box::new(vi),
                },
            }
        };

        let mut seed_q = ApprovalQueue::new();
        seed_q
            .propose(store.as_ref(), &agent, make_prop("PROP-RACE-A", inv_a, "JE-RACE-A"))
            .unwrap();
        seed_q
            .propose(store.as_ref(), &agent, make_prop("PROP-RACE-B", inv_b, "JE-RACE-B"))
            .unwrap();
        seed_q.approve(store.as_ref(), "PROP-RACE-A", &accountant, None).unwrap();
        seed_q.approve(store.as_ref(), "PROP-RACE-B", &accountant, None).unwrap();

        let s1 = Arc::clone(&store);
        let s2 = Arc::clone(&store);
        let a1 = accountant.clone();
        let a2 = accountant.clone();

        let t1 = std::thread::spawn(move || {
            let mut q = ApprovalQueue::replay(s1.as_ref()).unwrap();
            q.execute(s1.as_ref(), "PROP-RACE-A", &a1)
        });
        let t2 = std::thread::spawn(move || {
            let mut q = ApprovalQueue::replay(s2.as_ref()).unwrap();
            q.execute(s2.as_ref(), "PROP-RACE-B", &a2)
        });

        let r1 = t1.join().unwrap();
        let r2 = t2.join().unwrap();
        let ok_count = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
        assert_eq!(
            ok_count, 1,
            "{label}: exactly ONE concurrent PostApInvoice proposal must succeed, got r1={r1:?}, r2={r2:?}"
        );
        let err = r1.err().or_else(|| r2.err()).unwrap();
        assert!(
            matches!(err, ErpError::ConcurrencyConflict { .. } | ErpError::Validation(_)),
            "{label}: losing thread must fail cleanly with ConcurrencyConflict or Validation, got {err:?}"
        );

        // Verify PO invoiced_qty == 10 (NOT 20!) and GL GR/IR == 0.00, AP == -1000.00!
        let replayed_po =
            PurchaseOrder::replay_from_store_for_company(store.as_ref(), &us01, "PO-RACE-1")
                .unwrap();
        assert_eq!(replayed_po.lines[0].received_qty, dec("10"));
        assert_eq!(
            replayed_po.lines[0].invoiced_qty,
            dec("10"),
            "{label}: PO must never be over-invoiced"
        );

        let finance = FinanceEngine::new("verify-race");
        let tb = finance
            .trial_balance(store.as_ref(), &us01, d(2026, 6, 30))
            .unwrap();
        assert!(tb.is_balanced);
        assert_eq!(
            tb.account_debit_minus_credit(accounts::GR_IR_CLEARING),
            Decimal::ZERO,
            "{label}: GR/IR 2110 must clear to exact 0.00"
        );
        assert_eq!(
            tb.account_debit_minus_credit(accounts::ACCOUNTS_PAYABLE),
            dec("-1000.00"),
            "{label}: AP 2100 must record single $1000 credit, never doubled"
        );
        let bills = finance.open_ap_items(store.as_ref(), &us01, d(2026, 6, 30)).unwrap();
        assert_eq!(bills.len(), 1);
        assert_eq!(bills[0].open_amount, dec("1000"));
        // Verify copilot.execution_failed was persisted for the losing proposal.
        let failed_events = store
            .query(&EventFilter {
                event_type: Some("copilot.execution_failed".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(failed_events.len(), 1, "{label}: losing proposal must log execution_failed");
    }
}

#[test]
fn regression_rt4_p8_001_rescue_b1_stockout_sto_and_sap_docs_unique_across_same_order_items() {
    use std::collections::BTreeSet;
    use bomcad_copilots::CopilotOperationsProjection;

    let as_of = d(2026, 6, 15);
    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, dec("1.10"), as_of, "ECB").unwrap();
    fx.add_rate(Currency::USD, Currency::EUR, dec("0.9091"), as_of, "ECB").unwrap();
    fx.add_rate(Currency::MXN, Currency::USD, dec("0.055"), as_of, "BANXICO").unwrap();
    fx.add_rate(Currency::USD, Currency::MXN, dec("18.18"), as_of, "BANXICO").unwrap();

    // S/4HANA donor plant DE01 has surplus stock of BOTH PART-A and PART-B, plus MB51 and ACDOCA rows.
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("DE01", Currency::EUR)
        .with_plant("DE01", "DE01");
    s4.mara = vec![
        MaraRow {
            matnr: "PART-A".into(),
            maktx: "Drive Shaft A".into(),
            meins: "EA".into(),
            mtart: "HALB".into(),
            brgew: dec("4.0"),
            gewei: "KG".into(),
        },
        MaraRow {
            matnr: "PART-B".into(),
            maktx: "Gear Housing B".into(),
            meins: "EA".into(),
            mtart: "HALB".into(),
            brgew: dec("6.0"),
            gewei: "KG".into(),
        },
    ];
    s4.marc = vec![
        MarcRow {
            matnr: "PART-A".into(),
            werks: "DE01".into(),
            dismm: "PD".into(),
            plifz: 5,
            eisbe: dec("5"),
            beskz: "F".into(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "PART-B".into(),
            werks: "DE01".into(),
            dismm: "PD".into(),
            plifz: 5,
            eisbe: dec("5"),
            beskz: "F".into(),
            sobsl: String::new(),
        },
    ];
    s4.mard = vec![
        MardRow {
            matnr: "PART-A".into(),
            werks: "DE01".into(),
            lgort: "FG01".into(),
            labst: dec("50"),
            insme: Decimal::ZERO,
            speme: Decimal::ZERO,
        },
        MardRow {
            matnr: "PART-B".into(),
            werks: "DE01".into(),
            lgort: "FG01".into(),
            labst: dec("40"),
            insme: Decimal::ZERO,
            speme: Decimal::ZERO,
        },
    ];
    s4.mb51 = vec![
        Mb51Row {
            mblnr: "5000000001".into(),
            bwart: "561".into(),
            matnr: "PART-A".into(),
            werks: "DE01".into(),
            lgort: "FG01".into(),
            menge: dec("50"),
            dmbtr: dec("5000.00"),
            waers: "EUR".into(),
            budat: d(2026, 6, 1),
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: String::new(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "5000000002".into(),
            bwart: "561".into(),
            matnr: "PART-B".into(),
            werks: "DE01".into(),
            lgort: "FG01".into(),
            menge: dec("40"),
            dmbtr: dec("8000.00"),
            waers: "EUR".into(),
            budat: d(2026, 6, 1),
            meins: "EA".into(),
            shkzg: "S".into(),
            ebeln: String::new(),
            aufnr: String::new(),
        },
    ];
    s4.acdoca = vec![
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "1900000001".into(),
            docln: "000001".into(),
            racct: "1320".into(),
            tsl: dec("13000.00"),
            rtcur: "EUR".into(),
            hsl: dec("13000.00"),
            rhcur: "EUR".into(),
            budat: d(2026, 6, 1),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Opening inventory".into(),
        },
        AcdocaRow {
            rbukrs: "DE01".into(),
            belnr: "1900000001".into(),
            docln: "000002".into(),
            racct: "3100".into(),
            tsl: dec("-13000.00"),
            rtcur: "EUR".into(),
            hsl: dec("-13000.00"),
            rhcur: "EUR".into(),
            budat: d(2026, 6, 1),
            vbund: String::new(),
            ps_posid: String::new(),
            sgtxt: "Opening equity".into(),
        },
    ];

    // B1 regional plant MX01 has ONE sales order ORDR doc_num="5001" with TWO stocked-out lines (PART-A & PART-B).
    let mut b1 = B1Extract::new("MX01", "MX-01", Currency::MXN);
    b1.oitm = vec![
        OitmRow {
            item_code: "MX-PART-A".into(),
            item_name: "Drive Shaft A".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("2000.00"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "PART-A".into(),
        },
        OitmRow {
            item_code: "MX-PART-B".into(),
            item_name: "Gear Housing B".into(),
            invntry_uom: "EA".into(),
            buy_unit_msr: "EA".into(),
            avg_price: dec("4000.00"),
            on_hand: Decimal::ZERO,
            u_corp_matnr: "PART-B".into(),
        },
    ];
    b1.ocrd = vec![OcrdRow {
        card_code: "C-MX-5001".into(),
        card_name: "Monterrey Industrial SA".into(),
        card_type: "C".into(),
        lic_trad_num: "MIN900101AB1".into(),
        currency: "MXN".into(),
        u_intercompany_code: String::new(),
    }];
    b1.oign = vec![OignRow {
        doc_entry: 1,
        doc_num: "GR-OPEN-1".into(),
        doc_date: d(2026, 6, 1),
        item_code: "MX-PART-A".into(),
        whs_code: "MTY-01".into(),
        quantity: Decimal::ZERO,
        price: dec("2000.00"),
        currency: "MXN".into(),
        comments: "Seed GR movement log".into(),
    }];
    b1.ordr = vec![OrdrRow {
        doc_entry: 5001,
        doc_num: "5001".into(),
        card_code: "C-MX-5001".into(),
        doc_date: d(2026, 6, 12),
        doc_due_date: d(2026, 6, 22),
        doc_cur: "MXN".into(),
        doc_status: "O".into(),
    }];
    b1.rdr1 = vec![
        Rdr1Row {
            doc_entry: 5001,
            line_num: 0,
            item_code: "MX-PART-A".into(),
            quantity: dec("10"),
            price: dec("3000.00"),
            whs_code: "MTY-01".into(),
            ship_date: Some(d(2026, 6, 22)),
            open_qty: Some(dec("10")),
        },
        Rdr1Row {
            doc_entry: 5001,
            line_num: 1,
            item_code: "MX-PART-B".into(),
            quantity: dec("8"),
            price: dec("6000.00"),
            whs_code: "MTY-01".into(),
            ship_date: Some(d(2026, 6, 22)),
            open_qty: Some(dec("8")),
        },
    ];

    let snapshot = SapLandscapeSnapshot::new("B1-MULTI-LINE-RESCUE", as_of)
        .with_s4(s4)
        .with_b1(b1)
        .with_fx_table(fx);
    let initial = federate_and_audit(&snapshot, &InMemoryEventStore::new()).unwrap();
    assert_eq!(
        initial.summary.total_anomalies, 2,
        "expected 2 stockout anomalies on ORDR 5001: {:?}",
        initial.anomalies
    );

    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let admin = Actor::system_admin("admin-rescue");

    let rep = run_sap_repair_copilot(&initial, &snapshot, &mut queue, &store, &agent).unwrap();
    assert_eq!(rep.proposals.len(), 2);

    let mut executed_props = Vec::new();
    let mut emitted_sto_ids = BTreeSet::new();
    for p in &rep.proposals {
        queue.approve(&store, &p.id, &admin, None).unwrap();
        let ex = queue.execute(&store, &p.id, &admin).unwrap();
        let sto_ids = ex.execution_result.as_ref().unwrap()["sto_ids"]
            .as_array()
            .unwrap();
        assert_eq!(sto_ids.len(), 1);
        emitted_sto_ids.insert(sto_ids[0].as_str().unwrap().to_string());
        executed_props.push(ex);
    }
    assert_eq!(
        emitted_sto_ids.len(),
        2,
        "both stocked-out items on ORDR 5001 must produce distinct sto_ids: {emitted_sto_ids:?}"
    );

    // Replay with CopilotOperationsProjection: BOTH STO records must survive without overwrite!
    let proj = CopilotOperationsProjection::replay(&store).unwrap();
    assert_eq!(
        proj.stock_transfers.len(),
        2,
        "both STOs must survive CopilotOperationsProjection::replay: {:?}",
        proj.stock_transfers
    );
    let parts_in_proj: BTreeSet<&str> = proj
        .stock_transfers
        .values()
        .map(|s| s.part_id.as_str())
        .collect();
    assert_eq!(parts_in_proj, BTreeSet::from(["PART-A", "PART-B"]));

    // Apply both approved proposals to snapshot and verify zero colliding SAP document numbers.
    let ver = apply_approved_repairs(&snapshot, &executed_props).unwrap();
    assert_eq!(ver.anomalies_after, 0, "remaining anomalies: {:?}", ver.after_report.anomalies);

    let s4_after = &ver.repaired_snapshot.s4_extracts[0];
    let rescue_mblnrs: BTreeSet<&str> = s4_after
        .mb51
        .iter()
        .filter(|m| m.bwart == "641")
        .map(|m| m.mblnr.as_str())
        .collect();
    assert_eq!(
        rescue_mblnrs.len(),
        2,
        "mb51 rescue mblnr values must be unique per part: {rescue_mblnrs:?}"
    );

    let rescue_acdoca_keys: BTreeSet<(&str, &str)> = s4_after
        .acdoca
        .iter()
        .filter(|a| a.belnr.starts_with("STO-"))
        .map(|a| (a.belnr.as_str(), a.docln.as_str()))
        .collect();
    assert_eq!(
        rescue_acdoca_keys.len(),
        4,
        "acdoca rescue rows must have 4 unique (belnr, docln) keys (2 distinct belnr x 2 lines): {rescue_acdoca_keys:?}"
    );
    let rescue_belnrs: BTreeSet<&str> = rescue_acdoca_keys.iter().map(|(b, _)| *b).collect();
    assert_eq!(rescue_belnrs.len(), 2, "acdoca rescue belnr values must be unique: {rescue_belnrs:?}");

    let b1_after = &ver.repaired_snapshot.b1_extracts[0];
    let rescue_oign_nums: BTreeSet<&str> = b1_after
        .oign
        .iter()
        .filter(|g| g.doc_num.starts_with("GR-STO-"))
        .map(|g| g.doc_num.as_str())
        .collect();
    assert_eq!(
        rescue_oign_nums.len(),
        2,
        "oign rescue doc_num values must be unique per part: {rescue_oign_nums:?}"
    );
}

#[test]
fn regression_rt4_p8_004_multi_st_x12_810_interchange_rejected_by_single_and_handled_by_batch() {
    use bomcad_copilots::run_invoice_match_copilot_x12_batch;

    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let us01 = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");

    let po1 = build_received_po(
        "PO-BATCH-1",
        "US01",
        "US-01",
        "V-MIDWEST",
        Currency::USD,
        "PART-X12-1",
        dec("5"),
        dec("100.00"),
        &store,
    );
    let po2 = build_received_po(
        "PO-BATCH-2",
        "US01",
        "US-01",
        "V-MIDWEST",
        Currency::USD,
        "PART-X12-2",
        dec("3"),
        dec("200.00"),
        &store,
    );

    // Valid ANSI X12 interchange containing TWO ST*810..SE invoices inside one ISA/GS envelope.
    let multi_x12 = "\
        ISA*00*          *00*          *ZZ*MIDWEST        *ZZ*BOMCAD         *260601*1200*U*00401*000000099*0*P*:~\
        GS*IN*MIDWEST*BOMCAD*20260601*1200*99*X*004010~\
        ST*810*0001~\
        BIG*20260601*INV-BATCH-1*20260525*PO-BATCH-1***DI~\
        CUR*SE*USD*1.00~\
        N1*SE*Midwest Supply Inc*92*47-1112223~\
        N1*BT*BOMCAD US*92*47-9998887~\
        IT1*1*5*EA*100.00**VP*PART-X12-1~\
        TDS*50000~\
        SE*8*0001~\
        ST*810*0002~\
        BIG*20260601*INV-BATCH-2*20260525*PO-BATCH-2***DI~\
        CUR*SE*USD*1.00~\
        N1*SE*Midwest Supply Inc*92*47-1112223~\
        N1*BT*BOMCAD US*92*47-9998887~\
        IT1*1*3*EA*200.00**VP*PART-X12-2~\
        TDS*60000~\
        SE*8*0002~\
        GE*2*99~\
        IEA*1*000000099~";

    let req = InvoiceMatchRequest {
        company: us01,
        plant: Some(plant),
        functional_currency: Currency::USD,
        posting_date: d(2026, 6, 5),
        tolerance: MatchTolerance::strict(),
        payload: IncomingInvoicePayload::EdiX12_810(multi_x12.to_string()),
        purchase_orders: vec![po1, po2],
        po_id_hint: None,
        vendor_id_override: None,
        vendor_tax_id_map: BTreeMap::from([("47-1112223".into(), VendorId::new("V-MIDWEST"))]),
        fx_rate_override: None,
    };

    // 1. Single-invoice entrypoint MUST reject multi-ST interchange with explicit error (never drop INV-BATCH-2!).
    let single_rep = run_invoice_match_copilot(&req, &mut queue, &store, &agent).unwrap();
    assert!(
        !single_rep.validation.valid,
        "multi-invoice X12 810 interchange must fail single-invoice validation: {:?}",
        single_rep.validation
    );
    assert!(
        single_rep
            .validation
            .errors
            .iter()
            .any(|e| e.contains("2 invoices") && e.contains("INV-BATCH-1") && e.contains("INV-BATCH-2")),
        "expected explicit multi-invoice error listing both IDs, got: {:?}",
        single_rep.validation.errors
    );
    assert!(!single_rep.approved_for_posting_proposal);
    assert!(matches!(
        single_rep.proposal.action_payload,
        ProposalAction::BlockInvoiceException { .. }
    ));

    // 2. Batch entrypoint processes BOTH INV-BATCH-1 and INV-BATCH-2 cleanly with zero dropped invoices!
    let batch_reps = run_invoice_match_copilot_x12_batch(&req, &mut queue, &store, &agent).unwrap();
    assert_eq!(batch_reps.len(), 2, "batch matcher must return both invoices");
    assert_eq!(batch_reps[0].invoice_id, "INV-BATCH-1");
    assert_eq!(batch_reps[0].po_id.as_deref(), Some("PO-BATCH-1"));
    assert!(batch_reps[0].validation.valid);
    assert!(batch_reps[0].approved_for_posting_proposal);
    assert!(matches!(
        batch_reps[0].proposal.action_payload,
        ProposalAction::PostApInvoice { .. }
    ));

    assert_eq!(batch_reps[1].invoice_id, "INV-BATCH-2");
    assert_eq!(batch_reps[1].po_id.as_deref(), Some("PO-BATCH-2"));
    assert!(batch_reps[1].validation.valid);
    assert!(batch_reps[1].approved_for_posting_proposal);
    assert!(matches!(
        batch_reps[1].proposal.action_payload,
        ProposalAction::PostApInvoice { .. }
    ));
}

#[test]
fn regression_rt4_p9_p0_05_foreign_x12_810_and_idoc_omitted_fx_uses_po_fx_and_override() {
    use bomcad_copilots::run_invoice_match_copilot_x12_batch;
    use bomcad_finance::FinanceEngine;

    let us01 = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let admin = Actor::system_admin("ap-admin");
    let agent = global_agent_actor();

    let setup_jpy_po = |po_id: &str, store: &InMemoryEventStore| -> PurchaseOrder {
        let mut po = PurchaseOrder::draft(
            po_id,
            us01.clone(),
            plant.clone(),
            VendorId::new("V-TOKYO"),
            Currency::JPY,
            Currency::USD,
            dec("0.0067"),
            None,
            vec![PoLine {
                line_no: 1,
                part_id: PartId::new("JP-SERVO-01"),
                description: "Tokyo Servo Drive".into(),
                ordered_qty: dec("10"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("100000"),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(d(2026, 6, 1)),
            }],
            &admin,
            store,
            "test-setup",
        )
        .expect("draft JPY PO");
        po.approve(&admin, store, "test-setup").unwrap();
        po.receive_goods(
            GoodsReceiptRequest {
                gr_id: format!("GR-{po_id}"),
                receipt_date: d(2026, 6, 1),
                delivery_note: Some("DN-JP".into()),
                fx_rate_to_functional: Some(dec("0.0067")),
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: dec("10"),
                    storage_location: Some("MAIN".into()),
                    lot_id: None,
                }],
            },
            &admin,
            store,
            "test-setup",
        )
        .expect("receive JPY PO");
        po
    };

    // 1. X12 810 omitting CUR03 with fx_rate_override=None uses po.fx_rate_to_functional (0.0067 -> $6,700 USD).
    let store1 = InMemoryEventStore::new();
    let po1 = setup_jpy_po("PO-JP-X12-1", &store1);
    let mut queue1 = ApprovalQueue::new();
    let x12_no_cur03 = "\
        ISA*00*          *00*          *ZZ*TOKYO          *ZZ*BOMCAD         *260602*1200*U*00401*000000201*0*P*:~\
        GS*IN*TOKYO*BOMCAD*20260602*1200*201*X*004010~\
        ST*810*0001~\
        BIG*20260602*INV-JP-X12-1*20260601*PO-JP-X12-1***DI~\
        CUR*SE*JPY~\
        N1*SE*Tokyo Servo KK*92*T1234567890123~\
        N1*BT*BOMCAD US*92*47-9998887~\
        IT1*1*10*EA*100000**BP*JP-SERVO-01~\
        TDS*100000000~\
        SE*8*0001~\
        GE*1*201~\
        IEA*1*000000201~";
    let req1 = InvoiceMatchRequest {
        company: us01.clone(),
        plant: Some(plant.clone()),
        functional_currency: Currency::USD,
        posting_date: d(2026, 6, 5),
        tolerance: MatchTolerance::strict(),
        payload: IncomingInvoicePayload::EdiX12_810(x12_no_cur03.to_string()),
        purchase_orders: vec![po1.clone()],
        po_id_hint: None,
        vendor_id_override: None,
        vendor_tax_id_map: BTreeMap::from([("T1234567890123".into(), VendorId::new("V-TOKYO"))]),
        fx_rate_override: None,
    };
    let rep1 = run_invoice_match_copilot(&req1, &mut queue1, &store1, &agent).unwrap();
    assert!(rep1.validation.valid, "errors: {:?}", rep1.validation.errors);
    assert!(rep1.approved_for_posting_proposal);
    queue1.approve(&store1, &rep1.proposal.id, &admin, None).unwrap();
    queue1.execute(&store1, &rep1.proposal.id, &admin).unwrap();

    let fin = FinanceEngine::new("test");
    let tb1 = fin.trial_balance(&store1, &us01, d(2026, 6, 30)).unwrap();
    let ap_bal1 = -tb1.account_debit_minus_credit("2100");
    let fx_loss1 = tb1.account_debit_minus_credit("6100");
    assert_eq!(ap_bal1, dec("6700.00"), "AP must be $6,700.00 USD, not $1,000,000.00");
    assert_eq!(fx_loss1, Decimal::ZERO, "zero FX loss when invoice uses PO FX rate");

    // 2. X12 810 batch with omitted CUR03 + explicit fx_rate_override = Some(0.0070) uses override ($7,000 USD).
    let store2 = InMemoryEventStore::new();
    let po2 = setup_jpy_po("PO-JP-X12-1", &store2);
    let mut queue2 = ApprovalQueue::new();
    let req2 = InvoiceMatchRequest {
        purchase_orders: vec![po2],
        fx_rate_override: Some(dec("0.0070")),
        ..req1
    };
    let batch2 = run_invoice_match_copilot_x12_batch(&req2, &mut queue2, &store2, &agent).unwrap();
    assert_eq!(batch2.len(), 1);
    assert!(batch2[0].approved_for_posting_proposal);
    queue2
        .approve(&store2, &batch2[0].proposal.id, &admin, None)
        .unwrap();
    queue2
        .execute(&store2, &batch2[0].proposal.id, &admin)
        .unwrap();
    let tb2 = fin.trial_balance(&store2, &us01, d(2026, 6, 30)).unwrap();
    let ap_bal2 = -tb2.account_debit_minus_credit("2100");
    assert_eq!(ap_bal2, dec("7000.00"), "override FX 0.0070 must produce $7,000.00 AP");

    // 3. SAP IDoc INVOIC02 omitting WKURS uses po.fx_rate_to_functional (0.0067) when override=None,
    //    and uses fx_rate_override (0.0068) when supplied.
    let idoc_no_wkurs = "\
EDI_DC40|DOCNUM=0000000000920001|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=TOKYO|RCVPRN=BOMCAD|CREDAT=20260602|CRETIM=120000
E1EDK01|CURCY=JPY|BELNR=INV-JP-IDOC-1|BSART=INVO
E1EDK02|QUALF=001|BELNR=PO-JP-IDOC-1
E1EDK03|IDDAT=012|DATUM=20260602
E1EDKA1|PARVW=RS|PARTN=V-TOKYO|NAME1=Tokyo Servo KK|LAND1=JP|STRAS=1-1|ORT01=Tokyo|PSTLZ=100-0001
E1EDKA1|PARVW=RE|PARTN=B-US|NAME1=BOMCAD US|LAND1=US|STRAS=2-2|ORT01=Austin|PSTLZ=78701
E1EDP01|POSEX=000010|MENGE=10|MENEE=EA|VPREI=100000|NETWR=1000000
E1EDP19|QUALF=002|IDTNR=JP-SERVO-01
E1EDS01|SUMID=010|SUMME=1000000
E1EDS01|SUMID=005|SUMME=0
E1EDS01|SUMID=011|SUMME=1000000";

    for (override_fx, expected_ap) in [(None, dec("6700.00")), (Some(dec("0.0068")), dec("6800.00"))] {
        let store_i = InMemoryEventStore::new();
        let po_i = setup_jpy_po("PO-JP-IDOC-1", &store_i);
        let mut queue_i = ApprovalQueue::new();
        let req_i = InvoiceMatchRequest {
            company: us01.clone(),
            plant: Some(plant.clone()),
            functional_currency: Currency::USD,
            posting_date: d(2026, 6, 5),
            tolerance: MatchTolerance::strict(),
            payload: IncomingInvoicePayload::SapIdocInvoic02(idoc_no_wkurs.to_string()),
            purchase_orders: vec![po_i],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: BTreeMap::from([("V-TOKYO".into(), VendorId::new("V-TOKYO"))]),
            fx_rate_override: override_fx,
        };
        let rep_i = run_invoice_match_copilot(&req_i, &mut queue_i, &store_i, &agent).unwrap();
        assert!(rep_i.validation.valid, "errors: {:?}", rep_i.validation.errors);
        assert!(rep_i.approved_for_posting_proposal);
        queue_i
            .approve(&store_i, &rep_i.proposal.id, &admin, None)
            .unwrap();
        queue_i
            .execute(&store_i, &rep_i.proposal.id, &admin)
            .unwrap();
        let tb_i = fin.trial_balance(&store_i, &us01, d(2026, 6, 30)).unwrap();
        let ap_i = -tb_i.account_debit_minus_credit("2100");
        assert_eq!(ap_i, expected_ap, "IDoc INVOIC02 omitted WKURS must resolve {expected_ap}");
    }
}

#[test]
fn rt4_p0_01_ubl_comment_and_cdata_cannot_smuggle_credit_note_or_spoof_seller_tax_id() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let tol = MatchTolerance::strict();

    let po = build_received_po(
        "PO-UBL-SMUG-1",
        "DE01",
        "DE-01",
        "V-ANTRIEB-DE",
        Currency::EUR,
        "VT-SLIPRING-8P",
        dec("10"),
        dec("100.00"),
        &store,
    );
    let tax_inv = sample_de_tax_invoice(
        "INV-UBL-SMUG-1",
        "PO-UBL-SMUG-1",
        "VT-SLIPRING-8P",
        dec("10"),
        dec("100.00"),
    );
    let base_art = DeEuCompliancePack::default()
        .generate_einvoice(&tax_inv)
        .expect("generate baseline valid UBL 2.1 invoice");
    let base_xml = String::from_utf8(base_art.content).unwrap();
    let tax_map = BTreeMap::from([("DE123456789".into(), VendorId::new("V-ANTRIEB-DE"))]);

    // 1. Comment-split Credit Note smuggling: <cbc:InvoiceTypeCode>38<!--x-->1</cbc:InvoiceTypeCode>
    let comment_cn = base_xml.replace(
        "<cbc:InvoiceTypeCode>380</cbc:InvoiceTypeCode>",
        "<cbc:InvoiceTypeCode>38<!--x-->1</cbc:InvoiceTypeCode>",
    );
    assert_ne!(comment_cn, base_xml);
    let rep_comment_cn = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: tol.clone(),
            payload: IncomingInvoicePayload::XRechnungUblXml(comment_cn.into_bytes()),
            purchase_orders: vec![po.clone()],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: tax_map.clone(),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    assert!(!rep_comment_cn.approved_for_posting_proposal);
    assert!(matches!(
        rep_comment_cn.proposal.action_payload,
        ProposalAction::BlockInvoiceException {
            ref match_block_reasons,
            ..
        } if match_block_reasons.iter().any(|r| r.contains("credit note") && r.contains("381"))
    ), "comment-split 38<!--x-->1 must be detected as credit note 381: {:?}", rep_comment_cn.proposal.action_payload);

    // 2. CDATA Credit Note smuggling: <cbc:InvoiceTypeCode><![CDATA[381]]></cbc:InvoiceTypeCode>
    let cdata_cn = base_xml.replace(
        "<cbc:InvoiceTypeCode>380</cbc:InvoiceTypeCode>",
        "<cbc:InvoiceTypeCode><![CDATA[381]]></cbc:InvoiceTypeCode>",
    );
    let rep_cdata_cn = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: tol.clone(),
            payload: IncomingInvoicePayload::XRechnungUblXml(cdata_cn.into_bytes()),
            purchase_orders: vec![po.clone()],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: tax_map.clone(),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    assert!(!rep_cdata_cn.approved_for_posting_proposal);
    assert!(matches!(
        rep_cdata_cn.proposal.action_payload,
        ProposalAction::BlockInvoiceException {
            ref match_block_reasons,
            ..
        } if match_block_reasons.iter().any(|r| r.contains("credit note") && r.contains("381"))
    ), "CDATA <![CDATA[381]]> must be detected as credit note 381: {:?}", rep_cdata_cn.proposal.action_payload);

    // 3. Comment-split & CDATA seller_tax_id spoofing:
    //    `EVIL<!--x-->DE123456789` must NOT drop prefix to match `DE123456789`, and
    //    `<![CDATA[DE999999999]]>` must NOT be ignored!
    for spoofed_tax in [
        "<cbc:CompanyID>EVIL<!--x-->DE123456789</cbc:CompanyID>",
        "<cbc:CompanyID><![CDATA[DE999999999]]></cbc:CompanyID>",
    ] {
        let spoof_xml = base_xml.replacen(
            "<cbc:CompanyID>DE123456789</cbc:CompanyID>",
            spoofed_tax,
            1,
        );
        let rep_spoof = run_invoice_match_copilot(
            &InvoiceMatchRequest {
                company: CompanyCode::new("DE01"),
                plant: Some(PlantId::new("DE-01")),
                functional_currency: Currency::EUR,
                posting_date: d(2026, 4, 15),
                tolerance: tol.clone(),
                payload: IncomingInvoicePayload::XRechnungUblXml(spoof_xml.into_bytes()),
                purchase_orders: vec![po.clone()],
                po_id_hint: None,
                vendor_id_override: None,
                vendor_tax_id_map: tax_map.clone(),
                fx_rate_override: None,
            },
            &mut queue,
            &store,
            &agent,
        )
        .unwrap();
        assert!(
            !rep_spoof.approved_for_posting_proposal,
            "spoofed tax id {spoofed_tax} must NEVER approve PostApInvoice"
        );
        assert!(matches!(
            rep_spoof.proposal.action_payload,
            ProposalAction::BlockInvoiceException { .. }
        ));
        let seen_tax = rep_spoof.proposal.evidence["seller_tax_id"].as_str().unwrap_or("");
        assert_ne!(
            seen_tax, "DE123456789",
            "spoofed tax id {spoofed_tax} must not resolve to legitimate DE123456789"
        );
        assert!(
            !seen_tax.is_empty(),
            "CDATA/comment tax id {spoofed_tax} must be accumulated, not dropped"
        );
    }
}

#[test]
fn rt4_p0_02_ubl_allowance_charge_lmt_and_cfdi_descuento_fail_closed_to_block_proposal() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let tol = MatchTolerance::strict();

    let po_de = build_received_po(
        "PO-ADJ-DE-1",
        "DE01",
        "DE-01",
        "V-ANTRIEB-DE",
        Currency::EUR,
        "VT-SLIPRING-8P",
        dec("10"),
        dec("100.00"),
        &store,
    );
    let tax_inv = sample_de_tax_invoice(
        "INV-ADJ-DE-1",
        "PO-ADJ-DE-1",
        "VT-SLIPRING-8P",
        dec("10"),
        dec("100.00"),
    );
    let base_xml = String::from_utf8(
        DeEuCompliancePack::default()
            .generate_einvoice(&tax_inv)
            .unwrap()
            .content,
    )
    .unwrap();
    let tax_map_de = BTreeMap::from([("DE123456789".into(), VendorId::new("V-ANTRIEB-DE"))]);

    // 1. UBL with document-level AllowanceCharge (100.00 EUR discount) + AllowanceTotalAmount + adjusted PayableAmount
    let discounted_ubl = base_xml
        .replace(
            "  <cac:TaxTotal>",
            "  <cac:AllowanceCharge>\n    <cbc:ChargeIndicator>false</cbc:ChargeIndicator>\n    <cbc:Amount currencyID=\"EUR\">100.00</cbc:Amount>\n    <cac:TaxCategory><cbc:ID>S</cbc:ID><cbc:Percent>19.00</cbc:Percent><cac:TaxScheme><cbc:ID>VAT</cbc:ID></cac:TaxScheme></cac:TaxCategory>\n  </cac:AllowanceCharge>\n  <cac:TaxTotal>",
        )
        .replace(
            "<cbc:TaxAmount currencyID=\"EUR\">190.00</cbc:TaxAmount>",
            "<cbc:TaxAmount currencyID=\"EUR\">171.00</cbc:TaxAmount>",
        )
        .replace(
            "<cbc:TaxableAmount currencyID=\"EUR\">1000.00</cbc:TaxableAmount>",
            "<cbc:TaxableAmount currencyID=\"EUR\">900.00</cbc:TaxableAmount>",
        )
        .replace(
            "<cbc:TaxExclusiveAmount currencyID=\"EUR\">1000.00</cbc:TaxExclusiveAmount>",
            "<cbc:AllowanceTotalAmount currencyID=\"EUR\">100.00</cbc:AllowanceTotalAmount>\n    <cbc:TaxExclusiveAmount currencyID=\"EUR\">900.00</cbc:TaxExclusiveAmount>",
        )
        .replace(
            "<cbc:TaxInclusiveAmount currencyID=\"EUR\">1190.00</cbc:TaxInclusiveAmount>",
            "<cbc:TaxInclusiveAmount currencyID=\"EUR\">1071.00</cbc:TaxInclusiveAmount>",
        )
        .replace(
            "<cbc:PayableAmount currencyID=\"EUR\">1190.00</cbc:PayableAmount>",
            "<cbc:PayableAmount currencyID=\"EUR\">1071.00</cbc:PayableAmount>",
        );

    let rep_ubl_disc = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: tol.clone(),
            payload: IncomingInvoicePayload::XRechnungUblXml(discounted_ubl.into_bytes()),
            purchase_orders: vec![po_de.clone()],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: tax_map_de.clone(),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    assert!(!rep_ubl_disc.approved_for_posting_proposal);
    assert!(matches!(
        rep_ubl_disc.proposal.action_payload,
        ProposalAction::BlockInvoiceException {
            ref match_block_reasons,
            ..
        } if match_block_reasons.iter().any(|r| r.contains("AllowanceTotalAmount") || r.contains("allowance/discount"))
            && match_block_reasons.iter().any(|r| r.contains("PayableAmount"))
    ), "UBL discount must fail closed into BlockInvoiceException: {:?}", rep_ubl_disc.proposal.action_payload);

    // 2. UBL with divergent PayableAmount (no AllowanceCharge, just mismatched PayableAmount)
    let bad_payable_ubl = base_xml.replace(
        "<cbc:PayableAmount currencyID=\"EUR\">1190.00</cbc:PayableAmount>",
        "<cbc:PayableAmount currencyID=\"EUR\">1250.00</cbc:PayableAmount>",
    );
    let rep_ubl_pay = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: tol.clone(),
            payload: IncomingInvoicePayload::XRechnungUblXml(bad_payable_ubl.into_bytes()),
            purchase_orders: vec![po_de],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: tax_map_de,
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    assert!(!rep_ubl_pay.approved_for_posting_proposal);
    assert!(matches!(
        rep_ubl_pay.proposal.action_payload,
        ProposalAction::BlockInvoiceException {
            ref match_block_reasons,
            ..
        } if match_block_reasons.iter().any(|r| r.contains("PayableAmount"))
    ));

    // 3. CFDI 4.0 with non-zero Comprobante/@Descuento and Concepto/@Descuento -> BlockInvoiceException!
    let po_mx = build_received_po(
        "PO-ADJ-MX-1",
        "MX01",
        "MX-01",
        "V-ACERO-MX",
        Currency::MXN,
        "VT-DRUM-600",
        dec("4"),
        dec("1500.00"),
        &store,
    );
    let cfdi_discounted = r#"<?xml version="1.0" encoding="UTF-8"?>
<cfdi:Comprobante xmlns:cfdi="http://www.sat.gob.mx/cfd/4"
                  Version="4.0" Serie="FA" Folio="9001" Fecha="2026-04-14T14:30:00"
                  FormaPago="03" SubTotal="6000.00" Descuento="500.00" Moneda="MXN"
                  Total="6380.00" TipoDeComprobante="I" Exportacion="01" MetodoPago="PUE"
                  LugarExpedicion="64000">
  <cfdi:Emisor Rfc="ACM200101AB1" Nombre="ACERO MONTERREY SA DE CV" RegimenFiscal="601"/>
  <cfdi:Receptor Rfc="VTM200101CD2" Nombre="VOLTTRACK MEXICO SA DE CV" DomicilioFiscalReceptor="66000" RegimenFiscalReceptor="601" UsoCFDI="G01"/>
  <cfdi:Conceptos>
    <cfdi:Concepto ClaveProdServ="26121600" NoIdentificacion="VT-DRUM-600" Cantidad="4" ClaveUnidad="H87" Descripcion="Drum" ValorUnitario="1500.00" Importe="6000.00" Descuento="500.00" ObjetoImp="02"/>
  </cfdi:Conceptos>
  <cfdi:Impuestos TotalImpuestosTrasladados="880.00"/>
</cfdi:Comprobante>"#;
    let rep_cfdi_disc = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("MX01"),
            plant: Some(PlantId::new("MX-01")),
            functional_currency: Currency::MXN,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::Cfdi40Xml(cfdi_discounted.as_bytes().to_vec()),
            purchase_orders: vec![po_mx],
            po_id_hint: Some("PO-ADJ-MX-1".into()),
            vendor_id_override: Some(VendorId::new("V-ACERO-MX")),
            vendor_tax_id_map: BTreeMap::from([("ACM200101AB1".into(), VendorId::new("V-ACERO-MX"))]),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();
    assert!(!rep_cfdi_disc.approved_for_posting_proposal);
    assert!(matches!(
        rep_cfdi_disc.proposal.action_payload,
        ProposalAction::BlockInvoiceException {
            ref match_block_reasons,
            ..
        } if match_block_reasons.iter().any(|r| r.contains("Comprobante/@Descuento"))
            && match_block_reasons.iter().any(|r| r.contains("Concepto") && r.contains("@Descuento"))
    ), "CFDI Descuento must fail closed into BlockInvoiceException: {:?}", rep_cfdi_disc.proposal.action_payload);
}

#[test]
fn rt4_p1_04_shortage_copilot_po_ids_include_sanitized_vendor_and_never_collide() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = agent_actor("US01");
    let buyer = human_actor("alice-buyer", vec![Role::Buyer], vec!["US01"]);

    let build_mrp = |planning_date: NaiveDate| MrpInput {
        planning_date,
        calendar: BusinessCalendar::standard_mon_fri("US-STD"),
        parts: vec![
            MrpPart {
                part_id: PartId::new("ASM-TOP"),
                plant: PlantId::new("US-01"),
                lead_days: 2,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Make,
                unit_cost: dec("500"),
            },
            MrpPart {
                part_id: PartId::new("PART-SHORT"),
                plant: PlantId::new("US-01"),
                lead_days: 20,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: dec("100"),
            },
        ],
        bom_edges: vec![BomEdge::new("ASM-TOP", "PART-SHORT", Decimal::ONE)],
        initial_stock: BTreeMap::new(),
        scheduled_receipts: Vec::new(),
        independent_demands: vec![IndependentDemand {
            id: "SO-1".into(),
            part_id: PartId::new("ASM-TOP"),
            plant: PlantId::new("US-01"),
            source: DemandSource::SalesOrder,
            due_date: planning_date + chrono::Duration::days(5),
            qty: dec("5"),
        }],
    };

    // 1. Two expedite vendors for the SAME shortage part in the SAME run -> distinct vendor-tagged PO-EXP IDs!
    let rep_exp = run_shortage_copilot(
        &ShortageCopilotRequest {
            company: CompanyCode::new("US01"),
            plant: PlantId::new("US-01"),
            functional_currency: Currency::USD,
            mrp_input: build_mrp(d(2026, 4, 1)),
            baseline_mrp: None,
            aps_config: None,
            cross_plant_options: Vec::new(),
            expedite_options: vec![
                ExpediteOption {
                    part_id: PartId::new("PART-SHORT"),
                    vendor_id: VendorId::new("V-FAST/AIR"),
                    description: "Air freight expedite".into(),
                    unit: Unit::Ea,
                    expedited_lead_days: 2,
                    expedited_unit_price: dec("120"),
                    currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                },
                ExpediteOption {
                    part_id: PartId::new("PART-SHORT"),
                    vendor_id: VendorId::new("V-BACKUP 02"),
                    description: "Backup courier".into(),
                    unit: Unit::Ea,
                    expedited_lead_days: 3,
                    expedited_unit_price: dec("115"),
                    currency: Currency::USD,
                    fx_rate_to_functional: Decimal::ONE,
                },
            ],
            substitute_candidates: Vec::new(),
            fit_options: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .unwrap();

    let exp_po_ids: Vec<String> = rep_exp
        .proposals
        .iter()
        .filter_map(|p| match &p.action_payload {
            ProposalAction::DraftPo { po_id, .. } => Some(po_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(exp_po_ids.len(), 2);
    assert_ne!(exp_po_ids[0], exp_po_ids[1], "expedite vendors must not collide");
    assert!(exp_po_ids[0].contains("V-FAST_AIR") && exp_po_ids[0].contains("20260401"));
    assert!(exp_po_ids[1].contains("V-BACKUP_02") && exp_po_ids[1].contains("20260401"));

    // Both expedite proposals execute cleanly without duplicate (company, po_id) conflict!
    for p in &rep_exp.proposals {
        queue.approve(&store, &p.id, &buyer, None).unwrap();
        queue.execute(&store, &p.id, &buyer).unwrap();
    }

    // 2. Repeat MRP fallback cycles on SAME planning date and NEXT planning date produce unique PO-MRP-* IDs!
    let mut mrp_po_ids = std::collections::BTreeSet::new();
    for plan_dt in [d(2026, 4, 1), d(2026, 4, 1), d(2026, 4, 2)] {
        let rep = run_shortage_copilot(
            &ShortageCopilotRequest {
                company: CompanyCode::new("US01"),
                plant: PlantId::new("US-01"),
                functional_currency: Currency::USD,
                mrp_input: build_mrp(plan_dt),
                baseline_mrp: None,
                aps_config: None,
                cross_plant_options: Vec::new(),
                expedite_options: Vec::new(),
                substitute_candidates: Vec::new(),
                fit_options: None,
            },
            &mut queue,
            &store,
            &agent,
        )
        .unwrap();
        for p in &rep.proposals {
            if let ProposalAction::DraftPo { po_id, .. } = &p.action_payload {
                assert!(po_id.starts_with("PO-MRP-") && po_id.contains("V-PRIMARY"));
                assert!(mrp_po_ids.insert(po_id.clone()), "duplicate PO-MRP ID {po_id}");
                queue.approve(&store, &p.id, &buyer, None).unwrap();
                queue.execute(&store, &p.id, &buyer).unwrap();
            }
        }
    }
    assert_eq!(mrp_po_ids.len(), 3);
}

#[test]
fn rt3_p0_05_06_approval_queue_rejects_agent_and_auditor_before_proposal_lookup() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = agent_actor("US01");
    let auditor = human_actor("auditor-ro", vec![Role::Auditor], vec!["US01"]);

    // Nonexistent proposal ID must return Unauthorized (NOT NotFound!) for BOTH Agent & Auditor,
    // eliminating the proposal existence oracle across approve / reject / execute!
    let missing_id = "PROP-DOES-NOT-EXIST-999";
    for unauthorized_actor in [&agent, &auditor] {
        assert!(
            matches!(
                queue.approve(&store, missing_id, unauthorized_actor, None),
                Err(ErpError::Unauthorized { .. })
            ),
            "approve must fail with Unauthorized before lookup for {}",
            unauthorized_actor.id
        );
        assert!(
            matches!(
                queue.reject(&store, missing_id, unauthorized_actor, "nope"),
                Err(ErpError::Unauthorized { .. })
            ),
            "reject must fail with Unauthorized before lookup for {}",
            unauthorized_actor.id
        );
        assert!(
            matches!(
                queue.execute(&store, missing_id, unauthorized_actor),
                Err(ErpError::Unauthorized { .. })
            ),
            "execute must fail with Unauthorized before lookup for {}",
            unauthorized_actor.id
        );
    }
}

#[test]
fn rt4_p2_p0_01_cfdi_addenda_element_smuggling_is_ignored_and_still_blocks_ap() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let tol = MatchTolerance::strict();

    let po_mx = build_received_po(
        "PO-MX-ADDENDA-1",
        "MX01",
        "MX-01",
        "V-ACERO-MX",
        Currency::MXN,
        "VT-DRUM-600",
        dec("4"),
        dec("1500.00"),
        &store,
    );
    let tax_map = BTreeMap::from([("ACM200101AB1".into(), VendorId::new("V-ACERO-MX"))]);
    let pac = MockPacTransport::new();

    // 1. Validly signed + PAC-stamped CFDI 4.0 Credit Note (TipoDeComprobante="E") with an
    //    unsigned <cfdi:Addenda><cfdi:Comprobante TipoDeComprobante="I" .../></cfdi:Addenda>
    //    appended before </cfdi:Comprobante>.
    let csd_legit = CsdCredentials::generate_rsa2048(
        "ACERO MONTERREY SA DE CV",
        "ACM200101AB1",
        "30001000000500003416",
    )
    .expect("generate legit RSA-2048 CSD");
    let mx_pack_legit = MxCfdiPack::new().with_csd(csd_legit);

    let mx_credit_note = TaxInvoice {
        invoice_id: "MX-CN-9001".into(),
        company: CompanyCode::new("MX01"),
        series: "NC".into(),
        folio: "9001".into(),
        kind: InvoiceKind::CreditNote,
        issue_datetime: Utc.with_ymd_and_hms(2026, 4, 14, 14, 30, 0).unwrap(),
        due_date: d(2026, 5, 14),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: "ACERO MONTERREY SA DE CV".into(),
            tax_id: "ACM200101AB1".into(),
            country_iso2: "MX".into(),
            postal_code: "64000".into(),
            state: "NL".into(),
            city: "Monterrey".into(),
            street: "Av. Industrial 100".into(),
            tax_regime: Some("601".into()),
            email: Some("facturacion@acero-mx.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: "VOLTTRACK MEXICO SA DE CV".into(),
            tax_id: "VTM200101CD2".into(),
            country_iso2: "MX".into(),
            postal_code: "66000".into(),
            state: "NL".into(),
            city: "Apodaca".into(),
            street: "Parque Industrial Norte 50".into(),
            tax_regime: Some("601".into()),
            email: Some("ap@volttrack-mx.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        payment_terms: "Contado".into(),
        payment_method: "PUE".into(),
        payment_form: "03".into(),
        buyer_reference: Some("G02".into()),
        export_code: Some("01".into()),
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("VT-DRUM-600"),
            description: "600mm Welded Steel Cable Spool Drum".into(),
            quantity: dec("4"),
            unit: Unit::Ea,
            unit_price: dec("1500.00"),
            line_total: dec("6000.00"),
            commodity_code: Some("26121600".into()),
            tax_category: "02".into(),
            tax_rate: dec("0.16"),
            tax_amount: dec("960.00"),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec("6000.00"),
        tax_total: dec("960.00"),
        withholding_total: Decimal::ZERO,
        grand_total: dec("6960.00"),
        reference_po: Some("PO-MX-ADDENDA-1".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let cn_stamped = pac
        .submit(
            mx_pack_legit
                .generate_einvoice(&mx_credit_note)
                .expect("generate signed CFDI credit note"),
        )
        .expect("PAC stamp CFDI credit note");
    let cn_xml = String::from_utf8(cn_stamped.content).expect("utf8");
    let smuggled_addenda_cn = cn_xml.replacen(
        "</cfdi:Comprobante>",
        r#"<cfdi:Addenda>
    <cfdi:Comprobante Version="4.0" Serie="F" Folio="8888" Fecha="2026-04-14T14:30:00"
                      SubTotal="6000.00" Moneda="MXN" Total="6960.00" TipoDeComprobante="I">
      <cfdi:Emisor Rfc="ACM200101AB1" Nombre="ACERO MONTERREY SA DE CV" RegimenFiscal="601"/>
      <cfdi:Conceptos>
        <cfdi:Concepto ClaveProdServ="26121600" NoIdentificacion="VT-DRUM-600" Cantidad="4" ValorUnitario="1500.00" Importe="6000.00"/>
      </cfdi:Conceptos>
    </cfdi:Comprobante>
  </cfdi:Addenda>
</cfdi:Comprobante>"#,
        1,
    );
    assert_ne!(smuggled_addenda_cn, cn_xml);

    let rep_cn = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("MX01"),
            plant: Some(PlantId::new("MX-01")),
            functional_currency: Currency::MXN,
            posting_date: d(2026, 4, 15),
            tolerance: tol.clone(),
            payload: IncomingInvoicePayload::Cfdi40Xml(smuggled_addenda_cn.into_bytes()),
            purchase_orders: vec![po_mx.clone()],
            po_id_hint: Some("PO-MX-ADDENDA-1".into()),
            vendor_id_override: None,
            vendor_tax_id_map: tax_map.clone(),
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("run CFDI Addenda credit-note smuggling test");

    assert!(
        !rep_cn.approved_for_posting_proposal,
        "CFDI Credit Note with unsigned Addenda Comprobante/@TipoDeComprobante='I' must NEVER propose PostApInvoice"
    );
    assert_eq!(
        rep_cn.invoice_id, "NC-9001",
        "Addenda Comprobante must not overwrite signed Serie/Folio"
    );
    assert!(
        matches!(
            rep_cn.proposal.action_payload,
            ProposalAction::BlockInvoiceException {
                ref match_block_reasons,
                ..
            } if match_block_reasons.iter().any(|r| r.contains("credit note") && r.contains("CFDI:E"))
        ),
        "expected CreditNote CFDI:E block reason, got {:?}",
        rep_cn.proposal.action_payload
    );

    // 2. Validly signed + PAC-stamped CFDI 4.0 Tipo='I' from UNTRUSTED RFC (EVL200101XX9) with
    //    unsigned <cfdi:Addenda><cfdi:Emisor Rfc="ACM200101AB1" .../></cfdi:Addenda> trying to
    //    overwrite seller_tax_id with trusted supplier RFC!
    let csd_evil = CsdCredentials::generate_rsa2048(
        "SHELL CORP SA DE CV",
        "EVL200101XX9",
        "30001000000500009999",
    )
    .expect("generate untrusted RSA-2048 CSD");
    let mx_pack_evil = MxCfdiPack::new().with_csd(csd_evil);
    let mut evil_inv = mx_credit_note;
    evil_inv.kind = InvoiceKind::Standard;
    evil_inv.series = "EV".into();
    evil_inv.folio = "7777".into();
    evil_inv.buyer_reference = Some("G01".into());
    evil_inv.seller.legal_name = "SHELL CORP SA DE CV".into();
    evil_inv.seller.tax_id = "EVL200101XX9".into();

    let evil_stamped = pac
        .submit(
            mx_pack_evil
                .generate_einvoice(&evil_inv)
                .expect("generate signed untrusted CFDI"),
        )
        .expect("PAC stamp untrusted CFDI");
    let evil_xml = String::from_utf8(evil_stamped.content).expect("utf8");
    let smuggled_addenda_rfc = evil_xml.replacen(
        "</cfdi:Comprobante>",
        r#"<cfdi:Addenda>
    <cfdi:Emisor Rfc="ACM200101AB1" Nombre="ACERO MONTERREY SA DE CV" RegimenFiscal="601"/>
  </cfdi:Addenda>
</cfdi:Comprobante>"#,
        1,
    );

    let rep_evil = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("MX01"),
            plant: Some(PlantId::new("MX-01")),
            functional_currency: Currency::MXN,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::Cfdi40Xml(smuggled_addenda_rfc.into_bytes()),
            purchase_orders: vec![po_mx],
            po_id_hint: Some("PO-MX-ADDENDA-1".into()),
            vendor_id_override: None,
            vendor_tax_id_map: tax_map,
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("run CFDI Addenda RFC spoofing test");

    assert!(
        !rep_evil.approved_for_posting_proposal,
        "untrusted RFC CFDI with Addenda Emisor spoof must NEVER propose PostApInvoice"
    );
    assert_eq!(
        rep_evil.proposal.evidence["seller_tax_id"].as_str(),
        Some("EVL200101XX9"),
        "Addenda Emisor must not overwrite signed Emisor/@Rfc"
    );
    assert!(
        matches!(
            rep_evil.proposal.action_payload,
            ProposalAction::BlockInvoiceException {
                ref match_block_reasons,
                ..
            } if match_block_reasons.iter().any(|r| r.contains("UNVERIFIED:EVL200101XX9"))
        ),
        "expected unverified vendor mismatch for EVL200101XX9, got {:?}",
        rep_evil.proposal.action_payload
    );
}

#[test]
fn rt4_p2_p1_01_ubl_payable_allowlist_and_ubl_x12_idoc_withholding_block_ap() {
    use bomcad_copilots::run_invoice_match_copilot_x12_batch;

    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let tol = MatchTolerance::strict();

    let po_de = build_received_po(
        "PO-P2P1-DE-1",
        "DE01",
        "DE-01",
        "V-ANTRIEB-DE",
        Currency::EUR,
        "VT-SLIPRING-8P",
        dec("10"),
        dec("100.00"),
        &store,
    );
    let tax_inv_de = sample_de_tax_invoice(
        "INV-P2P1-DE-1",
        "PO-P2P1-DE-1",
        "VT-SLIPRING-8P",
        dec("10"),
        dec("100.00"),
    );
    let base_ubl = String::from_utf8(
        DeEuCompliancePack::default()
            .generate_einvoice(&tax_inv_de)
            .expect("generate baseline valid UBL 2.1 invoice")
            .content,
    )
    .expect("utf8");
    let tax_map_de = BTreeMap::from([("DE123456789".into(), VendorId::new("V-ANTRIEB-DE"))]);

    // 1. Non-payable UBL InvoiceTypeCodes (325 Proforma, 751 Accounting Info, 386 Prepayment,
    //    389 Self-billed, 384 Corrected) MUST all fail closed into BlockInvoiceException!
    for code in ["325", "751", "386", "389", "384"] {
        let non_payable_xml = base_ubl.replace(
            "<cbc:InvoiceTypeCode>380</cbc:InvoiceTypeCode>",
            &format!("<cbc:InvoiceTypeCode>{code}</cbc:InvoiceTypeCode>"),
        );
        let rep = run_invoice_match_copilot(
            &InvoiceMatchRequest {
                company: CompanyCode::new("DE01"),
                plant: Some(PlantId::new("DE-01")),
                functional_currency: Currency::EUR,
                posting_date: d(2026, 4, 15),
                tolerance: tol.clone(),
                payload: IncomingInvoicePayload::XRechnungUblXml(non_payable_xml.into_bytes()),
                purchase_orders: vec![po_de.clone()],
                po_id_hint: None,
                vendor_id_override: None,
                vendor_tax_id_map: tax_map_de.clone(),
                fx_rate_override: None,
            },
            &mut queue,
            &store,
            &agent,
        )
        .expect("run non-payable UBL code test");
        assert!(
            !rep.approved_for_posting_proposal,
            "UBL InvoiceTypeCode {code} must NEVER propose PostApInvoice"
        );
        assert!(
            matches!(
                rep.proposal.action_payload,
                ProposalAction::BlockInvoiceException {
                    ref match_block_reasons,
                    ..
                } if match_block_reasons
                    .iter()
                    .any(|r| r.contains("non-payable document type") && r.contains(&format!("UBL:{code}")))
            ),
            "expected NonPayableDocument block for UBL:{code}, got {:?}",
            rep.proposal.action_payload
        );
    }

    // 2. UBL 2.1 Invoice (type 380) with non-zero <cac:WithholdingTaxTotal><cbc:TaxAmount>
    //    MUST fail closed into BlockInvoiceException!
    let ubl_withholding = base_ubl.replacen(
        "  <cac:LegalMonetaryTotal>",
        "  <cac:WithholdingTaxTotal>\n    <cbc:TaxAmount currencyID=\"EUR\">50.00</cbc:TaxAmount>\n  </cac:WithholdingTaxTotal>\n  <cac:LegalMonetaryTotal>",
        1,
    );
    assert_ne!(ubl_withholding, base_ubl);
    let rep_ubl_wh = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("DE01"),
            plant: Some(PlantId::new("DE-01")),
            functional_currency: Currency::EUR,
            posting_date: d(2026, 4, 15),
            tolerance: tol.clone(),
            payload: IncomingInvoicePayload::XRechnungUblXml(ubl_withholding.into_bytes()),
            purchase_orders: vec![po_de],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: tax_map_de,
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("run UBL WithholdingTaxTotal test");
    assert!(
        !rep_ubl_wh.approved_for_posting_proposal,
        "UBL WithholdingTaxTotal must NEVER propose PostApInvoice"
    );
    assert!(
        matches!(
            rep_ubl_wh.proposal.action_payload,
            ProposalAction::BlockInvoiceException {
                ref match_block_reasons,
                ..
            } if match_block_reasons.iter().any(|r| r.contains("WithholdingTaxTotal/TaxAmount"))
        ),
        "expected WithholdingTaxTotal block reason, got {:?}",
        rep_ubl_wh.proposal.action_payload
    );

    // 3. X12 810 & SAP IDoc INVOIC02 with non-zero withholding_total MUST fail closed!
    let po_us = build_received_po(
        "PO-P2P1-US-1",
        "US01",
        "US-01",
        "V-BEARINGS-US",
        Currency::USD,
        "VT-BEARING-6205",
        dec("20"),
        dec("50.00"),
        &store,
    );
    let mut us_wh_inv = sample_de_tax_invoice(
        "INV-WH-US-1",
        "PO-P2P1-US-1",
        "VT-BEARING-6205",
        dec("20"),
        dec("50.00"),
    );
    us_wh_inv.company = CompanyCode::new("US01");
    us_wh_inv.currency = Currency::USD;
    us_wh_inv.lines[0].tax_rate = Decimal::ZERO;
    us_wh_inv.lines[0].tax_amount = Decimal::ZERO;
    us_wh_inv.lines[0].withholding_rate = dec("0.05");
    us_wh_inv.lines[0].withholding_amount = dec("50.00");
    us_wh_inv.subtotal = dec("1000.00");
    us_wh_inv.tax_total = Decimal::ZERO;
    us_wh_inv.withholding_total = dec("50.00");
    us_wh_inv.grand_total = dec("950.00");

    let x12_wh = Edi810::from_tax_invoice(&us_wh_inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .expect("serialize X12 810 with withholding");
    let tax_map_us = BTreeMap::from([("DE123456789".into(), VendorId::new("V-BEARINGS-US"))]);

    let x12_req = InvoiceMatchRequest {
        company: CompanyCode::new("US01"),
        plant: Some(PlantId::new("US-01")),
        functional_currency: Currency::USD,
        posting_date: d(2026, 4, 15),
        tolerance: tol.clone(),
        payload: IncomingInvoicePayload::EdiX12_810(x12_wh),
        purchase_orders: vec![po_us.clone()],
        po_id_hint: None,
        vendor_id_override: None,
        vendor_tax_id_map: tax_map_us.clone(),
        fx_rate_override: None,
    };
    let rep_x12_wh = run_invoice_match_copilot(&x12_req, &mut queue, &store, &agent)
        .expect("run X12 810 withholding test");
    assert!(
        rep_x12_wh.validation.valid,
        "X12 810 with withholding must parse cleanly: {:?}",
        rep_x12_wh.validation.errors
    );
    assert!(!rep_x12_wh.approved_for_posting_proposal);
    assert!(
        matches!(
            rep_x12_wh.proposal.action_payload,
            ProposalAction::BlockInvoiceException {
                ref match_block_reasons,
                ..
            } if match_block_reasons.iter().any(|r| r.contains("withholding_total"))
        ),
        "expected X12 withholding_total block reason, got {:?}",
        rep_x12_wh.proposal.action_payload
    );

    let batch_x12_wh =
        run_invoice_match_copilot_x12_batch(&x12_req, &mut queue, &store, &agent).unwrap();
    assert_eq!(batch_x12_wh.len(), 1);
    assert!(!batch_x12_wh[0].approved_for_posting_proposal);

    let idoc_wh = Invoic02Idoc::from_tax_invoice(
        &us_wh_inv,
        EdiDc40::new("900099", "INVOIC02", "INVOIC", d(2026, 4, 14)),
    )
    .to_flat()
    .expect("serialize IDoc INVOIC02 with withholding");
    let rep_idoc_wh = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            functional_currency: Currency::USD,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::SapIdocInvoic02(idoc_wh),
            purchase_orders: vec![po_us],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: tax_map_us,
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("run SAP IDoc INVOIC02 withholding test");
    assert!(
        rep_idoc_wh.validation.valid,
        "IDoc INVOIC02 with withholding must parse cleanly: {:?}",
        rep_idoc_wh.validation.errors
    );
    assert!(!rep_idoc_wh.approved_for_posting_proposal);
    assert!(
        matches!(
            rep_idoc_wh.proposal.action_payload,
            ProposalAction::BlockInvoiceException {
                ref match_block_reasons,
                ..
            } if match_block_reasons.iter().any(|r| r.contains("withholding_total"))
        ),
        "expected IDoc withholding_total block reason, got {:?}",
        rep_idoc_wh.proposal.action_payload
    );
}

#[test]
fn rt4_p3_p0_01_ubl_line_subtotal_withholding_empty_tags_and_sub_invoice_line_block_ap() {
    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let tol = MatchTolerance::strict();

    let po_de = build_received_po(
        "PO-P3-UBL-1",
        "DE01",
        "DE-01",
        "V-ANTRIEB-DE",
        Currency::EUR,
        "VT-SLIPRING-8P",
        dec("10"),
        dec("100.00"),
        &store,
    );
    let tax_inv_de = sample_de_tax_invoice(
        "INV-P3-UBL-1",
        "PO-P3-UBL-1",
        "VT-SLIPRING-8P",
        dec("10"),
        dec("100.00"),
    );
    let base_ubl = String::from_utf8(
        DeEuCompliancePack::default()
            .generate_einvoice(&tax_inv_de)
            .expect("generate baseline valid UBL 2.1 invoice")
            .content,
    )
    .expect("utf8");
    let tax_map_de = BTreeMap::from([("DE123456789".into(), VendorId::new("V-ANTRIEB-DE"))]);

    let run_ubl = |xml: String, queue: &mut ApprovalQueue| {
        run_invoice_match_copilot(
            &InvoiceMatchRequest {
                company: CompanyCode::new("DE01"),
                plant: Some(PlantId::new("DE-01")),
                functional_currency: Currency::EUR,
                posting_date: d(2026, 4, 15),
                tolerance: tol.clone(),
                payload: IncomingInvoicePayload::XRechnungUblXml(xml.into_bytes()),
                purchase_orders: vec![po_de.clone()],
                po_id_hint: None,
                vendor_id_override: None,
                vendor_tax_id_map: tax_map_de.clone(),
                fx_rate_override: None,
            },
            queue,
            &store,
            &agent,
        )
        .expect("run UBL copilot check")
    };

    // 1. Line-level WithholdingTaxTotal/TaxAmount inside <cac:InvoiceLine>
    let line_wh = base_ubl.replacen(
        "</cac:InvoiceLine>",
        "    <cac:WithholdingTaxTotal>\n      <cbc:TaxAmount currencyID=\"EUR\">25.00</cbc:TaxAmount>\n    </cac:WithholdingTaxTotal>\n  </cac:InvoiceLine>",
        1,
    );
    assert_ne!(line_wh, base_ubl);
    let rep_line_wh = run_ubl(line_wh, &mut queue);
    assert!(!rep_line_wh.approved_for_posting_proposal);
    assert!(
        matches!(
            rep_line_wh.proposal.action_payload,
            ProposalAction::BlockInvoiceException {
                ref match_block_reasons,
                ..
            } if match_block_reasons
                .iter()
                .any(|r| r.contains("InvoiceLine/WithholdingTaxTotal/TaxAmount"))
        ),
        "expected line-level WithholdingTaxTotal block, got {:?}",
        rep_line_wh.proposal.action_payload
    );

    // 2. Document-level WithholdingTaxTotal/TaxSubtotal/TaxAmount non-zero (even when outer TaxAmount=0.00)
    let subtotal_wh = base_ubl.replacen(
        "  <cac:LegalMonetaryTotal>",
        "  <cac:WithholdingTaxTotal>\n    <cbc:TaxAmount currencyID=\"EUR\">0.00</cbc:TaxAmount>\n    <cac:TaxSubtotal>\n      <cbc:TaxAmount currencyID=\"EUR\">30.00</cbc:TaxAmount>\n    </cac:TaxSubtotal>\n  </cac:WithholdingTaxTotal>\n  <cac:LegalMonetaryTotal>",
        1,
    );
    let rep_sub_wh = run_ubl(subtotal_wh, &mut queue);
    assert!(!rep_sub_wh.approved_for_posting_proposal);
    assert!(
        matches!(
            rep_sub_wh.proposal.action_payload,
            ProposalAction::BlockInvoiceException {
                ref match_block_reasons,
                ..
            } if match_block_reasons
                .iter()
                .any(|r| r.contains("WithholdingTaxTotal/TaxSubtotal/TaxAmount"))
        ),
        "expected TaxSubtotal WithholdingTaxTotal block, got {:?}",
        rep_sub_wh.proposal.action_payload
    );

    // 3. Empty / self-closing WithholdingTaxTotal and TaxAmount elements
    for empty_snippet in [
        "  <cac:WithholdingTaxTotal/>\n",
        "  <cac:WithholdingTaxTotal></cac:WithholdingTaxTotal>\n",
        "  <cac:WithholdingTaxTotal><cbc:TaxAmount currencyID=\"EUR\"/></cac:WithholdingTaxTotal>\n",
        "  <cac:WithholdingTaxTotal><cac:TaxSubtotal><cbc:TaxAmount currencyID=\"EUR\"/></cac:TaxSubtotal></cac:WithholdingTaxTotal>\n",
    ] {
        let xml = base_ubl.replacen(
            "  <cac:LegalMonetaryTotal>",
            &format!("{empty_snippet}  <cac:LegalMonetaryTotal>"),
            1,
        );
        let rep = run_ubl(xml, &mut queue);
        assert!(
            !rep.approved_for_posting_proposal,
            "empty withholding snippet {empty_snippet:?} must block AP"
        );
        assert!(
            matches!(
                rep.proposal.action_payload,
                ProposalAction::BlockInvoiceException {
                    ref match_block_reasons,
                    ..
                } if match_block_reasons.iter().any(|r| r.contains("WithholdingTaxTotal"))
            ),
            "expected WithholdingTaxTotal block for {empty_snippet:?}, got {:?}",
            rep.proposal.action_payload
        );
    }

    // 4. Nested <cac:SubInvoiceLine> (both open/close and self-closing) inside <cac:InvoiceLine>
    for sub_line_snippet in [
        "    <cac:SubInvoiceLine><cbc:ID>1.1</cbc:ID></cac:SubInvoiceLine>\n",
        "    <cac:SubInvoiceLine/>\n",
    ] {
        let xml = base_ubl.replacen(
            "</cac:InvoiceLine>",
            &format!("{sub_line_snippet}  </cac:InvoiceLine>"),
            1,
        );
        let rep = run_ubl(xml, &mut queue);
        assert!(
            !rep.approved_for_posting_proposal,
            "SubInvoiceLine snippet {sub_line_snippet:?} must block AP"
        );
        assert!(
            matches!(
                rep.proposal.action_payload,
                ProposalAction::BlockInvoiceException {
                    ref match_block_reasons,
                    ..
                } if match_block_reasons.iter().any(|r| r.contains("SubInvoiceLine"))
            ),
            "expected SubInvoiceLine block for {sub_line_snippet:?}, got {:?}",
            rep.proposal.action_payload
        );
    }
}

#[test]
fn rt4_p3_p0_03_x12_and_idoc_preserve_invoice_company_and_fire_company_mismatch() {
    use bomcad_copilots::run_invoice_match_copilot_x12_batch;
    use bomcad_procure::{MatchBlockReason, ThreeWayMatchResult};

    let store = InMemoryEventStore::new();
    let mut queue = ApprovalQueue::new();
    let agent = global_agent_actor();
    let tol = MatchTolerance::strict();

    let po_us = build_received_po(
        "PO-P3-CO-US-1",
        "US01",
        "US-01",
        "V-BEARINGS-US",
        Currency::USD,
        "VT-BEARING-6205",
        dec("10"),
        dec("50.00"),
        &store,
    );
    let tax_map = BTreeMap::from([("DE123456789".into(), VendorId::new("V-BEARINGS-US"))]);

    // Build an invoice whose wire payload carries legal entity DE01 (NOT US01!)
    let mut cross_co_inv = sample_de_tax_invoice(
        "INV-CROSS-CO-1",
        "PO-P3-CO-US-1",
        "VT-BEARING-6205",
        dec("10"),
        dec("50.00"),
    );
    cross_co_inv.company = CompanyCode::new("DE01");
    cross_co_inv.currency = Currency::USD;
    cross_co_inv.lines[0].tax_rate = Decimal::ZERO;
    cross_co_inv.lines[0].tax_amount = Decimal::ZERO;
    cross_co_inv.subtotal = dec("500.00");
    cross_co_inv.tax_total = Decimal::ZERO;
    cross_co_inv.withholding_total = Decimal::ZERO;
    cross_co_inv.grand_total = dec("500.00");

    // 1. X12 810 carrying REF*CO*DE01 against US01 PO -> CompanyMismatch!
    let x12_payload = Edi810::from_tax_invoice(&cross_co_inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .expect("serialize cross-company X12 810");
    assert!(
        x12_payload.contains("REF*CO*DE01*COMPANY~"),
        "expected REF*CO*DE01*COMPANY~ in X12 810 payload"
    );

    let x12_req = InvoiceMatchRequest {
        company: CompanyCode::new("US01"),
        plant: Some(PlantId::new("US-01")),
        functional_currency: Currency::USD,
        posting_date: d(2026, 4, 15),
        tolerance: tol.clone(),
        payload: IncomingInvoicePayload::EdiX12_810(x12_payload),
        purchase_orders: vec![po_us.clone()],
        po_id_hint: None,
        vendor_id_override: None,
        vendor_tax_id_map: tax_map.clone(),
        fx_rate_override: None,
    };
    let rep_x12 = run_invoice_match_copilot(&x12_req, &mut queue, &store, &agent)
        .expect("run cross-company X12 810");
    assert!(!rep_x12.approved_for_posting_proposal);
    assert!(
        matches!(
            rep_x12.match_result,
            Some(ThreeWayMatchResult::Blocked { ref reasons, .. })
                if reasons.iter().any(|r| matches!(
                    r,
                    MatchBlockReason::CompanyMismatch { po_company, invoice_company }
                        if po_company == &CompanyCode::new("US01")
                            && invoice_company == &CompanyCode::new("DE01")
                ))
        ),
        "X12 810 must fire CompanyMismatch(US01 vs DE01), got {:?}",
        rep_x12.match_result
    );

    let batch_reports =
        run_invoice_match_copilot_x12_batch(&x12_req, &mut queue, &store, &agent).unwrap();
    assert_eq!(batch_reports.len(), 1);
    assert!(!batch_reports[0].approved_for_posting_proposal);

    // 2. SAP IDoc INVOIC02 carrying E1EDKA1(PARVW=BK, PARTN=DE01) against US01 PO -> CompanyMismatch!
    let idoc_payload = Invoic02Idoc::from_tax_invoice(
        &cross_co_inv,
        EdiDc40::new("900123", "INVOIC02", "INVOIC", d(2026, 4, 14)),
    )
    .to_flat()
    .expect("serialize cross-company IDoc INVOIC02");
    assert!(idoc_payload.contains("PARVW=BK|PARTN=DE01"));

    let rep_idoc = run_invoice_match_copilot(
        &InvoiceMatchRequest {
            company: CompanyCode::new("US01"),
            plant: Some(PlantId::new("US-01")),
            functional_currency: Currency::USD,
            posting_date: d(2026, 4, 15),
            tolerance: tol,
            payload: IncomingInvoicePayload::SapIdocInvoic02(idoc_payload),
            purchase_orders: vec![po_us],
            po_id_hint: None,
            vendor_id_override: None,
            vendor_tax_id_map: tax_map,
            fx_rate_override: None,
        },
        &mut queue,
        &store,
        &agent,
    )
    .expect("run cross-company IDoc INVOIC02");
    assert!(!rep_idoc.approved_for_posting_proposal);
    assert!(
        matches!(
            rep_idoc.match_result,
            Some(ThreeWayMatchResult::Blocked { ref reasons, .. })
                if reasons.iter().any(|r| matches!(
                    r,
                    MatchBlockReason::CompanyMismatch { po_company, invoice_company }
                        if po_company == &CompanyCode::new("US01")
                            && invoice_company == &CompanyCode::new("DE01")
                ))
        ),
        "SAP IDoc INVOIC02 must fire CompanyMismatch(US01 vs DE01), got {:?}",
        rep_idoc.match_result
    );
}





