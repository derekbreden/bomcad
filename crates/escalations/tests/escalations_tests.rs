use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bomcad_erp_core::{Actor, CompanyCode, ErpError, Role};
use bomcad_escalations::{
    AddAttachmentRequest, AddCommentRequest, CreateEscalationRequest, EscalationContext,
    EscalationEngine, EscalationListFilter, MemberDirectoryEntry, ResolveEscalationRequest,
    UpdateEscalationRequest,
};
use bomcad_platform_db::TenantDb;
use chrono::{Duration, Utc};

fn member(id: &str, name: &str, email: &str, role: Role, active: bool) -> MemberDirectoryEntry {
    MemberDirectoryEntry {
        user_id: id.into(),
        display_name: name.into(),
        email: email.into(),
        roles: vec![role],
        is_active: active,
    }
}

#[test]
fn escalation_lifecycle_sla_comments_attachments_and_resolution() {
    let db = TenantDb::open_in_memory().expect("in-memory db");
    let files_dir = tempfile::tempdir().expect("tempdir");

    let members = vec![
        member("u-shari", "Shari Chen", "shari@acme.test", Role::SalesRep, true),
        member("u-kelly", "Kelly Park", "kelly@acme.test", Role::Engineer, true),
        member("u-old", "Former Staff", "old@acme.test", Role::Planner, false),
    ];
    let actor = Actor {
        id: "u-shari".into(),
        display_name: "Shari Chen".into(),
        roles: vec![Role::SalesRep],
        allowed_companies: vec![CompanyCode::new("US01")],
        allowed_plants: vec![],
    };
    let ctx = EscalationContext {
        actor: &actor,
        members: &members,
        file_url_prefix: "/api/tenants/acme/files",
    };

    // Inactive member cannot be assigned.
    assert!(matches!(
        EscalationEngine::create(
            &db,
            &ctx,
            CreateEscalationRequest {
                company: Some("US01".into()),
                department: "engineering".into(),
                title: "Pre-order DFM check".into(),
                summary: "Needs tolerance verification".into(),
                priority: Some("urgent".into()),
                sla_hours: None,
                sla_due_at: None,
                pre_order: true,
                entity_kind: None,
                entity_id: None,
                customer_id: None,
                customer_name: Some("Midwest Pump".into()),
                quote_id: Some("QT-101".into()),
                assignee_user_id: Some("u-old".into()),
                assignee_role: None,
            },
        ),
        Err(ErpError::Validation(_))
    ));

    // Create overdue pre-order escalation assigned to active engineer.
    let past_due = (Utc::now() - Duration::hours(2)).to_rfc3339();
    let created = EscalationEngine::create(
        &db,
        &ctx,
        CreateEscalationRequest {
            company: Some("US01".into()),
            department: "engineering".into(),
            title: "Pre-order DFM check for custom manifold".into(),
            summary: "Customer asks for 0.05mm flatness".into(),
            priority: Some("urgent".into()),
            sla_hours: Some(4),
            sla_due_at: Some(past_due),
            pre_order: true,
            entity_kind: None,
            entity_id: None,
            customer_id: None,
            customer_name: Some("Midwest Pump".into()),
            quote_id: Some("QT-101".into()),
            assignee_user_id: Some("kelly@acme.test".into()),
            assignee_role: None,
        },
    )
    .expect("create escalation");

    assert_eq!(created.id, "ESC-00001");
    assert!(created.pre_order);
    assert!(created.is_overdue);
    assert_eq!(created.assignee_user_id.as_deref(), Some("u-kelly"));
    assert_eq!(created.assignee_user_name.as_deref(), Some("Kelly Park"));
    assert_eq!(created.assignee_role.as_deref(), Some("engineer"));

    // Threaded comment + attachment upload.
    let c1 = EscalationEngine::add_comment(
        &db,
        &ctx,
        &created.id,
        AddCommentRequest {
            company: Some("US01".into()),
            body: "Attached customer STEP drawing for flatness check.".into(),
            parent_comment_id: None,
            internal_only: true,
        },
    )
    .expect("comment 1");
    let c2 = EscalationEngine::add_comment(
        &db,
        &ctx,
        &created.id,
        AddCommentRequest {
            company: Some("US01".into()),
            body: "Confirmed 0.05mm achievable with secondary grind.".into(),
            parent_comment_id: Some(c1.comment.id.clone()),
            internal_only: false,
        },
    )
    .expect("comment 2");
    assert_eq!(c2.escalation.comment_count, 2);

    let att = EscalationEngine::add_attachment(
        &db,
        &ctx,
        files_dir.path(),
        &created.id,
        AddAttachmentRequest {
            company: Some("US01".into()),
            file_id: None,
            filename: Some("manifold-rev-a.step".into()),
            mime_type: None,
            content_base64: Some(BASE64.encode(b"ISO-10303-21;")),
            label: Some("Customer STEP".into()),
        },
    )
    .expect("attachment");
    assert_eq!(att.attachment.mime_type, "model/step");
    assert!(att.attachment.download_url.starts_with("/api/tenants/acme/files/FILE-"));

    // Update status and list overdue/pre-order/mine counts.
    let updated = EscalationEngine::update(
        &db,
        &ctx,
        &created.id,
        UpdateEscalationRequest {
            status: Some("in_progress".into()),
            ..Default::default()
        },
    )
    .expect("update status");
    assert_eq!(updated.status, "in_progress");

    let list = EscalationEngine::list(
        &db,
        &ctx,
        &EscalationListFilter {
            company: Some("US01".into()),
            overdue_only: true,
            pre_order_only: true,
            mine: true,
            ..Default::default()
        },
    )
    .expect("list");
    assert_eq!(list.total, 1);
    assert_eq!(list.overdue_count, 1);
    assert_eq!(list.department_counts.engineering, 1);

    // Resolve clears overdue flag and records note.
    let resolved = EscalationEngine::resolve(
        &db,
        &ctx,
        &created.id,
        ResolveEscalationRequest {
            company: Some("US01".into()),
            resolution_note: "Approved quote with grinding op added.".into(),
            status: Some("resolved".into()),
        },
    )
    .expect("resolve");
    assert_eq!(resolved.status, "resolved");
    assert!(!resolved.is_overdue);
    assert_eq!(
        resolved.resolution_note.as_deref(),
        Some("Approved quote with grinding op added.")
    );
}
