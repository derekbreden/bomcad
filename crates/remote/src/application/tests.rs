use super::*;
use std::sync::Arc;

fn summary(scope: Value) -> ApplicationSummary {
    ApplicationSummary {
        device_id: "test-device".into(),
        connection_id: "test-session".into(),
        project: "open-project".into(),
        scope: serde_json::from_value(scope).unwrap(),
    }
}

#[test]
fn grant_enforces_non_admin_roles_and_live_project_lifetime() {
    let base = std::env::temp_dir().join(format!("bomcad-remote-grant-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let root = base.canonicalize().unwrap();

    // Empty choices on bare folder without creating any files.
    assert_eq!(
        application_choices(&root),
        json!({ "vaults": [], "companies": [], "plants": [] })
    );
    assert!(!root.join(".bomcad").exists());

    let alive = Arc::new(());
    // Admin role is rejected.
    assert!(
        Grant::new(
            summary(json!({ "operations": "admin" })),
            (&root, Arc::downgrade(&alive))
        )
        .is_err()
    );
    // Empty scope is rejected.
    assert!(Grant::new(summary(json!({})), (&root, Arc::downgrade(&alive))).is_err());

    // Valid engineer grant stays active while project handle lives, then expires on drop.
    let grant = Grant::new(
        summary(json!({ "operations": "engineer" })),
        (&root, Arc::downgrade(&alive)),
    )
    .unwrap();
    assert!(grant.active());
    assert_eq!(grant.access()["operations"], "engineer");

    drop(alive);
    assert!(!grant.active());

    let _ = fs::remove_dir_all(&base);
}
