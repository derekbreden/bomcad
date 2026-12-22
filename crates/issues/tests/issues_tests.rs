use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_erp_core::{Actor, CompanyCode, ErpError, Role};
use bomcad_issues::{
    AddAttachmentRequest, AddCommentRequest, AddLinkRequest, BoardKind, CompleteSprintRequest,
    CreateIssueRequest, CreateProjectRequest, CreateSprintRequest, IssueEngine, IssueFilter,
    IssueRelation, IssueType, LinkTarget, LinkedEntityKind, Priority, Resolution, SprintState,
    StatusCategory, TransitionIssueRequest, UpdateIssueRequest, UpdateProjectRequest, Workflow,
    WorkflowPreset, WorkflowStatus, WorkflowTransition,
};
use bomcad_platform_db::TenantDb;
use chrono::{Duration, Utc};

fn human(id: &str, role: Role, companies: &[&str]) -> Actor {
    Actor {
        id: id.to_string(),
        display_name: format!("{id} ({role:?})"),
        roles: vec![role],
        allowed_companies: companies.iter().map(|c| CompanyCode::new(*c)).collect(),
        allowed_plants: vec![],
    }
}

fn agent(id: &str) -> Actor {
    Actor {
        id: id.to_string(),
        display_name: "CAD Copilot".to_string(),
        roles: vec![Role::Agent],
        allowed_companies: vec![],
        allowed_plants: vec![],
    }
}

#[test]
fn project_workflows_enforce_transitions_comments_resolutions_and_human_only_closing() {
    let db = TenantDb::open_in_memory().expect("in-memory db");
    let kelly = human("kelly", Role::Engineer, &["US01"]);
    let bot = agent("copilot-1");

    let project = IssueEngine::create_project(
        &db,
        &kelly,
        CreateProjectRequest {
            key: "eng".into(),
            name: "Pump Mount Engineering".into(),
            description: "Hardware engineering and ECO triage".into(),
            company: CompanyCode::new("US01"),
            board_kind: BoardKind::Scrum,
            lead_id: Some("kelly".into()),
            default_assignee_id: Some("kelly".into()),
            workflow_preset: Some(WorkflowPreset::EngineeringQuality),
            workflow: None,
        },
    )
    .expect("create project");
    assert_eq!(project.key, "ENG");
    assert_eq!(project.next_issue_number, 1);

    let created = IssueEngine::create_issue(
        &db,
        &bot,
        CreateIssueRequest {
            project_key: "ENG".into(),
            issue_type: IssueType::ChangeRequest,
            title: "Tighten bolt clearance on Rev C pump bracket".into(),
            description: "Detected 0.2mm interference in bomcad-fit check.".into(),
            priority: Priority::Highest,
            assignee_id: None,
            parent_key: None,
            sprint_id: None,
            story_points: Some(5),
            estimate_minutes: Some(240),
            labels: vec!["ECO-Blocker".into(), "fit-clash".into(), "eco-blocker".into()],
            components: vec!["Hydraulics".into()],
            due_date: Some(Utc::now().date_naive() - Duration::days(1)),
            custom_fields: BTreeMap::from([("rev".into(), serde_json::json!("C"))]),
            initial_links: vec![LinkTarget::DomainEntity {
                entity_kind: LinkedEntityKind::Eco,
                entity_id: "ECO-2026-004".into(),
                label: Some("Bracket Rev C".into()),
            }],
        },
    )
    .expect("agent creates triage issue");

    assert_eq!(created.issue.key, "ENG-1");
    assert_eq!(created.issue.status, "triage");
    assert_eq!(created.issue.assignee_id.as_deref(), Some("kelly"));
    assert_eq!(created.issue.labels, vec!["eco-blocker", "fit-clash"]);
    assert_eq!(created.links.len(), 1);

    // Invalid workflow jump from triage directly to closed is rejected.
    assert!(matches!(
        IssueEngine::transition_issue(
            &db,
            &kelly,
            "ENG-1",
            TransitionIssueRequest {
                budget_available_cents: None,
                fit_verification: None,
                expected_version: 1,
                action: "Approve revision".into(),
                resolution: Some(Resolution::Fixed),
                comment: None,
            },
        ),
        Err(ErpError::Validation(_))
    ));

    let investigating = IssueEngine::transition_issue(
        &db,
        &bot,
        "ENG-1",
        TransitionIssueRequest {
            budget_available_cents: None,
            fit_verification: None,
            expected_version: 1,
            action: "Investigate".into(),
            resolution: None,
            comment: None,
        },
    )
    .expect("investigating");
    assert_eq!(investigating.issue.version, 2);

    let v3 = IssueEngine::transition_issue(
        &db,
        &kelly,
        "ENG-1",
        TransitionIssueRequest {
            budget_available_cents: None,
            fit_verification: None,
            expected_version: 2,
            action: "Record verification".into(),
            resolution: None,
            comment: Some("Checked the interference on a bench fixture".into()),
        },
    )
    .expect("verification");
    assert_eq!(v3.issue.version, 3);

    // Agent is blocked from human-only "Approve revision" transition.
    assert!(matches!(
        IssueEngine::transition_issue(
            &db,
            &bot,
            "ENG-1",
            TransitionIssueRequest {
                budget_available_cents: None,
                fit_verification: None,
                expected_version: 3,
                action: "Approve revision".into(),
                resolution: Some(Resolution::Fixed),
                comment: Some("Looks good".into()),
            },
        ),
        Err(ErpError::Unauthorized { .. })
    ));
    // Allowed transitions list for agent omits human-only transitions.
    let agent_view = IssueEngine::get_issue(&db, &bot, "ENG-1").unwrap();
    assert!(!agent_view.allowed_transitions.iter().any(|t| t.to == "closed"));

    // Approving without a signed note fails validation.
    assert!(matches!(
        IssueEngine::transition_issue(
            &db,
            &kelly,
            "ENG-1",
            TransitionIssueRequest {
                budget_available_cents: None,
                fit_verification: None,
                expected_version: 3,
                action: "Approve revision".into(),
                resolution: None,
                comment: None,
            },
        ),
        Err(ErpError::Validation(_))
    ));

    // The signed action sets the resolution.
    let closed = IssueEngine::transition_issue(
        &db,
        &kelly,
        "ENG-1",
        TransitionIssueRequest {
            budget_available_cents: None,
            fit_verification: None,
            expected_version: 3,
            action: "Approve revision".into(),
            resolution: None,
            comment: Some("Verified 1.5mm clearance on Rev C print".into()),
        },
    )
    .expect("human closes issue");
    assert_eq!(closed.issue.status, "closed");
    assert_eq!(closed.issue.status_category, StatusCategory::Done);
    assert_eq!(closed.issue.resolution, Some(Resolution::Approved));
    assert!(closed.issue.resolved_at.is_some());
    assert_eq!(closed.comments.len(), 2);

    // Removing a status still used by an issue is rejected when updating workflow.
    let bad_wf = Workflow {
        statuses: vec![
            WorkflowStatus {
                key: "triage".into(),
                name: "Triage".into(),
                category: StatusCategory::Todo,
                wip_limit: None,
                is_initial: true,
            },
            WorkflowStatus {
                key: "done".into(),
                name: "Done".into(),
                category: StatusCategory::Done,
                wip_limit: None,
                is_initial: false,
            },
        ],
        transitions: vec![WorkflowTransition {
            name: "Finish".into(),
            from: vec!["triage".into()],
            to: "done".into(),
            require_resolution: false,
            require_comment: false,
            comment_internal_only: false,
            human_only: false,
            lead_only: false,
            require_clear: false,
            outcome: None,
        }],
    };
    assert!(matches!(
        IssueEngine::update_project(
            &db,
            &kelly,
            "ENG",
            UpdateProjectRequest {
                expected_version: 1,
                workflow: Some(bad_wf),
                ..Default::default()
            },
        ),
        Err(ErpError::Validation(_))
    ));
}

