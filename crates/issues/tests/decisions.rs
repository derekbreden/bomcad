use bomcad_erp_core::{Actor, CompanyCode, ErpError, ErpResult, Role};
use bomcad_issues::{
    IssueDetail, IssueEngine as Tickets, IssueFilter, LinkedEntityKind, Resolution,
    TransitionIssueRequest, WorkflowPreset, preset_workflow, validate_workflow,
};
use bomcad_platform_db::TenantDb;
use serde::de::DeserializeOwned;
use serde_json::{Value, from_value, json};

fn actor(id: &str, role: Role) -> Actor {
    Actor {
        id: id.into(),
        display_name: id.into(),
        roles: vec![role],
        allowed_companies: vec![],
        allowed_plants: vec![],
    }
}

fn request<T: DeserializeOwned>(body: Value) -> T {
    from_value(body).unwrap()
}

fn project(db: &TenantDb, lead: &Actor, key: &str, preset: &str) {
    Tickets::create_project(
        db,
        lead,
        request(json!({
            "key":key, "name":preset, "company":"US01", "workflow_preset":preset
        })),
    )
    .unwrap();
}

fn file(db: &TenantDb, author: &Actor, project: &str, title: &str) -> IssueDetail {
    let mut body = json!({"project_key":project, "title":title});
    if project == "CAP" {
        body["description"] = json!("The old lift no longer works.");
        body["custom_fields"] = json!({"purchase": {
            "supplier": "Fleet Equipment", "quote": "F1", "account": "Fleet",
            "currency": "USD", "price_cents": 420000, "extras_cents": 60000,
            "terms": "One lift installed."
        }});
    }
    Tickets::create_issue(db, author, request(body)).unwrap()
}

fn take(
    db: &TenantDb,
    by: &Actor,
    ticket: &IssueDetail,
    action: &str,
    note: &str,
) -> ErpResult<IssueDetail> {
    Tickets::transition_issue(
        db,
        by,
        &ticket.issue.key,
        TransitionIssueRequest {
            budget_available_cents: (action == "Verify budget").then_some(500_000),
            fit_verification: None,
            expected_version: ticket.issue.version,
            action: action.into(),
            resolution: None,
            comment: Some(note.into()),
        },
    )
}

#[test]
fn software_review_return_records_an_internal_reason_and_preserves_the_qa_hold() {
    let db = TenantDb::open_in_memory().unwrap();
    let reporter = actor("Nia", Role::Engineer);
    let reviewer = Actor {
        allowed_companies: vec![CompanyCode::new("US01")],
        ..actor("Leo", Role::Engineer)
    };
    project(&db, &reporter, "APP", "software");
    let fix = file(&db, &reporter, "APP", "Duplicate photos after reconnecting");
    let qa = file(&db, &reporter, "APP", "Verify photo retries on both platforms");
    Tickets::add_link(&db, &reporter, &qa.issue.key, request(json!({
        "target": {"kind":"issue", "target_key":fix.issue.key, "relation":"is_blocked_by"}
    }))).unwrap();
    Tickets::add_link(&db, &reporter, &fix.issue.key, request(json!({
        "target": {"kind":"domain_entity", "entity_kind":"service_visit", "entity_id":"willow-visit"}
    }))).unwrap();
    let qa_before = Tickets::get_issue(&db, &reporter, &qa.issue.key).unwrap();
    let public_note = "The reported reconnect problem is being investigated.";
    let hold = "Keep QA waiting until both phone platforms retain one photo per original.";
    for (body, internal_only) in [(public_note, false), (hold, true)] {
        Tickets::add_comment(&db, &reporter, &fix.issue.key, request(json!({
            "body": body, "internal_only": internal_only
        }))).unwrap();
    }
    let fix = Tickets::get_issue(&db, &reporter, &fix.issue.key).unwrap();
    let started = take(&db, &reporter, &fix, "Start work", "").unwrap();
    let in_review = take(&db, &reporter, &started, "Request review", "").unwrap();
    let return_action = in_review.allowed_transitions.iter()
        .find(|action| action.name == "Return to work").unwrap();
    assert!(return_action.require_comment && return_action.comment_internal_only);
    assert!(matches!(
        take(&db, &reporter, &in_review, "Return to work", "  "),
        Err(ErpError::Validation(message)) if message.contains("Add a note")
    ));
    let after_blank = Tickets::get_issue(&db, &reviewer, &fix.issue.key).unwrap();
    assert_eq!(after_blank.issue.version, in_review.issue.version);
    assert_eq!(after_blank.comments.len(), in_review.comments.len());

    let reason = "iPhone kept one photo. Android doubled it after Retry while the upload was pending.";
    let returned = take(&db, &reporter, &in_review, "Return to work", reason).unwrap();
    assert_eq!(returned.issue.version, in_review.issue.version + 1);
    assert_eq!(returned.issue.status, "in_progress");
    take(&db, &reporter, &returned, "Request review", "").unwrap();

    let reopened = Tickets::get_issue(&db, &reviewer, &fix.issue.key).unwrap();
    assert_eq!(reopened.issue.status, "review");
    assert_eq!(reopened.issue.description, fix.issue.description);
    for body in [hold, reason] {
        assert!(reopened.comments.iter().any(|note| note.body == body && note.internal_only));
    }
    let qa_after = Tickets::get_issue(&db, &reviewer, &qa.issue.key).unwrap();
    assert_eq!(qa_after.issue.version, qa_before.issue.version);
    assert_eq!(qa_after.issue.status, "todo");
    assert_eq!(qa_after.issue.blocked_by, [fix.issue.key.clone()]);
    let linked = db.with_reader(|conn| Tickets::issues_for_records(
        conn, &fix.issue.company, LinkedEntityKind::ServiceVisit, Some("willow-visit"),
    )).unwrap();
    assert_eq!(linked["willow-visit"][0].note.as_deref(), Some(public_note));
}

#[test]
fn only_the_exact_stored_software_preset_receives_the_review_note_rule() {
    let db = TenantDb::open_in_memory().unwrap();
    let reporter = actor("Nia", Role::Engineer);
    let stock = preset_workflow(WorkflowPreset::Software);
    let mut stored = stock.clone();
    let action = stored.transitions.iter_mut().find(|action| action.name == "Return to work").unwrap();
    action.require_comment = false;
    action.comment_internal_only = false;
    Tickets::create_project(&db, &reporter, request(json!({
        "key":"APP", "name":"Crew mobile app", "company":"US01", "workflow":stored
    }))).unwrap();
    assert_eq!(Tickets::get_project(&db, &reporter, "APP").unwrap().workflow, stock);

    let mut custom = stored;
    custom.statuses.iter_mut().find(|status| status.key == "review").unwrap().name = "Team check".into();
    Tickets::create_project(&db, &reporter, request(json!({
        "key":"WEB", "name":"Customer web app", "company":"US01", "workflow":custom
    }))).unwrap();
    assert_eq!(Tickets::get_project(&db, &reporter, "WEB").unwrap().workflow, custom);
    let fix = file(&db, &reporter, "WEB", "Review the upload warning");
    let started = take(&db, &reporter, &fix, "Start work", "").unwrap();
    let in_review = take(&db, &reporter, &started, "Request review", "").unwrap();
    let returned = take(&db, &reporter, &in_review, "Return to work", "").unwrap();
    assert_eq!(returned.issue.status, "in_progress");
    assert!(returned.comments.is_empty());
}

