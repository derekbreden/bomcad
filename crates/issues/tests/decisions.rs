use bomcad_erp_core::{Actor, ErpError, ErpResult, Role};
use bomcad_issues::{
    IssueDetail, IssueEngine as Tickets, IssueFilter, Resolution, TransitionIssueRequest,
    WorkflowPreset, preset_workflow, validate_workflow,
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
    Tickets::create_issue(
        db,
        author,
        request(json!({"project_key":project, "title":title})),
    )
    .unwrap()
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
            expected_version: ticket.issue.version,
            action: action.into(),
            resolution: None,
            comment: Some(note.into()),
        },
    )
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
    Tickets::transition_issue(
        &db,
        &user,
        &parent.key,
        request(json!({
            "expected_version":parent.version,"action":"Resolve","resolution":"fixed"
        })),
    )
    .unwrap();
    Tickets::complete_sprint(&db, &user, "APP", &friday.id, Default::default()).unwrap();
    assert!(create(child("Late finding")).sprint_id.is_none());
}