#[test]
fn sprint_lifecycle_rollover_hierarchy_cas_links_attachments_and_query_language() {
    let db = TenantDb::open_in_memory().expect("in-memory db");
    let admin = human("derek", Role::Admin, &[]);
    let de_only = human("hans", Role::Engineer, &["DE01"]);

    IssueEngine::create_project(
        &db,
        &admin,
        CreateProjectRequest {
            key: "OPS".into(),
            name: "Shop Floor Operations".into(),
            description: String::new(),
            company: CompanyCode::new("US01"),
            board_kind: BoardKind::Scrum,
            lead_id: Some("derek".into()),
            default_assignee_id: None,
            workflow_preset: Some(WorkflowPreset::Standard),
            workflow: None,
        },
    )
    .expect("create OPS");

    // Company scope enforcement blocks DE01 user from reading US01 project.
    assert!(matches!(
        IssueEngine::get_project(&db, &de_only, "OPS"),
        Err(ErpError::Unauthorized { .. })
    ));

    let s1 = IssueEngine::create_sprint(
        &db,
        &admin,
        "OPS",
        CreateSprintRequest {
            name: "Sprint 1".into(),
            goal: "Ship fixture upgrades".into(),
            start_date: None,
            end_date: None,
        },
    )
    .expect("sprint 1");
    let s2 = IssueEngine::create_sprint(
        &db,
        &admin,
        "OPS",
        CreateSprintRequest {
            name: "Sprint 2".into(),
            goal: "CNC tooling refresh".into(),
            start_date: None,
            end_date: None,
        },
    )
    .expect("sprint 2");

    let active_s1 = IssueEngine::start_sprint(&db, &admin, "OPS", &s1.id).expect("start s1");
    assert_eq!(active_s1.state, SprintState::Active);

    // Starting a second concurrent active sprint fails validation.
    assert!(matches!(
        IssueEngine::start_sprint(&db, &admin, "OPS", &s2.id),
        Err(ErpError::Validation(_))
    ));

    // Create epic, story in sprint 1, and subtask under story.
    let epic = IssueEngine::create_issue(
        &db,
        &admin,
        CreateIssueRequest {
            project_key: "OPS".into(),
            issue_type: IssueType::Epic,
            title: "Cell 4 Automation".into(),
            description: String::new(),
            priority: Priority::High,
            assignee_id: Some("derek".into()),
            parent_key: None,
            sprint_id: None,
            story_points: None,
            estimate_minutes: None,
            labels: vec!["automation".into()],
            components: vec!["cnc".into()],
            due_date: None,
            custom_fields: BTreeMap::new(),
            initial_links: vec![],
        },
    )
    .expect("epic");
    assert_eq!(epic.issue.key, "OPS-1");

    let story_done = IssueEngine::create_issue(
        &db,
        &admin,
        CreateIssueRequest {
            project_key: "OPS".into(),
            issue_type: IssueType::Story,
            title: "Calibrate spindle probe".into(),
            description: "Zero offset on Haas VF-2".into(),
            priority: Priority::High,
            assignee_id: Some("derek".into()),
            parent_key: Some("OPS-1".into()),
            sprint_id: Some(Some(s1.id.clone())),
            story_points: Some(3),
            estimate_minutes: Some(120),
            labels: vec!["calibration".into()],
            components: vec!["cnc".into()],
            due_date: None,
            custom_fields: BTreeMap::new(),
            initial_links: vec![LinkTarget::DomainEntity {
                entity_kind: LinkedEntityKind::Part,
                entity_id: "PART-SPINDLE-01".into(),
                label: None,
            }],
        },
    )
    .expect("story_done");
    assert_eq!(story_done.issue.key, "OPS-2");

    let bug_open = IssueEngine::create_issue(
        &db,
        &admin,
        CreateIssueRequest {
            project_key: "OPS".into(),
            issue_type: IssueType::Bug,
            title: "Coolant sensor false positive".into(),
            description: "Trips under high flow".into(),
            priority: Priority::Highest,
            assignee_id: None,
            parent_key: Some("OPS-1".into()),
            sprint_id: Some(Some(s1.id.clone())),
            story_points: Some(5),
            estimate_minutes: None,
            labels: vec!["coolant".into(), "urgent".into()],
            components: vec!["sensors".into()],
            due_date: Some(Utc::now().date_naive() - Duration::days(2)),
            custom_fields: BTreeMap::new(),
            initial_links: vec![],
        },
    )
    .expect("bug_open");
    assert_eq!(bug_open.issue.key, "OPS-3");

    // Subtask without parent is rejected.
    assert!(matches!(
        IssueEngine::create_issue(
            &db,
            &admin,
            CreateIssueRequest {
                project_key: "OPS".into(),
                issue_type: IssueType::Subtask,
                title: "Orphan subtask".into(),
                description: String::new(),
                priority: Priority::Low,
                assignee_id: None,
                parent_key: None,
                sprint_id: None,
                story_points: None,
                estimate_minutes: None,
                labels: vec![],
                components: vec![],
                due_date: None,
                custom_fields: BTreeMap::new(),
                initial_links: vec![],
            },
        ),
        Err(ErpError::Validation(_))
    ));

    // Bidirectional issue link: OPS-3 blocks OPS-2 -> visible on OPS-2 as is_blocked_by OPS-3.
    let link = IssueEngine::add_link(
        &db,
        &admin,
        "OPS-3",
        AddLinkRequest {
            target: LinkTarget::Issue {
                target_key: "OPS-2".into(),
                relation: IssueRelation::Blocks,
            },
        },
    )
    .expect("add blocks link");
    let ops2_detail = IssueEngine::get_issue(&db, &admin, "OPS-2").expect("get OPS-2");
    assert!(ops2_detail.links.iter().any(|l| {
        matches!(
            &l.target,
            LinkTarget::Issue {
                target_key,
                relation: IssueRelation::IsBlockedBy
            } if target_key == "OPS-3"
        )
    }));

    // Comment + Attachment roundtrip + path traversal filename rejected.
    IssueEngine::add_comment(
        &db,
        &admin,
        "OPS-3",
        AddCommentRequest {
            body: "Measured 4.9V spike on sensor lead.".into(),
            internal_only: true,
        },
    )
    .expect("comment");

    assert!(matches!(
        IssueEngine::add_attachment(
            &db,
            &admin,
            "OPS-3",
            AddAttachmentRequest {
                filename: "../secret.txt".into(),
                content_type: "text/plain".into(),
                content_base64: BASE64.encode(b"nope"),
            },
        ),
        Err(ErpError::Validation(_))
    ));

    let att_meta = IssueEngine::add_attachment(
        &db,
        &admin,
        "OPS-3",
        AddAttachmentRequest {
            filename: "scope-trace.csv".into(),
            content_type: "text/csv".into(),
            content_base64: BASE64.encode(b"t,v\n0,4.9\n"),
        },
    )
    .expect("upload attachment");
    let att_full = IssueEngine::get_attachment(&db, &admin, "OPS-3", &att_meta.id).expect("read");
    assert_eq!(att_full.bytes, b"t,v\n0,4.9\n");

    // CAS optimistic concurrency conflict on stale version.
    let updated = IssueEngine::update_issue(
        &db,
        &admin,
        "OPS-3",
        UpdateIssueRequest {
            expected_version: 1,
            add_logged_minutes: Some(45),
            ..Default::default()
        },
    )
    .expect("log time");
    assert_eq!(updated.issue.version, 2);
    assert_eq!(updated.issue.logged_minutes, 45);
    assert!(matches!(
        IssueEngine::update_issue(
            &db,
            &admin,
            "OPS-3",
            UpdateIssueRequest {
                expected_version: 1,
                title: Some("Stale write".into()),
                ..Default::default()
            },
        ),
        Err(ErpError::ConcurrencyConflict {
            expected: 1,
            actual: 2,
            ..
        })
    ));

    // Move OPS-2 to done, keep OPS-3 open, then complete sprint 1 rolling over into sprint 2.
    IssueEngine::transition_issue(
        &db,
        &admin,
        "OPS-2",
        TransitionIssueRequest {
            budget_available_cents: None,
            fit_verification: None,
            expected_version: 1,
            action: "Start work".into(),
            resolution: None,
            comment: None,
        },
    )
    .expect("start OPS-2");
    let blocked = IssueEngine::list_issues(&db, &admin, &IssueFilter {
        query: Some("blocked = true".into()),
        ..Default::default()
    }).unwrap();
    assert_eq!(blocked.total, 1);
    assert_eq!(blocked.items[0].blocked_by, ["OPS-3"]);
    let close = TransitionIssueRequest {
        budget_available_cents: None,
        fit_verification: None,
        expected_version: 2, action: "Complete".into(), resolution: Some(Resolution::Done), comment: None,
    };
    let error = IssueEngine::transition_issue(&db, &admin, "OPS-2", close).unwrap_err();
    assert!(error.to_string().contains("OPS-3"));
    assert!(IssueEngine::remove_link(&db, &admin, "OPS-3", &link.id).expect("unlink"));
    IssueEngine::transition_issue(
        &db,
        &admin,
        "OPS-2",
        TransitionIssueRequest {
            budget_available_cents: None,
            fit_verification: None,
            expected_version: 2,
            action: "Complete".into(),
            resolution: Some(Resolution::Done),
            comment: None,
        },
    )
    .expect("done OPS-2");

    let report = IssueEngine::complete_sprint(
        &db,
        &admin,
        "OPS",
        &s1.id,
        CompleteSprintRequest {
            rollover_sprint_id: Some(s2.id.clone()),
        },
    )
    .expect("complete sprint 1");
    assert_eq!(report.completed_issues, 1);
    assert_eq!(report.completed_points, 3);
    assert_eq!(report.rolled_over_issues, 1);
    assert_eq!(report.rolled_over_points, 5);
    assert_eq!(report.rolled_over_keys, vec!["OPS-3"]);

    let rolled = IssueEngine::get_issue(&db, &admin, "OPS-3").expect("OPS-3 after rollover");
    assert_eq!(rolled.issue.sprint_id.as_deref(), Some(s2.id.as_str()));

    // Query language filters + cross-domain entity lookup.
    let q_res = IssueEngine::list_issues(
        &db,
        &admin,
        &IssueFilter {
            query: Some(
                "project = OPS AND priority >= high AND assignee = unassigned ORDER BY priority DESC"
                    .into(),
            ),
            ..Default::default()
        },
    )
    .expect("query language");
    assert_eq!(q_res.total, 1);
    assert_eq!(q_res.items[0].key, "OPS-3");

    let by_part = IssueEngine::list_issues(
        &db,
        &admin,
        &IssueFilter {
            linked_entity_kind: Some(LinkedEntityKind::Part),
            linked_entity_id: Some("PART-SPINDLE-01".into()),
            ..Default::default()
        },
    )
    .expect("linked entity lookup");
    assert_eq!(by_part.total, 1);
    assert_eq!(by_part.items[0].key, "OPS-2");

    // Board view and metrics.
    let board = IssueEngine::board_view(&db, &admin, "OPS", Some(&s2.id)).expect("board");
    assert_eq!(board.total_story_points, 5);

    let metrics = IssueEngine::project_metrics(&db, &admin, "OPS", None).expect("metrics");
    assert_eq!(metrics.total_issues, 3);
    assert_eq!(metrics.done_issues, 1);
    assert_eq!(metrics.open_issues, 2);
    assert_eq!(metrics.overdue_open, 1);
    assert_eq!(metrics.sprint_velocity.len(), 1);
    assert_eq!(metrics.sprint_velocity[0].completed_points, 3);


    assert!(IssueEngine::delete_attachment(&db, &admin, "OPS-3", &att_meta.id).expect("del att"));

    // Verify unlink and attachment removal emitted canonical domain events.
    let event_types: Vec<String> = db
        .with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT event_type FROM events WHERE aggregate_id = 'OPS-3' ORDER BY seq ASC",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .expect("query events");
    assert!(event_types.iter().any(|t| t == "issue.unlinked"));
    assert!(event_types.iter().any(|t| t == "issue.attachment_removed"));
}

