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
                expected_version: 1,
                to_status: "closed".into(),
                resolution: Some(Resolution::Fixed),
                comment: None,
            },
        ),
        Err(ErpError::Validation(_))
    ));

    // Agent can move triage -> investigating -> verification.
    let v2 = IssueEngine::transition_issue(
        &db,
        &bot,
        "ENG-1",
        TransitionIssueRequest {
            expected_version: 1,
            to_status: "investigating".into(),
            resolution: None,
            comment: None,
        },
    )
    .expect("investigating");
    assert_eq!(v2.issue.version, 2);

    let v3 = IssueEngine::transition_issue(
        &db,
        &bot,
        "ENG-1",
        TransitionIssueRequest {
            expected_version: 2,
            to_status: "verification".into(),
            resolution: None,
            comment: None,
        },
    )
    .expect("verification");
    assert_eq!(v3.issue.version, 3);

    // Agent is blocked from human-only "Approve and Close" transition.
    assert!(matches!(
        IssueEngine::transition_issue(
            &db,
            &bot,
            "ENG-1",
            TransitionIssueRequest {
                expected_version: 3,
                to_status: "closed".into(),
                resolution: Some(Resolution::Fixed),
                comment: Some("Looks good".into()),
            },
        ),
        Err(ErpError::Unauthorized { .. })
    ));
    // Allowed transitions list for agent omits human-only transitions.
    assert!(!v3.allowed_transitions.iter().any(|t| t.to == "closed"));

    // Closing without required resolution fails validation.
    assert!(matches!(
        IssueEngine::transition_issue(
            &db,
            &kelly,
            "ENG-1",
            TransitionIssueRequest {
                expected_version: 3,
                to_status: "closed".into(),
                resolution: None,
                comment: None,
            },
        ),
        Err(ErpError::Validation(_))
    ));

    // Human engineer closes with resolution and comment.
    let closed = IssueEngine::transition_issue(
        &db,
        &kelly,
        "ENG-1",
        TransitionIssueRequest {
            expected_version: 3,
            to_status: "closed".into(),
            resolution: Some(Resolution::Fixed),
            comment: Some("Verified 1.5mm clearance on Rev C print".into()),
        },
    )
    .expect("human closes issue");
    assert_eq!(closed.issue.status, "closed");
    assert_eq!(closed.issue.status_category, StatusCategory::Done);
    assert_eq!(closed.issue.resolution, Some(Resolution::Fixed));
    assert!(closed.issue.resolved_at.is_some());
    assert_eq!(closed.comments.len(), 1);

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
            human_only: false,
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

    // Starting a second concurrent active sprint fails with conflict.
    assert!(matches!(
        IssueEngine::start_sprint(&db, &admin, "OPS", &s2.id),
        Err(ErpError::ConcurrencyConflict { .. })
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
            sprint_id: Some(s1.id.clone()),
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
            sprint_id: Some(s1.id.clone()),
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
            expected_version: 1,
            to_status: "in_progress".into(),
            resolution: None,
            comment: None,
        },
    )
    .expect("start OPS-2");
    IssueEngine::transition_issue(
        &db,
        &admin,
        "OPS-2",
        TransitionIssueRequest {
            expected_version: 2,
            to_status: "done".into(),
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

    let metrics = IssueEngine::project_metrics(&db, &admin, "OPS").expect("metrics");
    assert_eq!(metrics.total_issues, 3);
    assert_eq!(metrics.done_issues, 1);
    assert_eq!(metrics.open_issues, 2);
    assert_eq!(metrics.overdue_open, 1);
    assert_eq!(metrics.sprint_velocity.len(), 1);
    assert_eq!(metrics.sprint_velocity[0].completed_points, 3);

    // Clean link & attachment deletion.
    assert!(IssueEngine::remove_link(&db, &admin, "OPS-3", &link.id).expect("unlink"));
    assert!(IssueEngine::delete_attachment(&db, &admin, "OPS-3", &att_meta.id).expect("del att"));
}