#[test]
fn each_purchase_decision_belongs_to_the_lead_and_records_its_own_outcome() {
    let db = TenantDb::open_in_memory().unwrap();
    let lead = actor("Pat", Role::Engineer);
    let reviewer = actor("Mia", Role::Engineer);
    let bot = actor("Pat", Role::Agent);
    project(&db, &lead, "CAP", "capex");
    let cap = Tickets::get_project(&db, &lead, "CAP").unwrap();
    assert_eq!(cap.lead_id.as_deref(), Some("Pat"));
    for patch in [
        json!({"expected_version":cap.version,"lead_id":"Mia"}),
        json!({"expected_version":cap.version,"workflow":preset_workflow(WorkflowPreset::Standard)}),
    ] {
        assert!(matches!(
            Tickets::update_project(&db, &reviewer, "CAP", request(patch)),
            Err(ErpError::Unauthorized { .. })
        ));
    }

    for (action, outcome, note) in [
        (
            "Approve purchase",
            Resolution::Approved,
            "Proceed with the quoted lift.",
        ),
        (
            "Decline purchase",
            Resolution::Declined,
            "Repair the existing lift.",
        ),
    ] {
        let ticket = file(&db, &reviewer, "CAP", "Replace the truck lift");
        let review = take(
            &db,
            &reviewer,
            &ticket,
            "Submit request",
            "Lift quoted at $4,800.",
        )
        .unwrap();
        let decision = take(
            &db,
            &reviewer,
            &review,
            "Verify budget",
            "Fleet has $5,000.",
        )
        .unwrap();
        assert!(
            !decision
                .allowed_transitions
                .iter()
                .any(|tr| tr.to == "decided")
        );
        assert_eq!(
            Tickets::get_issue(&db, &lead, &decision.issue.key)
                .unwrap()
                .allowed_transitions
                .iter()
                .filter(|tr| tr.to == "decided")
                .count(),
            2
        );
        for other in [&reviewer, &bot] {
            assert!(matches!(
                take(&db, other, &decision, action, note),
                Err(ErpError::Unauthorized { .. })
            ));
        }
        assert!(take(&db, &lead, &decision, action, "  ").is_err());
        assert!(Tickets::transition_issue(&db,&lead,&decision.issue.key, request(json!({
            "expected_version":decision.issue.version, "action":action, "resolution":"approved", "comment":note
        }))).is_err());
        let result = take(&db, &lead, &decision, action, note).unwrap();
        assert_eq!(result.issue.status, "decided");
        assert_eq!(result.issue.resolution, Some(outcome));
        assert_eq!(result.comments.len(), 3);
        assert!(
            result
                .comments
                .iter()
                .any(|c| c.author_id == "Pat" && c.body == note)
        );
        assert!(
            result
                .activity
                .iter()
                .any(|entry| entry.action == "transitioned"
                    && entry.field.as_deref() == Some(action)
                    && entry.actor_id == "Pat")
        );
        assert!(take(&db, &lead, &decision, action, note).is_err());
        let reopened = take(&db, &lead, &result, "Reopen", "The quote has changed.").unwrap();
        assert_eq!(reopened.issue.status, "draft");
        assert_eq!(reopened.issue.resolution, None);
    }
}

#[test]
fn a_release_needs_delivery_evidence_and_human_confirmation() {
    let db = TenantDb::open_in_memory().unwrap();
    let lead = actor("Pat", Role::Engineer);
    let bot = actor("Builder", Role::Agent);
    project(&db, &lead, "SUP", "support");
    let ticket = file(&db, &lead, "SUP", "Clipped address");
    let work = take(&db, &bot, &ticket, "Investigate", "").unwrap();
    let released = take(&db, &bot, &work, "Record release", "Build 13").unwrap();
    assert!(take(&db, &lead, &released, "Confirm resolution", "Checked").is_err());
    assert!(take(&db, &lead, &released, "Verify delivery", "").is_err());
    let delivered = take(
        &db,
        &bot,
        &released,
        "Verify delivery",
        "Build 13 installed.",
    )
    .unwrap();
    assert!(
        !delivered
            .allowed_transitions
            .iter()
            .any(|tr| tr.name == "Confirm resolution")
    );
    assert!(take(&db, &bot, &delivered, "Confirm resolution", "OK").is_err());
    let closed = take(
        &db,
        &lead,
        &delivered,
        "Confirm resolution",
        "Customer verified the print.",
    )
    .unwrap();
    assert_eq!(closed.issue.status, "closed");
    let reopened = take(&db, &lead, &closed, "Reopen", "Which paper?").unwrap();
    let answered = take(&db, &lead, &reopened, "Record answer", "Letter size.").unwrap();
    assert_eq!(answered.issue.status, "follow_up");
}