#[test]
fn reads_on_fresh_database_stay_read_only_without_creating_tables() {
    let db = TenantDb::open_in_memory().expect("in-memory db");
    let admin = human("derek", Role::Admin, &[]);

    assert!(IssueEngine::list_projects(&db, &admin, true).expect("list projects").is_empty());
    let empty_page = IssueEngine::list_issues(&db, &admin, &IssueFilter::default()).expect("list");
    assert_eq!(empty_page.total, 0);
    assert!(empty_page.items.is_empty());
    assert!(matches!(
        IssueEngine::get_project(&db, &admin, "ENG"),
        Err(ErpError::NotFound(_))
    ));
    assert!(matches!(
        IssueEngine::list_sprints(&db, &admin, "ENG"),
        Err(ErpError::NotFound(_))
    ));
    assert!(matches!(
        IssueEngine::board_view(&db, &admin, "ENG", None),
        Err(ErpError::NotFound(_))
    ));
    assert!(matches!(
        IssueEngine::project_metrics(&db, &admin, "ENG", None),
        Err(ErpError::NotFound(_))
    ));
    assert!(matches!(
        IssueEngine::get_issue(&db, &admin, "ENG-1"),
        Err(ErpError::NotFound(_))
    ));
    assert!(matches!(
        IssueEngine::get_attachment(&db, &admin, "ENG-1", "att-1"),
        Err(ErpError::NotFound(_))
    ));

    let table_count: i64 = db
        .with_reader(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name LIKE 'issues_%'",
                [],
                |r| r.get(0),
            )?)
        })
        .expect("sqlite_master");
    assert_eq!(table_count, 0, "pure GET paths should not initialize tables");
}

