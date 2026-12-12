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
    let agent = agent_actor("US01");
    let engineer = human_actor("elena-eng", vec![Role::Engineer], vec!["US01"]);
    let planner = human_actor("paul-planner", vec![Role::Planner], vec!["US01"]);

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
    queue
        .approve(&store, &sto_prop_id, &planner, Some("Approve STO rescue".into()))
        .expect("planner approves STO");
    let exec_sto = queue
        .execute(&store, &sto_prop_id, &planner)
        .expect("planner executes STO");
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
            vendor_tax_id_map: BTreeMap::new(),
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
            vendor_tax_id_map: BTreeMap::new(),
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
            vendor_tax_id_map: BTreeMap::new(),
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
            vendor_tax_id_map: BTreeMap::new(),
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
            vendor_tax_id_map: BTreeMap::new(),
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
            vendor_tax_id_map: BTreeMap::new(),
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