#[test]
fn dependencies_run_both_ways_on_boards_lists_and_stale_decisions() {
    let db = TenantDb::open_in_memory().unwrap();
    let lead = actor("Pat", Role::Engineer);
    project(&db, &lead, "CAP", "capex");
    project(&db, &lead, "SUP", "support");
    let purchase = file(&db, &lead, "CAP", "Lift");
    let review = take(
        &db,
        &lead,
        &purchase,
        "Submit request",
        "Estimate attached.",
    )
    .unwrap();
    file(&db, &lead, "SUP", "Customer request");
    let quote = file(&db, &lead, "SUP", "Confirm quote");
    let link = |source: &str, relation: &str, target: &str| {
        Tickets::add_link(
            &db,
            &lead,
            source,
            request(json!({
                "target":{"kind":"issue","relation":relation,"target_key":target}
            })),
        )
    };
    link("CAP-1", "is_blocked_by", "SUP-1").unwrap();
    link("SUP-2", "blocks", "SUP-1").unwrap();
    assert!(link("SUP-2", "is_blocked_by", "CAP-1").is_err());
    assert!(link("CAP-1", "blocks", "SUP-2").is_err());
    assert!(take(&db, &lead, &review, "Verify budget", "Funds available").is_err());
    let waiting = Tickets::get_issue(&db, &lead, "CAP-1").unwrap();
    assert!(
        !waiting
            .allowed_transitions
            .iter()
            .any(|tr| tr.name == "Verify budget")
    );
    let board = Tickets::board_view(&db, &lead, "SUP", None).unwrap();
    let blocked = board
        .columns
        .iter()
        .flat_map(|c| &c.issues)
        .find(|i| i.key == "SUP-1")
        .unwrap();
    assert_eq!(blocked.blocked_by, ["SUP-2"]);
    let count = || {
        Tickets::list_issues(
            &db,
            &lead,
            &IssueFilter {
                query: Some("blocked = true".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .total
    };
    assert_eq!(count(), 2);
    let close = |ticket: &IssueDetail| {
        let answered = take(&db, &lead, ticket, "Record answer", "Quote received.").unwrap();
        take(&db, &lead, &answered, "Confirm resolution", "Confirmed.").unwrap()
    };
    close(&quote);
    assert_eq!(count(), 1);
    close(&Tickets::get_issue(&db, &lead, "SUP-1").unwrap());
    assert_eq!(count(), 0);
    take(&db, &lead, &review, "Verify budget", "Funds available").unwrap();
}

#[test]
fn actions_are_unambiguous_in_every_preset_and_request() {
    for preset in [
        WorkflowPreset::Capex,
        WorkflowPreset::EngineeringQuality,
        WorkflowPreset::Service,
        WorkflowPreset::Software,
        WorkflowPreset::Standard,
        WorkflowPreset::Support,
    ] {
        let mut workflow = preset_workflow(preset);
        validate_workflow(&workflow).unwrap();
        workflow.transitions[1].name = workflow.transitions[0].name.to_lowercase();
        assert!(validate_workflow(&workflow).is_err());
    }
    assert!(
        from_value::<TransitionIssueRequest>(json!({"expected_version":1,"to_status":"decided"}))
            .is_err()
    );
}

#[test]
fn subtask_scheduling_and_name_queries_follow_the_project_board() {
    let db = TenantDb::open_in_memory().unwrap();
    let user = actor("Pat", Role::Engineer);
    Tickets::create_project(
        &db,
        &user,
        request(json!({
            "key":"APP","name":"Crew mobile app","company":"US01",
            "workflow_preset":"software","board_kind":"scrum"
        })),
    )
    .unwrap();
    let sprint = |name: &str| {
        Tickets::create_sprint(&db, &user, "APP", request(json!({"name":name}))).unwrap()
    };
    let friday = sprint("Friday release");
    let later = sprint("Repair and review");
    Tickets::start_sprint(&db, &user, "APP", &friday.id).unwrap();
    let create = |body| {
        Tickets::create_issue(&db, &user, request(body))
            .unwrap()
            .issue
    };
    let parent =
        create(json!({"project_key":"APP","title":"Verify retries","sprint_id":friday.id}));
    let child = |title: &str| json!({"project_key":"APP","issue_type":"subtask","parent_key":parent.key,"title":title});
    for platform in ["Android", "iOS"] {
        assert_eq!(create(child(platform)).sprint_id.as_ref(), Some(&friday.id));
    }
    let mut deferred = child("Tablet");
    deferred["sprint_id"] = Value::Null;
    assert!(create(deferred.clone()).sprint_id.is_none());
    deferred["sprint_id"] = json!(later.id);
    assert_eq!(create(deferred).sprint_id.as_ref(), Some(&later.id));
    let count = |query: &str| {
        Tickets::list_issues(
            &db,
            &user,
            &IssueFilter {
                project_key: Some("APP".into()),
                query: Some(query.into()),
                ..Default::default()
            },
        )
        .unwrap()
        .total
    };
    assert_eq!(count(r#"sprint = "Friday release""#), 3);
    assert_eq!(count(r#"sprint = "FRIDAY RELEASE" AND type = subtask"#), 2);
    assert_eq!(count(&format!("sprint = {}", friday.id)), 3);
    assert_eq!(count(r#"sprint != "Friday release""#), 2);
    assert_eq!(count(r#"sprint = "Repair and review""#), 1);
    assert_eq!(count("sprint = backlog"), 1);
    let board = Tickets::board_view(&db, &user, "APP", None).unwrap();
    assert_eq!(
        board
            .columns
            .iter()
            .map(|col| col.issues.len())
            .sum::<usize>(),
        3
    );
    for outcome in ["fixed", "done"] {
        assert!(Tickets::transition_issue(&db, &user, &parent.key, request(json!({
            "expected_version":parent.version,"action":"Resolve","resolution":outcome
        }))).is_err());
    }
    Tickets::transition_issue(&db, &user, &parent.key, request(json!({
        "expected_version":parent.version,"action":"Resolve","resolution":"duplicate"
    }))).unwrap();
    Tickets::complete_sprint(&db, &user, "APP", &friday.id, Default::default()).unwrap();
    assert!(create(child("Late finding")).sprint_id.is_none());
}

fn change_study() -> Value {
    json!({
        "tenant": "fabrication", "company": "US01", "plant": "A1", "effectiveDate": "2026-12-15",
        "bomId": "ASSEMBLY-001", "partId": "SENSOR", "partName": "Rain gauge", "unit": "ea",
        "fromRevision": "B", "toRevision": "C", "change": "Double the bracket count", "quantity": 10,
        "currentMaterialCost": 50, "materialCost": 75, "unitPrice": "12.00", "targetMargin": 30,
        "components": [{"part_id": "BRACKET", "qty_required": "20", "unit": "ea"}],
        "evidence": {
            "effectiveDate": "2026-12-15", "currentPart": "BRACKET", "proposedPart": "BRACKET",
            "currentQty": "1", "proposedQty": "2", "unit": "ea", "basis": "per assembly",
            "reason": "Spread the load", "measurement": "2 mm clearance", "shortages": "",
            "orderImpact": "1 work order", "workOrders": ["WO-250"], "salesOrders": []
        }
    })
}

fn review_request(study: &Value) -> Value {
    json!({
        "project_key": "ENG", "issue_type": "change_request", "title": "Rain gauge B to C",
        "description": "Spread the load", "custom_fields": { "change_study": study },
        "initial_links": [{"kind": "domain_entity", "entity_kind": "part", "entity_id": "SENSOR"}]
    })
}

fn approval(db: &TenantDb, study: &Value) -> ErpResult<()> {
    db.with_reader(|conn| {
        bomcad_issues::require_study_approval(
            conn,
            &bomcad_erp_core::CompanyCode::new("US01"),
            study,
        )
    })
}

#[test]
fn only_a_recorded_human_verification_and_lead_decision_authorize_the_exact_build() {
    let db = TenantDb::open_in_memory().unwrap();
    let lead = actor("Pat", Role::Engineer);
    let engineer = actor("Mia", Role::Engineer);
    let agent = actor("Pat", Role::Agent);
    let mut study = change_study();
    study["materialBasis"] = json!([{"id":"BRACKET","unitCost":3.75,"quotedQty":20}]);
    assert!(approval(&db, &study).is_err());
    project(&db, &lead, "ENG", "engineering_quality");
    let submit = |body| Tickets::create_issue(&db, &engineer, request(body));
    let mut forged = review_request(&study);
    forged["custom_fields"]["review_log"] = json!([{"action":"Approve revision","by":"Pat"}]);
    assert!(submit(forged).is_err());

    let submitted = submit(review_request(&study)).unwrap();
    let saved = &submitted.issue.custom_fields["change_study"];
    assert_eq!(saved["materialBasis"], study["materialBasis"]);
    for field in ["unitPrice", "targetMargin", "description"] {
        assert!(saved.get(field).is_none());
    }
    assert!(
        Tickets::remove_link(&db, &lead, &submitted.issue.key, &submitted.links[0].id).is_err()
    );
    assert!(submit(review_request(&study)).is_err());
    assert!(take(&db, &lead, &submitted, "Approve revision", "Yes").is_err());
    assert!(take(&db, &agent, &submitted, "Record verification", "Yes").is_err());
    assert!(take(&db, &engineer, &submitted, "Record verification", " ").is_err());
    let verified = take(
        &db,
        &engineer,
        &submitted,
        "Record verification",
        "2 mm on the jig",
    )
    .unwrap();
    assert!(take(&db, &agent, &verified, "Approve revision", "Yes").is_err());
    assert!(take(&db, &engineer, &verified, "Approve revision", "Yes").is_err());
    assert!(approval(&db, &study).is_err());
    let approved = take(
        &db,
        &lead,
        &verified,
        "Approve revision",
        "Clear for ten units",
    )
    .unwrap();
    let entries = &approved.issue.custom_fields["review_log"];
    assert_eq!(entries[0]["by"], "Mia");
    assert_eq!(entries[0]["action"], "Record verification");
    assert_eq!(entries[1]["actorId"], "Pat");
    assert_eq!(entries[1]["note"], "Clear for ten units");
    assert_eq!(entries[1]["action"], "Approve revision");
    assert_eq!(approved.issue.resolution, Some(Resolution::Approved));
    approval(&db, &study).unwrap();

    let mut linked = study.clone();
    linked["ticketId"] = json!("ENG-1");
    linked["unitPrice"] = json!("15.00");
    linked["targetMargin"] = json!(50);
    linked["description"] = json!("Customer wording");
    linked["materialBasis"] = Value::Null;
    approval(&db, &linked).unwrap();
    for (key, value) in [
        ("tenant", json!("another")),
        ("company", json!("US02")),
        ("ticketId", json!("ENG-8")),
        ("bomId", json!("NEW")),
        ("toRevision", json!("D")),
        ("quantity", json!(20)),
        ("materialCost", json!(85)),
        ("plant", json!("B2")),
        (
            "components",
            json!([{"part_id": "BRACKET", "qty_required": "10", "unit": "ea"}]),
        ),
    ] {
        let mut altered = linked.clone();
        altered[key] = value;
        assert!(approval(&db, &altered).is_err(), "changed {key}");
    }
    let mut different_check = study.clone();
    different_check["evidence"]["measurement"] = json!("3 mm clearance");
    assert!(approval(&db, &different_check).is_err());
    for patch in [
        json!({"expected_version": 3, "custom_fields": {}}),
        json!({"expected_version": 3, "custom_fields": {"change_study": different_check, "review_log": entries}}),
        json!({"expected_version": 3, "issue_type": "task"}),
        json!({"expected_version": 3, "title": "Different proposal"}),
    ] {
        assert!(Tickets::update_issue(&db, &lead, "ENG-1", request(patch)).is_err());
    }
    let mut rules = preset_workflow(WorkflowPreset::EngineeringQuality);
    rules
        .transitions
        .iter_mut()
        .find(|t| t.name == "Approve revision")
        .unwrap()
        .lead_only = false;
    assert!(
        Tickets::update_project(
            &db,
            &lead,
            "ENG",
            request(json!({
                "expected_version":1, "workflow": rules
            }))
        )
        .is_err()
    );
    approval(&db, &linked).unwrap();
    let reopened = take(&db, &lead, &approved, "Reopen", "New vibration report").unwrap();
    assert!(approval(&db, &study).is_err());
    assert!(approval(&db, &linked).is_err());
    let rejected = take(
        &db,
        &lead,
        &reopened,
        "Reject revision",
        "Failed the new test",
    )
    .unwrap();
    assert_eq!(rejected.issue.resolution, Some(Resolution::Declined));
    assert!(approval(&db, &linked).is_err());
}

#[test]
fn returned_changes_keep_the_evidence_and_one_order_exceptions_cannot_authorize_a_batch() {
    let db = TenantDb::open_in_memory().unwrap();
    let lead = actor("Pat", Role::Engineer);
    project(&db, &lead, "ENG", "engineering_quality");
    let mut study = change_study();
    let original = Tickets::create_issue(&db, &lead, request(review_request(&study))).unwrap();
    let returned = take(&db, &lead, &original, "Return for revision", "Check stock").unwrap();
    assert_eq!(returned.issue.status, "returned");
    assert!(returned.allowed_transitions.is_empty());
    assert!(approval(&db, &study).is_err());
    study["evidence"]["reason"] = json!("Spare brackets are in stock");
    let mut next = review_request(&study);
    next["initial_links"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"issue","target_key":"ENG-1","relation":"caused_by"}));
    let revised = Tickets::create_issue(&db, &lead, request(next)).unwrap();
    assert_eq!(revised.issue.key, "ENG-2");
    let first = Tickets::get_issue(&db, &lead, "ENG-1").unwrap();
    assert_eq!(
        first.issue.custom_fields["change_study"]["evidence"]["reason"],
        "Spread the load"
    );
    assert_eq!(first.links.len(), 2);
    let verified = take(
        &db,
        &lead,
        &revised,
        "Record verification",
        "2 mm confirmed",
    )
    .unwrap();
    for wrong in ["WO-111\nTest run", "WO-250", "Only for the first unit"] {
        assert!(take(&db, &lead, &verified, "Approve one order", wrong).is_err());
    }
    let limited = take(
        &db,
        &lead,
        &verified,
        "Approve one order",
        "WO-250\nOne test run",
    )
    .unwrap();
    assert_eq!(limited.issue.resolution, Some(Resolution::LimitedApproval));
    assert!(approval(&db, &study).is_err());
}

#[test]
fn a_failed_clamp_fit_can_be_returned_but_only_the_corrected_pair_can_be_released() {
    let db = TenantDb::open_in_memory().unwrap();
    let lead = actor("Pat", Role::Engineer);
    project(&db, &lead, "ENG", "engineering_quality");
    let mut study = change_study();
    for (offset, gap, overlap) in [(-6, 0, 19), (-4, 0, 0), (2, 6, 0), (0, 0, 19)] {
        study["evidence"]["layout"] = json!({
            "pair":true,"move":{"distance":offset},
            "gap":{"clearance_mm":gap,"intersection_volume_mm3":overlap}
        });
        let no_fit = Tickets::create_issue(&db, &lead, request(review_request(&study))).unwrap();
        assert!(
            !no_fit
                .allowed_transitions
                .iter()
                .any(|action| action.name == "Record verification")
        );
        assert!(take(&db, &lead, &no_fit, "Record verification", "Ready").is_err());
        let returned = take(
            &db,
            &lead,
            &no_fit,
            "Return for revision",
            "Align the holes",
        )
        .unwrap();
        assert_eq!(returned.issue.status, "returned");
        assert!(approval(&db, &study).is_err());
    }
    study["evidence"]["layout"] = json!({
        "pair":true,"move":{"distance":0},
        "gap":{"clearance_mm":4,"intersection_volume_mm3":0}
    });
    let fits = Tickets::create_issue(&db, &lead, request(review_request(&study))).unwrap();
    let verified = take(&db, &lead, &fits, "Record verification", "Aligned").unwrap();
    take(&db, &lead, &verified, "Approve revision", "4 mm clear").unwrap();
    approval(&db, &study).unwrap();
}

#[test]
fn a_changed_offer_requires_a_new_budget_check_and_keeps_every_signature() {
    let db = TenantDb::open_in_memory().unwrap();
    let lead = actor("Pat", Role::Engineer);
    let buyer = actor("Lena", Role::Engineer);
    let finance = actor("Sam", Role::Engineer);
    project(&db, &lead, "CAP", "capex");
    let original = file(&db, &buyer, "CAP", "Lift");
    let edit = |ticket: &IssueDetail, mut patch: Value| {
        patch["expected_version"] = json!(ticket.issue.version);
        Tickets::update_issue(&db, &buyer, &ticket.issue.key, request(patch))
    };
    let review = take(&db, &buyer, &original, "Submit request", "Replace lift").unwrap();
    for cents in [Value::Null, json!(479_999), json!(-1)] {
        assert!(
            Tickets::transition_issue(
                &db,
                &finance,
                &review.issue.key,
                request(json!({
                    "action":"Verify budget","expected_version":review.issue.version,
                    "comment":"Balance", "budget_available_cents": cents
                }))
            )
            .is_err()
        );
    }
    let decision = take(&db, &finance, &review, "Verify budget", "Fleet account").unwrap();
    let check = take(&db, &lead, &decision, "Recheck budget", "Allow for the van").unwrap();
    assert!(take(&db, &lead, &check, "Approve purchase", "OK").is_err());
    let decision = take(
        &db,
        &finance,
        &check,
        "Verify budget",
        "Van funded separately",
    )
    .unwrap();
    let approved = take(&db, &lead, &decision, "Approve purchase", "Proceed Friday").unwrap();
    assert!(edit(&approved, json!({"description":"A second truck"})).is_err());
    let mut fields = json!(approved.issue.custom_fields);
    fields["purchase"]["quote"] = json!("F2");
    fields["purchase"]["extras_cents"] = json!(78000);
    assert!(edit(&approved, json!({"custom_fields":fields})).is_err());
    let opened = take(
        &db,
        &lead,
        &approved,
        "Reopen",
        "Installation price changed",
    )
    .unwrap();
    assert!(edit(&opened, json!({"custom_fields":fields})).is_err());
    fields["purchase_log"] = opened.issue.custom_fields["purchase_log"].clone();
    let mut forged = fields.clone();
    forged["purchase_log"][4]["by"] = json!("Sam");
    assert!(edit(&opened, json!({"custom_fields":forged})).is_err());
    let revised = edit(&opened, json!({"custom_fields":fields})).unwrap();
    let review = take(&db, &buyer, &revised, "Submit request", "Revised quote").unwrap();
    assert!(take(&db, &lead, &review, "Approve purchase", "OK").is_err());
    let decision = take(&db, &finance, &review, "Verify budget", "Fits").unwrap();
    let approved = take(&db, &lead, &decision, "Approve purchase", "Proceed now").unwrap();
    assert!(approved.comments.iter().all(|c| c.internal_only));
    for text in ["F1", "F2", "Fleet Equipment"] {
        let found = Tickets::list_issues(
            &db,
            &lead,
            &IssueFilter {
                text: Some(text.into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            found.items.first().map(|i| &i.key),
            Some(&approved.issue.key),
            "{text}"
        );
    }
    let log = &approved.issue.custom_fields["purchase_log"];
    assert_eq!(log[0]["by"], "Lena");
    assert_eq!(log[1]["by"], "Sam");
    assert_eq!(log[3]["balance"], 500000);
    for (index, revision, quote, note) in
        [(4, 1, "F1", "Proceed Friday"), (8, 2, "F2", "Proceed now")]
    {
        let entry = &log[index];
        assert_eq!(entry["actorId"], "Pat");
        assert_eq!(entry["action"], "Approve purchase");
        assert_eq!(entry["revision"], revision);
        assert_eq!(entry["note"], note);
        assert_eq!(entry["offer"]["quote"], quote);
    }
}

#[test]
fn a_purchase_cannot_import_approval_or_shed_the_workflow() {
    let db = TenantDb::open_in_memory().unwrap();
    let lead = actor("Pat", Role::Engineer);
    project(&db, &lead, "CAP", "capex");
    let ticket = file(&db, &lead, "CAP", "Lift");
    let fields = json!(ticket.issue.custom_fields);
    let mut forged = fields.clone();
    forged["purchase_log"] = json!([{"action":"Approve purchase"}]);
    let mut overflow = fields.clone();
    overflow["purchase"]["price_cents"] = json!(i64::MAX);
    let mut negative = fields;
    negative["purchase"]["extras_cents"] = json!(-1);
    for invalid in [json!({}), forged, overflow, negative] {
        assert!(Tickets::create_issue(&db, &lead, request(json!({
            "project_key":"CAP", "title":"Lift", "description":"Replace unit", "custom_fields":invalid
        }))).is_err());
    }
    let mut project = Tickets::get_project(&db, &lead, "CAP").unwrap();
    project
        .workflow
        .transitions
        .iter_mut()
        .for_each(|step| step.lead_only = false);
    assert!(
        Tickets::update_project(
            &db,
            &lead,
            "CAP",
            request(json!({
                "expected_version":project.version, "workflow":project.workflow
            }))
        )
        .is_err()
    );
}

fn measured_pair(id: &str, mm: f64) -> Value {
    json!({
        "file":format!("bracket-{id}.step"), "digest":id.repeat(64), "unit":"mm",
        "part":{"index":1,"name":"Carriage","bounds":[[0.,0.,0.],[2.,2.,2.]]},
        "neighbor":{"index":2,"name":"Block","bounds":[[0.,0.,2.+mm],[2.,2.,4.+mm]]},
        "clearance_mm": mm, "intersection_volume_mm3": 0., "surface_distance_mm": mm
    })
}

#[test]
fn a_fit_review_binds_the_actual_failed_pair_to_a_fresh_verified_revision() {
    let db = TenantDb::open_in_memory().unwrap();
    let pat = actor("Pat", Role::Engineer);
    let mia = actor("Mia", Role::Engineer);
    project(&db, &pat, "ENG", "engineering_quality");
    let a = measured_pair("a", 2.);
    let b = measured_pair("b", 0.5);
    let c = measured_pair("c", 1.5);
    let review = json!({"earlier":a,"later":b,"minimum_mm":1.0});
    let submit = |fields: Value| {
        Tickets::create_issue(
            &db,
            &pat,
            request(json!({
                "project_key":"ENG", "title":"Lift carriage", "issue_type":"change_request",
                "description":"Keep the full travel clear.", "custom_fields": fields
            })),
        )
    };
    for (path, wrong) in [
        ("/minimum_mm", json!(0)),
        ("/later", c.clone()),
        ("/earlier/digest", b["digest"].clone()),
        ("/later/intersection_volume_mm3", Value::Null),
        ("/later/part/index", json!(2)),
        ("/later/part/bounds/0/1", json!(20)),
    ] {
        let mut invalid = review.clone();
        *invalid.pointer_mut(path).unwrap() = wrong;
        assert!(submit(json!({"fit_review":invalid})).is_err(), "{path}");
    }
    assert!(submit(json!({"fit_review":review,"change_study":change_study()})).is_err());
    assert!(submit(json!({"fit_review":review,"review_log":[]})).is_err());
    let original = submit(json!({"fit_review":review})).unwrap();
    let verify = |who: &Actor, ticket: &IssueDetail, pair: &Value| {
        Tickets::transition_issue(
            &db,
            who,
            &ticket.issue.key,
            request(json!({
                "expected_version":ticket.issue.version, "action":"Record verification",
                "comment":"Measured the corrected pair", "fit_verification":pair
            })),
        )
    };
    for action in [
        "Record verification",
        "Return for revision",
        "Approve revision",
    ] {
        assert!(take(&db, &pat, &original, action, "No measurement").is_err());
    }
    let mut proof = json!({"baseline":b, "candidate":c});
    for (path, wrong) in [
        ("/baseline/unit", json!("in")),
        ("/baseline/part/index", json!(9)),
        ("/baseline/part/bounds/1/2", json!(9)),
        ("/baseline/digest", a["digest"].clone()),
        ("/baseline/clearance_mm", json!(0.6)),
        ("/candidate", measured_pair("c", 0.999)),
        ("/candidate/neighbor/name", json!("Cover")),
        ("/candidate/digest", b["digest"].clone()),
        ("/candidate/digest", a["digest"].clone()),
        ("/candidate/intersection_volume_mm3", json!(0.001)),
        ("/candidate/intersection_volume_mm3", Value::Null),
        ("/candidate/clearance_mm", Value::Null),
        ("/candidate/surface_distance_mm", json!(0.1)),
    ] {
        let mut changed = proof.clone();
        *changed.pointer_mut(path).unwrap() = wrong;
        assert!(verify(&mia, &original, &changed).is_err(), "{path}");
    }
    assert!(verify(&actor("Mia", Role::Agent), &original, &proof).is_err());
    proof["baseline"]["file"] = json!("download (1).step");
    proof["baseline"]["part"]["bounds"][0][0] = json!(1e-9);
    let verified = verify(&mia, &original, &proof).unwrap();
    assert!(verify(&mia, &original, &proof).is_err());
    let signed = &verified.issue.custom_fields["review_log"][0];
    assert_eq!(signed["actorId"], "Mia");
    assert_eq!(signed["note"], "Measured the corrected pair");
    assert_eq!(
        signed["fit_verification"]["candidate"]["digest"],
        c["digest"]
    );
    assert_eq!(signed["fit_verification"]["candidate"]["clearance_mm"], 1.5);
    assert!(take(&db, &pat, &verified, "Approve one order", "Rush").is_err());
    assert!(take(&db, &mia, &verified, "Approve revision", "Release").is_err());
    assert!(
        Tickets::update_issue(
            &db,
            &pat,
            &verified.issue.key,
            request(json!({
                "expected_version":verified.issue.version, "custom_fields":{"fit_review":review}
            }))
        )
        .is_err()
    );
    let approved = take(&db, &pat, &verified, "Approve revision", "Release C").unwrap();
    let reopened = take(&db, &pat, &approved, "Reopen", "Check again").unwrap();
    assert_eq!(reopened.issue.custom_fields["review_log"][0], *signed);
    assert!(take(&db, &pat, &reopened, "Approve revision", "Reuse signed C").is_err());
    assert!(
        take(
            &db,
            &mia,
            &reopened,
            "Record verification",
            "No new reading"
        )
        .is_err()
    );
    let checked = verify(&mia, &reopened, &proof).unwrap();
    assert_eq!(
        checked.issue.custom_fields["review_log"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn measured_clearance_allows_rounding_at_the_limit_but_never_contact() {
    let db = TenantDb::open_in_memory().unwrap();
    let pat = actor("Pat", Role::Engineer);
    project(&db, &pat, "ENG", "engineering_quality");
    let submit = |later: &Value, minimum: f64| {
        Tickets::create_issue(
            &db,
            &pat,
            request(json!({
                "project_key":"ENG", "title":"Check gap", "issue_type":"change_request",
                "description":"Check the gap on the new carriage.",
                "custom_fields":{"fit_review":{
                    "earlier":measured_pair("a",2.),"later":later,"minimum_mm":minimum
                }}
            })),
        )
    };
    let verify = |ticket: IssueDetail, mm: f64| {
        Tickets::transition_issue(
            &db,
            &pat,
            &ticket.issue.key,
            request(json!({
                "action":"Record verification", "expected_version":ticket.issue.version,
                "comment":"Measured clearance", "fit_verification":{
                    "baseline":ticket.issue.custom_fields["fit_review"]["later"], "candidate":measured_pair("c",mm)
                }
            })),
        )
    };
    let measured = 0.9999999999999991;
    assert!(submit(&measured_pair("b", measured), 1.).is_err());
    let contact = measured_pair("b", 0.);
    assert!(verify(submit(&contact, 1e-8).unwrap(), 0.).is_err());
    verify(submit(&contact, 1.).unwrap(), measured).unwrap();
}

#[test]
fn release_decisions_follow_verification_scope_and_reopens() {
    let db = TenantDb::open_in_memory().unwrap();
    let lead = actor("Imani", Role::Engineer);
    let dev = actor("Avi", Role::Engineer);
    Tickets::create_project(&db, &lead, request(json!({
        "key":"MOB", "company":"US01", "name":"Mobile", "lead_id":lead.id,
        "workflow_preset":"software", "board_kind":"scrum"
    }))).unwrap();
    let sprint = Tickets::create_sprint(&db, &lead, "MOB", request(json!({"name":"Phone release"}))).unwrap();
    Tickets::start_sprint(&db, &lead, "MOB", &sprint.id).unwrap();
    let review = || Tickets::release_review(&db, &lead, "MOB", &sprint.id).unwrap();
    let decide = |actor: &Actor, stamp: &str, approved: bool| {
        Tickets::decide_release(&db, actor, "MOB", &sprint.id, request(json!({
            "approved":approved, "stamp":stamp, "reason":"Private decision notes"
        })))
    };
    let close = |id: &str, outcome: &str, note: &str| {
        let version = Tickets::get_issue(&db, &dev, id).unwrap().issue.version;
        Tickets::transition_issue(&db, &dev, id, request(json!({
            "expected_version":version, "action":"Resolve", "resolution":outcome, "comment":note
        })))
    };
    assert!(!review().can_go);
    let bug = Tickets::create_issue(&db, &dev, request(json!({
        "project_key":"MOB", "sprint_id":sprint.id, "title":"Retry upload", "issue_type":"bug"
    }))).unwrap().issue.key;
    let duplicate = Tickets::create_issue(&db, &dev, request(json!({
        "project_key":"MOB", "sprint_id":sprint.id, "title":"Second report",
        "initial_links":[{"kind":"issue", "relation":"duplicates", "target_key":bug}]
    }))).unwrap().issue.key;
    let qa = Tickets::create_issue(&db, &lead, request(json!({
        "project_key":"MOB", "title":"Try on both devices", "labels":["QA"],
        "initial_links":[{"kind":"issue", "relation":"is_blocked_by", "target_key":bug}]
    }))).unwrap().issue.key;
    let pending = review();
    assert_eq!(pending.tickets.len(), 3);
    assert!(!pending.can_go);
    assert_eq!(pending.tickets[1].duplicate_of, [bug.clone()]);
    assert!(!pending.tickets[2].in_scope);
    assert!(decide(&dev, &pending.stamp, false).is_err());
    assert!(decide(&actor("Imani", Role::Agent), &pending.stamp, false).is_err());
    assert!(decide(&lead, &pending.stamp, true).is_err());
    let held = decide(&lead, &pending.stamp, false).unwrap();
    assert!(decide(&lead, &pending.stamp, false).is_err());
    assert_eq!(held.decisions[0].tickets, pending.tickets);
    close(&duplicate, "duplicate", "").unwrap();
    close(&bug, "fixed", "").unwrap();
    assert!(!review().can_go);
    assert!(close(&qa, "done", " ").is_err());
    let checked = close(&qa, "done", "Confidential results").unwrap();
    assert!(checked.comments[0].internal_only);
    let ready = review();
    assert!(ready.can_go);
    assert_eq!(ready.tickets[2].verified_by.as_deref(), Some("Avi"));
    assert!(!serde_json::to_string(&ready).unwrap().contains("Confidential results"));
    assert!(decide(&lead, &held.stamp, true).is_err());
    let signed = decide(&lead, &ready.stamp, true).unwrap();
    assert_eq!(signed.decisions[0].by, "Imani");
    assert_eq!(signed.decisions[1].tickets, pending.tickets);
    take(&db, &dev, &Tickets::get_issue(&db, &dev, &bug).unwrap(), "Reopen", "").unwrap();
    assert!(!review().can_go);
    close(&bug, "fixed", "").unwrap();
    let stale = review();
    assert!(!stale.can_go);
    assert!(stale.tickets[2].verified_by.is_none());
    assert!(decide(&lead, &stale.stamp, true).is_err());
    take(&db, &dev, &checked, "Reopen", "").unwrap();
    close(&qa, "wont_do", "").unwrap();
    assert!(!review().can_go);
    let mut other = actor("other", Role::Admin);
    other.allowed_companies.push(bomcad_erp_core::CompanyCode::new("Z9"));
    assert!(Tickets::release_review(&db, &other, "MOB", &sprint.id).is_err());
}

#[test]
fn release_delivery_follows_each_report_through_partial_rollout_failure_and_reopening() {
    let db = TenantDb::open_in_memory().unwrap();
    let lead = actor("Imani", Role::Engineer);
    let rep = actor("Avi", Role::Engineer);
    Tickets::create_project(
        &db,
        &lead,
        request(json!({
            "key":"MOB", "company":"US01", "name":"Mobile", "lead_id":lead.id,
            "workflow_preset":"software", "board_kind":"scrum"
        })),
    )
    .unwrap();
    let sprint =
        Tickets::create_sprint(&db, &lead, "MOB", request(json!({"name":"Friday"}))).unwrap();
    Tickets::start_sprint(&db, &lead, "MOB", &sprint.id).unwrap();
    let file = |title: &str, links: Value| {
        Tickets::create_issue(&db,&rep,request(json!({
        "project_key":"MOB","sprint_id":sprint.id,"title":title,"issue_type":"bug","initial_links":links
    }))).unwrap().issue.key
    };
    let bug = file("First report", json!([]));
    let duplicate = file(
        "Another account",
        json!([{"kind":"issue","relation":"duplicates","target_key":bug}]),
    );
    let resolve = |key: &str, resolution: &str| {
        let version = Tickets::get_issue(&db, &rep, key).unwrap().issue.version;
        Tickets::transition_issue(
            &db,
            &rep,
            key,
            request(json!({
                "expected_version":version,"action":"Resolve","resolution":resolution
            })),
        )
        .unwrap()
    };
    resolve(&duplicate, "duplicate");
    let fixed = resolve(&bug, "fixed");
    let review = || Tickets::release_review(&db, &lead, "MOB", &sprint.id).unwrap();
    let approve = || {
        Tickets::decide_release(
            &db,
            &lead,
            "MOB",
            &sprint.id,
            request(json!({
                "approved":true, "reason":"Verified on both devices", "stamp":review().stamp
            })),
        )
        .unwrap()
    };
    let date = chrono::Local::now().date_naive();
    let deploy = |actor: &Actor, stamp: &str, outcome: &str, reports: Value, version: &str| {
        Tickets::record_deployment(
            &db,
            actor,
            "MOB",
            &sprint.id,
            request(json!({
                "version":version,"scope":"Enrolled devices", "evidence":"Build log and device checks",
                "date":date,"stamp":stamp,"reports":reports,"outcome":outcome
            })),
        )
    };
    let reply = |stamp: &str, report: &str, confirmed: bool| {
        Tickets::record_release_reply(
            &db,
            &rep,
            "MOB",
            &sprint.id,
            request(json!({
                "stamp":stamp,"date":date,"report":report,"channel":"email",
                "note":"Confirmed receipt with customer","confirmed":confirmed
            })),
        )
    };
    let pending = || Tickets::release_follow_ups(&db, &rep, "MOB").unwrap();
    let all = json!([bug, duplicate]);
    assert!(deploy(&lead, &review().stamp, "full", all.clone(), "1").is_err());
    let go = approve();
    assert!(reply(&go.stamp, &bug, true).is_err());
    assert!(deploy(&rep, &go.stamp, "full", all.clone(), "1").is_err());
    assert!(deploy(&lead, &go.stamp, "full", json!([bug]), "1").is_err());
    assert!(deploy(&lead, &go.stamp, "partial", json!(["SUP-1"]), "1").is_err());
    assert!(deploy(&lead, &go.stamp, "full", all.clone(), "1 customer name").is_err());
    let pilot = deploy(&lead, &go.stamp, "partial", json!([bug]), "1.1").unwrap();
    assert_eq!(pilot.delivery.deployments[0].by, "Imani");
    assert_eq!(pending()[0].ready, 1);
    assert_eq!(pending()[0].waiting, 1);
    assert!(reply(&go.stamp, &bug, true).is_err());
    assert!(reply(&pilot.stamp, &duplicate, true).is_err());
    assert!(reply(&pilot.stamp, &bug, false).is_err());
    let answered = reply(&pilot.stamp, &bug, true).unwrap();
    assert_eq!(answered.delivery.replies[0].actor_id, "Avi");
    assert!(reply(&answered.stamp, &bug, true).is_err());
    assert!(deploy(&lead, &pilot.stamp, "full", all.clone(), "1.1").is_err());
    let full = deploy(&lead, &answered.stamp, "full", all.clone(), "1.1").unwrap();
    assert_eq!(pending()[0].ready, 1);
    reply(&full.stamp, &duplicate, true).unwrap();
    assert!(pending().is_empty());
    assert!(deploy(&lead, &review().stamp, "failed", all.clone(), "1.1").is_err());
    let failed = deploy(&lead, &review().stamp, "withdrawn", json!([]), "1.1").unwrap();
    assert_eq!(pending()[0].corrections, 2);
    let corrected = reply(&failed.stamp, &bug, true).unwrap();
    assert!(corrected.delivery.replies[2].correction);
    assert_eq!(pending()[0].corrections, 1);
    deploy(&lead, &corrected.stamp, "failed", json!([]), "1.2").unwrap();
    let restored = deploy(&lead, &review().stamp, "full", all.clone(), "1.2").unwrap();
    assert_eq!(pending()[0].ready, 2);
    let last = reply(&restored.stamp, &bug, true).unwrap();
    take(&db, &rep, &fixed, "Reopen", "Regression").unwrap();
    assert!(reply(&last.stamp, &duplicate, true).is_err());
    assert!(reply(&review().stamp, &duplicate, true).is_ok());
    assert_eq!(pending()[0].corrections, 1);
    resolve(&bug, "fixed");
    let again = approve();
    assert_eq!(again.delivery.deployments.len(), 5);
    assert_eq!(again.delivery.deployments[0].decision, 1);
    assert_eq!(again.delivery.replies.len(), 5);
    assert_eq!(pending()[0].ready, 0);
    assert_eq!(
        deploy(&lead, &again.stamp, "full", all, "1.3")
            .unwrap()
            .delivery
            .deployments[5]
            .decision,
        2
    );
    let mut outside = actor("Una", Role::Admin);
    outside
        .allowed_companies
        .push(bomcad_erp_core::CompanyCode::new("Z9"));
    assert!(Tickets::release_follow_ups(&db, &outside, "MOB").is_err());
}

#[test]
fn concurrent_signatures_commit_once_and_reopening_releases_the_original_terms() {
    let db = TenantDb::open_in_memory().unwrap();
    let first = actor("Pat", Role::Engineer);
    let second = actor("Max", Role::Engineer);
    let finance = actor("Zoe", Role::Engineer);
    let admin = actor("Lena", Role::Admin);
    project(&db, &first, "CAP", "capex");
    project(&db, &second, "OPS", "capex");
    let request_for = |project: &str, account: &str, currency: &str, quote: &str| {
        let ticket=Tickets::create_issue(&db,&finance,request(json!({
            "project_key":project,"title":format!("Private {quote}"), "description":"Safe lifting",
            "custom_fields":{"purchase":{"account":account,"currency":currency,"supplier":"Shop","quote":quote,
            "price_cents":230000,"extras_cents":25000,"terms":"Delivered"}}
        }))).unwrap();
        let review = take(&db, &finance, &ticket, "Submit request", "Use in the shop").unwrap();
        take(&db, &finance, &review, "Verify budget", "After repairs").unwrap()
    };
    let first_request = request_for("CAP", "Fleet   equipment", "USD", "A");
    let second_request = request_for("OPS", "  FLEET equipment ", "USD", "B");
    let budget = |project: &str| {
        Tickets::purchase_budgets(&db, &admin, project)
            .unwrap()
            .into_iter()
            .find(|b| b.currency == "USD")
            .unwrap()
    };
    assert_eq!(budget("CAP").available_cents, Some(500_000));
    assert_eq!(budget("CAP").history[0].action, "opening");
    assert_eq!(budget("CAP").history[0].by, "Zoe");
    assert_eq!(budget("OPS").history[0].by, "");
    let barrier = std::sync::Barrier::new(2);
    let approve = |lead: &Actor, ticket: &IssueDetail| {
        barrier.wait();
        take(
            &db,
            lead,
            ticket,
            "Approve purchase",
            "Use these exact terms",
        )
    };
    let (a, b) = std::thread::scope(|threads| {
        let a = threads.spawn(|| approve(&first, &first_request));
        let b = threads.spawn(|| approve(&second, &second_request));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a.is_ok(), b.is_ok());
    let (owner, accepted, other, blocked) = if let Ok(ticket) = a {
        (&first, ticket, &second, second_request)
    } else {
        (&second, b.unwrap(), &first, first_request)
    };
    let winner = &accepted.issue.project_key;
    let losing = &blocked.issue.project_key;
    let blocked_fund = budget(losing);
    assert_eq!(blocked_fund.committed_cents, 255000);
    assert_eq!(blocked_fund.elsewhere_cents, 255000);
    assert_eq!(blocked_fund.available_cents, Some(245000));
    assert_eq!(blocked_fund.requests.len(), 1);
    assert!(
        !serde_json::to_string(&blocked_fund)
            .unwrap()
            .contains(&accepted.issue.title)
    );
    assert!(take(&db, other, &blocked, "Approve purchase", "Insufficient").is_err());
    let mut fields = json!(accepted.issue.custom_fields);
    fields["purchase"]["account"] = json!("Renamed");
    fields["purchase"]["currency"] = json!("CAD");
    assert!(
        Tickets::update_issue(
            &db,
            owner,
            &accepted.issue.key,
            request(json!({
                "expected_version":accepted.issue.version, "custom_fields":fields
            }))
        )
        .is_err()
    );
    let archive = |value: bool| {
        let project = Tickets::get_project(&db, &admin, winner).unwrap();
        Tickets::update_project(
            &db,
            &admin,
            winner,
            request(json!({
                "expected_version":project.version,"archived":value,"name":"Equipment"
            })),
        )
        .unwrap();
    };
    archive(true);
    assert_eq!(budget(losing).available_cents, Some(245000));
    assert!(
        take(
            &db,
            other,
            &blocked,
            "Approve purchase",
            "Still insufficient"
        )
        .is_err()
    );
    archive(false);
    let canada = request_for(losing, "Fleet equipment", "CAD", "Canada");
    take(&db, other, &canada, "Approve purchase", "Canadian fleet").unwrap();
    assert_eq!(budget(losing).available_cents, Some(245000));
    let adjust = |actor: &Actor, stamp: &str, limit: i64| {
        Tickets::adjust_purchase_budget(
            &db,
            actor,
            losing,
            request(json!({
                "stamp":stamp,"limit_cents":limit,"reason":"Reallocated from a cancelled repair"
            })),
        )
    };
    assert!(adjust(other, &blocked_fund.stamp, 600000).is_err());
    assert!(adjust(&admin, &blocked_fund.stamp, 240000).is_err());
    let opened = take(&db, owner, &accepted, "Reopen", "Different price").unwrap();
    assert_eq!(budget(losing).available_cents, Some(500000));
    assert_eq!(
        budget(winner)
            .history
            .iter()
            .filter(|h| h.action == "release")
            .count(),
        1
    );
    assert!(adjust(&admin, &blocked_fund.stamp, 600000).is_err());
    take(
        &db,
        other,
        &blocked,
        "Approve purchase",
        "Capacity released",
    )
    .unwrap();
    let mut fields = json!(opened.issue.custom_fields);
    fields["purchase"]["quote"] = json!("C");
    fields["purchase"]["price_cents"] = json!(260000);
    let changed = Tickets::update_issue(
        &db,
        owner,
        &opened.issue.key,
        request(json!({
            "expected_version":opened.issue.version,"custom_fields":fields
        })),
    )
    .unwrap();
    let review = take(
        &db,
        owner,
        &changed,
        "Submit request",
        "Included installation",
    )
    .unwrap();
    let verify = |available: i64| {
        Tickets::transition_issue(
            &db,
            &finance,
            &review.issue.key,
            request(json!({
                "expected_version":review.issue.version,"action":"Verify budget","comment":"Reviewed remaining funds",
                "budget_available_cents":available
            })),
        )
    };
    assert!(verify(500000).is_err());
    let before = budget(losing);
    adjust(&admin, &before.stamp, 540000).unwrap();
    assert!(adjust(&admin, &before.stamp, 700000).is_err());
    assert!(verify(540000).is_err());
    let verified = verify(285000).unwrap();
    take(&db, owner, &verified, "Approve purchase", "New terms").unwrap();
    assert_eq!(budget(winner).available_cents, Some(0));
    assert_eq!(budget(winner).committed_cents, 540000);
    assert!(
        !serde_json::to_string(&budget(winner))
            .unwrap()
            .contains("cancelled repair")
    );
    let mut outsider = actor("external", Role::Admin);
    outsider
        .allowed_companies
        .push(bomcad_erp_core::CompanyCode::new("Z9"));
    assert!(Tickets::purchase_budgets(&db, &outsider, losing).is_err());
    assert!(adjust(&outsider, &budget(losing).stamp, 600000).is_err());
}

#[test]
fn support_contacts_require_a_person_and_keep_the_promise_through_delivery() {
    let db = TenantDb::open_in_memory().unwrap();
    let lead = actor("Pat", Role::Engineer);
    let agent = actor("Bot", Role::Agent);
    project(&db, &lead, "SUP", "support");
    project(&db, &lead, "OTHER", "service");
    let initial = file(&db, &lead, "SUP", "Missing address");
    let call = |actor: &Actor, ticket: &IssueDetail, mut fields: Value| {
        fields["expected_version"] = json!(ticket.issue.version);
        Tickets::record_contact(&db, actor, &ticket.issue.key, request(fields))
    };
    let plan =
        json!({"action":"plan","next_at":"2026-12-15T16:30:00Z","next_step":"Check the printout"});
    let answer = json!({"action":"reply","note":"Called to explain the change."});
    let ask = json!({"action":"ask","note":"Asked whether the address is readable."});
    let cancel = json!({"action":"withdraw","note":"Confirmed already."});
    let mut outsider = actor("Other", Role::Admin);
    outsider
        .allowed_companies
        .push(bomcad_erp_core::CompanyCode::new("Z9"));
    assert!(call(&agent, &initial, plan.clone()).is_err());
    assert!(call(&outsider, &initial, plan.clone()).is_err());
    let other = file(&db, &lead, "OTHER", "Install");
    assert!(call(&lead, &other, plan.clone()).is_err());
    assert!(call(&lead, &initial, cancel.clone()).is_err());
    assert!(
        call(
            &lead,
            &initial,
            json!({"action":"plan","next_step":"Missing date"})
        )
        .is_err()
    );
    assert!(call(&lead, &initial, json!({"action":"reply","note":"  "})).is_err());
    assert!(
        Tickets::create_issue(
            &db,
            &lead,
            request(json!({
                "project_key":"SUP","title":"Forged","custom_fields":{"support_log":[]}
            }))
        )
        .is_err()
    );
    let scheduled = call(&lead, &initial, plan.clone()).unwrap();
    assert!(call(&lead, &initial, answer.clone()).is_err());
    assert!(call(&lead, &scheduled, plan.clone()).is_err());
    assert!(
        Tickets::update_issue(
            &db,
            &lead,
            &scheduled.issue.key,
            request(json!({
                "expected_version":scheduled.issue.version,"custom_fields":{}
            }))
        )
        .is_err()
    );
    let work = take(&db, &lead, &scheduled, "Investigate", "Print layout").unwrap();
    let published = take(&db, &lead, &work, "Record release", "Released 4.8").unwrap();
    assert!(call(&lead, &published, ask.clone()).is_err());
    let delivered = take(&db, &lead, &published, "Verify delivery", "Running 4.8").unwrap();
    assert!(delivered.comments.iter().all(|c| c.internal_only));
    let checked = call(&lead, &delivered, ask).unwrap();
    let log = checked.issue.custom_fields["support_log"]
        .as_array()
        .unwrap();
    assert_eq!(log[0]["next_step"], "Check the printout");
    let note = checked.comments.iter().find(|c| c.body == "Released 4.8").unwrap();
    assert_eq!(log[2]["commentId"], note.id);
    assert_eq!(log[4]["kind"], "ask");
    assert_eq!(log[4]["actorId"], "Pat");
    assert_eq!(checked.issue.status, "follow_up");
    assert!(call(&lead, &checked, cancel.clone()).is_err());
    let next = call(&lead, &checked, plan).unwrap();
    let closed = take(
        &db,
        &lead,
        &next,
        "Confirm resolution",
        "Full address confirmed",
    )
    .unwrap();
    assert!(call(&lead, &closed, answer).is_err());
    let reopened = take(&db, &lead, &closed, "Reopen", "Further reply").unwrap();
    assert!(call(&lead, &reopened, cancel).is_err());
}