#[test]
fn json_null_clears_optional_fields_and_noop_patch_preserves_version() {
    let db = TenantDb::open_in_memory().expect("in-memory db");
    let admin = human("derek", Role::Admin, &[]);

    let project = IssueEngine::create_project(
        &db,
        &admin,
        CreateProjectRequest {
            key: "QA".into(),
            name: "Quality".into(),
            description: String::new(),
            company: CompanyCode::new("US01"),
            board_kind: BoardKind::Kanban,
            lead_id: Some("derek".into()),
            default_assignee_id: Some("derek".into()),
            workflow_preset: Some(WorkflowPreset::Standard),
            workflow: None,
        },
    )
    .expect("project");

    // JSON null clears lead_id while leaving omitted default_assignee_id intact.
    let proj_patch: UpdateProjectRequest = serde_json::from_value(serde_json::json!({
        "expected_version": project.version,
        "lead_id": null
    }))
    .expect("deserialize project patch");
    assert_eq!(proj_patch.lead_id, Some(None));
    assert_eq!(proj_patch.default_assignee_id, None);
    let updated_proj =
        IssueEngine::update_project(&db, &admin, "QA", proj_patch).expect("clear lead_id");
    assert_eq!(updated_proj.lead_id, None);
    assert_eq!(updated_proj.default_assignee_id.as_deref(), Some("derek"));
    assert_eq!(updated_proj.version, 2);

    // No-op project PATCH preserves version.
    let noop_proj = IssueEngine::update_project(
        &db,
        &admin,
        "QA",
        UpdateProjectRequest {
            expected_version: 2,
            name: Some("Quality".into()),
            ..Default::default()
        },
    )
    .expect("noop project patch");
    assert_eq!(noop_proj.version, 2);

    let sprint = IssueEngine::create_sprint(
        &db,
        &admin,
        "QA",
        CreateSprintRequest {
            name: "S1".into(),
            goal: String::new(),
            start_date: None,
            end_date: None,
        },
    )
    .expect("sprint");
    let parent = IssueEngine::create_issue(
        &db,
        &admin,
        CreateIssueRequest {
            project_key: "QA".into(),
            issue_type: IssueType::Epic,
            title: "Parent epic".into(),
            description: String::new(),
            priority: Priority::Medium,
            assignee_id: None,
            parent_key: None,
            sprint_id: None,
            story_points: None,
            estimate_minutes: None,
            labels: vec![],
            components: vec![],
            due_date: None,
            custom_fields: BTreeMap::new(),
            initial_links: vec![],
        },
    )
    .expect("parent");
    let created = IssueEngine::create_issue(
        &db,
        &admin,
        CreateIssueRequest {
            project_key: "QA".into(),
            issue_type: IssueType::Task,
            title: "Check 100% seal_test".into(),
            description: "Initial notes".into(),
            priority: Priority::Medium,
            assignee_id: Some("alice".into()),
            parent_key: Some(parent.issue.key.clone()),
            sprint_id: Some(Some(sprint.id.clone())),
            story_points: Some(8),
            estimate_minutes: Some(180),
            labels: vec![],
            components: vec!["seals".into()],
            due_date: Some(Utc::now().date_naive()),
            custom_fields: BTreeMap::from([("lot".into(), serde_json::json!("L-1"))]),
            initial_links: vec![],
        },
    )
    .expect("child issue");

    // No-op issue PATCH does not increment version or append activity.
    let before_act = created.activity.len();
    let noop_issue = IssueEngine::update_issue(
        &db,
        &admin,
        &created.issue.key,
        UpdateIssueRequest {
            expected_version: 1,
            title: Some("Check 100% seal_test".into()),
            ..Default::default()
        },
    )
    .expect("noop issue patch");
    assert_eq!(noop_issue.issue.version, 1);
    assert_eq!(noop_issue.activity.len(), before_act);

    // Explicit JSON nulls clear nullable fields while updating the other activity-tracked fields.
    let patch: UpdateIssueRequest = serde_json::from_value(serde_json::json!({
        "expected_version": 1,
        "description": "Updated spec",
        "assignee_id": null,
        "parent_key": null,
        "sprint_id": null,
        "story_points": null,
        "estimate_minutes": null,
        "rank": 42,
        "components": ["valves"],
        "due_date": null,
        "custom_fields": { "lot": "L-2" }
    }))
    .expect("deserialize issue patch");
    let cleared =
        IssueEngine::update_issue(&db, &admin, &created.issue.key, patch).expect("apply patch");
    assert_eq!(cleared.issue.version, 2);
    assert_eq!(cleared.issue.description, "Updated spec");
    assert_eq!(cleared.issue.assignee_id, None);
    assert_eq!(cleared.issue.parent_key, None);
    assert_eq!(cleared.issue.sprint_id, None);
    assert_eq!(cleared.issue.story_points, None);
    assert_eq!(cleared.issue.estimate_minutes, None);
    assert_eq!(cleared.issue.rank, 42);
    assert_eq!(cleared.issue.components, vec!["valves"]);
    assert_eq!(cleared.issue.due_date, None);
    assert_eq!(
        cleared.issue.custom_fields.get("lot"),
        Some(&serde_json::json!("L-2"))
    );

    let logged_fields: Vec<&str> = cleared
        .activity
        .iter()
        .filter_map(|a| a.field.as_deref())
        .collect();
    for expected in [
        "description",
        "assignee_id",
        "parent_key",
        "sprint_id",
        "story_points",
        "estimate_minutes",
        "rank",
        "components",
        "due_date",
        "custom_fields",
    ] {
        assert!(
            logged_fields.contains(&expected),
            "missing activity entry for field '{expected}' in {logged_fields:?}"
        );
    }

    // LIKE wildcard characters '%' and '_' match literally rather than as wildcards.
    let literal_pct = IssueEngine::list_issues(
        &db,
        &admin,
        &IssueFilter {
            text: Some("100%".into()),
            ..Default::default()
        },
    )
    .expect("literal %");
    assert_eq!(literal_pct.total, 1);
    let bogus_wildcard = IssueEngine::list_issues(
        &db,
        &admin,
        &IssueFilter {
            text: Some("sealXtest".into()),
            ..Default::default()
        },
    )
    .expect("underscore not wildcard");
    assert_eq!(bogus_wildcard.total, 0);
    let literal_underscore = IssueEngine::list_issues(
        &db,
        &admin,
        &IssueFilter {
            query: Some(r#"text ~ "seal_test""#.into()),
            ..Default::default()
        },
    )
    .expect("literal _ in query");
    assert_eq!(literal_underscore.total, 1);
}

#[test]
fn company_scope_blocks_cross_company_links_parents_and_child_visibility() {
    let db = TenantDb::open_in_memory().expect("in-memory db");
    let admin = human("derek", Role::Admin, &[]);
    let us_eng = human("alice", Role::Engineer, &["US01"]);

    for (key, company) in [("US", "US01"), ("DE", "DE01")] {
        IssueEngine::create_project(
            &db,
            &admin,
            CreateProjectRequest {
                key: key.into(),
                name: format!("{key} Project"),
                description: String::new(),
                company: CompanyCode::new(company),
                board_kind: BoardKind::Kanban,
                lead_id: None,
                default_assignee_id: None,
                workflow_preset: Some(WorkflowPreset::Standard),
                workflow: None,
            },
        )
        .expect("project");
    }

    let us_epic = IssueEngine::create_issue(
        &db,
        &admin,
        CreateIssueRequest {
            project_key: "US".into(),
            issue_type: IssueType::Epic,
            title: "US parent".into(),
            description: String::new(),
            priority: Priority::Medium,
            assignee_id: None,
            parent_key: None,
            sprint_id: None,
            story_points: None,
            estimate_minutes: None,
            labels: vec![],
            components: vec![],
            due_date: None,
            custom_fields: BTreeMap::new(),
            initial_links: vec![],
        },
    )
    .expect("us epic");
    let de_epic = IssueEngine::create_issue(
        &db,
        &admin,
        CreateIssueRequest {
            project_key: "DE".into(),
            issue_type: IssueType::Epic,
            title: "DE parent".into(),
            description: String::new(),
            priority: Priority::Medium,
            assignee_id: None,
            parent_key: None,
            sprint_id: None,
            story_points: None,
            estimate_minutes: None,
            labels: vec![],
            components: vec![],
            due_date: None,
            custom_fields: BTreeMap::new(),
            initial_links: vec![],
        },
    )
    .expect("de epic");
    let de_child = IssueEngine::create_issue(
        &db,
        &admin,
        CreateIssueRequest {
            project_key: "DE".into(),
            issue_type: IssueType::Task,
            title: "DE child under US epic".into(),
            description: String::new(),
            priority: Priority::Low,
            assignee_id: None,
            parent_key: Some(us_epic.issue.key.clone()),
            sprint_id: None,
            story_points: None,
            estimate_minutes: None,
            labels: vec![],
            components: vec![],
            due_date: None,
            custom_fields: BTreeMap::new(),
            initial_links: vec![],
        },
    )
    .expect("de child");
    let cross_link = IssueEngine::add_link(
        &db,
        &admin,
        &us_epic.issue.key,
        AddLinkRequest {
            target: LinkTarget::Issue {
                target_key: de_epic.issue.key.clone(),
                relation: IssueRelation::RelatesTo,
            },
        },
    )
    .expect("admin cross-company link");

    // US-only user cannot unlink a cross-company link from either side (forward or inverse).
    assert!(matches!(
        IssueEngine::remove_link(&db, &us_eng, &us_epic.issue.key, &cross_link.id),
        Err(ErpError::Unauthorized { .. })
    ));
    let inv_cross_link = IssueEngine::add_link(
        &db,
        &admin,
        &de_epic.issue.key,
        AddLinkRequest {
            target: LinkTarget::Issue {
                target_key: us_epic.issue.key.clone(),
                relation: IssueRelation::Blocks,
            },
        },
    )
    .expect("admin inverse cross-company link");
    assert!(matches!(
        IssueEngine::remove_link(&db, &us_eng, &us_epic.issue.key, &inv_cross_link.id),
        Err(ErpError::Unauthorized { .. })
    ));

    // US-only user cannot link a US issue to a DE issue.
    assert!(matches!(
        IssueEngine::add_link(
            &db,
            &us_eng,
            &us_epic.issue.key,
            AddLinkRequest {
                target: LinkTarget::Issue {
                    target_key: de_child.issue.key.clone(),
                    relation: IssueRelation::Blocks,
                },
            },
        ),
        Err(ErpError::Unauthorized { .. })
    ));

    // US-only user cannot parent a US issue under a DE issue.
    assert!(matches!(
        IssueEngine::create_issue(
            &db,
            &us_eng,
            CreateIssueRequest {
                project_key: "US".into(),
                issue_type: IssueType::Task,
                title: "Cross-company parent attempt".into(),
                description: String::new(),
                priority: Priority::Low,
                assignee_id: None,
                parent_key: Some(de_epic.issue.key.clone()),
                sprint_id: None,
                story_points: None,
                estimate_minutes: None,
                labels: vec![],
                components: vec![],
                due_date: None,
                custom_fields: BTreeMap::new(),
                initial_links: vec![],
            },
        ),
        Err(ErpError::Unauthorized { .. })
    ));

    // Reading the US epic as US-only user omits DE children and DE issue links.
    let us_view = IssueEngine::get_issue(&db, &us_eng, &us_epic.issue.key).expect("us view");
    assert!(us_view.children.is_empty());
    assert!(us_view.links.is_empty());

    // Admin still sees both the DE child and both cross-company links, and can unlink cleanly.
    let admin_view = IssueEngine::get_issue(&db, &admin, &us_epic.issue.key).expect("admin view");
    assert_eq!(admin_view.children.len(), 1);
    assert_eq!(admin_view.links.len(), 2);
    assert!(IssueEngine::remove_link(&db, &admin, &us_epic.issue.key, &inv_cross_link.id).expect("admin unlink"));
}

#[test]
fn ticket_search_finds_the_report_from_its_evidence_and_respects_company_scope() {
    use serde_json::{from_value, json};

    let db = TenantDb::open_in_memory().unwrap();
    let owner = human("admin", Role::Admin, &[]);
    let reader = human("nia", Role::Engineer, &["US01"]);
    for (project, company) in [("MOB", "US01"), ("WEB", "US01"), ("EU", "DE01")] {
        IssueEngine::create_project(
            &db,
            &owner,
            from_value(json!({
                "key": project, "name": project, "company": company, "workflow_preset": "software"
            })).unwrap(),
        ).unwrap();
        IssueEngine::create_issue(
            &db,
            &owner,
            from_value(json!({
                "project_key": project, "title": "Retry exports twice", "issue_type": "bug",
                "due_date": "2026-12-15", "description": "Northstar export report"
            })).unwrap(),
        ).unwrap();
    }
    for key in ["MOB-1", "EU-1"] {
        IssueEngine::add_comment(
            &db, &owner, key,
            AddCommentRequest { body: "Atlas saw a 5% increase".into(), internal_only: true },
        ).unwrap();
    }
    let file = IssueEngine::add_attachment(
        &db, &owner, "MOB-1",
        AddAttachmentRequest {
            filename: "trace_atlas.csv".into(),
            content_type: "text/csv".into(),
            content_base64: BASE64.encode(b"not searchable"),
        },
    ).unwrap();
    let reference = IssueEngine::add_link(
        &db, &owner, "MOB-1",
        AddLinkRequest {
            target: LinkTarget::DomainEntity {
                entity_kind: LinkedEntityKind::Url,
                entity_id: "https://logs.example.test/?case=955".into(),
                label: Some("iOS reproduction".into()),
            },
        },
    ).unwrap();
    for _ in 0..6 {
        IssueEngine::create_issue(
            &db, &owner,
            from_value(json!({ "project_key": "WEB", "title": "Follow up on MOB-1" })).unwrap(),
        ).unwrap();
    }
    let list = |filter: IssueFilter| IssueEngine::list_issues(&db, &reader, &filter).unwrap();
    let search = |text: &str| list(IssueFilter {
        text: Some(text.into()), limit: Some(1), ..Default::default()
    });
    let exact = search(" mob-1 ");
    assert_eq!(exact.total, 7);
    assert_eq!(exact.items[0].key, "MOB-1");
    assert_eq!(search("Northstar").total, 2);
    assert_eq!(search("Retry exports").total, 2);
    assert_eq!(search("EU-1").total, 0);
    assert_eq!(search("not searchable").total, 0);
    assert_eq!(search("traceXatlas").total, 0);
    for (text, source) in [
        ("ATLAS", "attachment"), ("5%", "comment"), ("trace_atlas", "attachment"),
        ("iOS reproduction", "link"), ("case=955", "link")
    ] {
        let page = search(text);
        assert_eq!(page.total, 1);
        assert_eq!(page.match_sources["MOB-1"], source);
    }
    assert_eq!(list(IssueFilter {
        project_key: Some("WEB".into()), text: Some("Atlas".into()), ..Default::default()
    }).total, 0);
    assert_eq!(list(IssueFilter {
        query: Some(r#"type = bug AND text ~ "Atlas" AND text ~ "iOS" ORDER BY key"#.into()),
        ..Default::default()
    }).total, 1);
    IssueEngine::delete_attachment(&db, &owner, "MOB-1", &file.id).unwrap();
    IssueEngine::remove_link(&db, &owner, "MOB-1", &reference.id).unwrap();
    assert_eq!(search("trace_atlas.csv").total, 0);
    assert_eq!(search("reproduction").total, 0);
    assert_eq!(search("Atlas").match_sources["MOB-1"], "comment");

    for (day, count) in [("2026-12-15", 0), ("2026-12-16", 1)] {
        let as_of = Some(day.parse().unwrap());
        let metrics = IssueEngine::project_metrics(&db, &reader, "MOB", as_of).unwrap();
        let overdue = list(IssueFilter {
            project_key: Some("MOB".into()), overdue_only: true, as_of,
            text: Some("Atlas".into()), ..Default::default()
        });
        assert_eq!(metrics.overdue_open, count);
        assert_eq!(overdue.total, count);
    }
}
