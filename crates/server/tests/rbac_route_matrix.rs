//! Exhaustive Wave 1 RBAC route matrix, capability-parity, pre-auth mutation guard,
//! and OMDU expedite-honesty integration suite.
//!
//! Proves across EVERY role in [`bomcad_erp_core::Role::ALL`] (11 roles) + scoped Agent tokens:
//! 1. `GET /api/v2/auth/me` capability flags match [`bomcad_erp_core::capabilities_for_actor`] 1:1.
//! 2. Exhaustive Role × Endpoint authorization matrix across Engineering, Planning/MM02,
//!    Procurement, Goods Receipt & Shipping (`PostStock` decoupled from `ManageQuality`),
//!    Quality NCR/MRB/CAPA (`ManageQuality` decoupled from `PostStock`), Sales CRUD +
//!    archive/restore + sequences + `books.invoices.create`, Sensitive Finance Exports
//!    (`ExportFinancials`), and Tenant Backup download.
//! 3. Zero pre-auth `EventStore` mutations: every denied PO/SO action leaves
//!    `EventStore::latest_seq()` strictly unchanged.
//! 4. OMDU Expedite honesty: updates `required_date`, sets `vendor_ack_status = "expedite_requested"`,
//!    appends a `PoExpediteNoteRecord` (`confirmed_date: None`), and NEVER overwrites
//!    `vendor_confirmed_date`.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use bomcad_auth::{AuthMode, SESSION_COOKIE_NAME};
use bomcad_erp_core::{
    AccountCode, AccountType, Actor, CapabilityMap, CompanyCode, Currency, CustomerId, EventStore,
    PartId, PlantId, Revision, Role, Unit, VendorId, accounts, capabilities_for_actor,
};
use bomcad_master::{
    BomLineRecord, BomRecord, CustomerRecord, Form1099Type, ItemKind, ItemRecord,
    PlantMrpSettings, PlantRecord, PoLineRecord, PostalAddress, PurchaseOrderRecord,
    PurchaseOrderStatus, PurchaseRequisitionRecord, PurchaseRequisitionStatus, QuoteEstimateRecord,
    QuoteMode, QuoteStatus, RoutingOpRecord, RoutingRecord, SalesOrderLineRecord, SalesOrderRecord,
    SalesOrderStatus, UpsertAccountInput, VendorRecord, WorkCenterRecord,
};
use bomcad_server::{V2State, v2_router};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tower::ServiceExt;

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

fn date(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn role_slug(role: Role) -> &'static str {
    match role {
        Role::Admin => "admin",
        Role::Engineer => "engineer",
        Role::Buyer => "buyer",
        Role::Planner => "planner",
        Role::WarehouseOperator => "warehouse_operator",
        Role::ShopFloorOperator => "shop_floor_operator",
        Role::SalesRep => "sales_rep",
        Role::Accountant => "accountant",
        Role::QualityInspector => "quality_inspector",
        Role::Auditor => "auditor",
        Role::Agent => "agent",
    }
}

fn sample_address() -> PostalAddress {
    PostalAddress {
        street: "100 Industrial Pkwy".into(),
        street2: None,
        city: "Columbus".into(),
        state: "OH".into(),
        postal_code: "43215".into(),
        country_iso2: "US".into(),
    }
}

#[derive(Clone)]
struct RoleCreds {
    header_name: &'static str,
    header_value: String,
    actor: Actor,
    is_agent: bool,
}

struct RbacFixture {
    state: Arc<V2State>,
    app: Router,
    tenant: String,
    company: String,
    plant: String,
    creds_by_role: BTreeMap<Role, RoleCreds>,
    agent_session_creds: RoleCreds,
}

impl RbacFixture {
    async fn open(tenant: &str, company: &str) -> Self {
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480)
                .expect("open V2State in MultiUser mode"),
        );
        let app = v2_router(Arc::clone(&state));
        let plant = format!("{company}-01");

        // 1. Register Admin and create the tenant.
        let admin_email = format!("admin@{tenant}.example");
        let admin_pass = "AdminPass!2026";
        let admin_user = state
            .auth
            .register_user(&admin_email, "Ada Admin", admin_pass)
            .expect("register admin");
        let admin_sess = state
            .auth
            .authenticate_password(&admin_email, admin_pass)
            .expect("login admin");
        let admin_cookie = format!("{SESSION_COOKIE_NAME}={}", admin_sess.raw_token);

        let (st_t, _, t_body) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &[("Cookie", &admin_cookie)],
            Some(&json!({
                "slug": tenant,
                "legal_name": "RBAC Matrix Manufacturing LLC",
                "company_code": company,
                "business_profile": "enterprise_mfg",
                "currency": "USD"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "create tenant failed: {t_body}");

        let mut creds_by_role = BTreeMap::new();
        creds_by_role.insert(
            Role::Admin,
            RoleCreds {
                header_name: "Cookie",
                header_value: admin_cookie.clone(),
                actor: Actor {
                    id: admin_user.user_id.clone(),
                    display_name: admin_user.display_name.clone(),
                    roles: vec![Role::Admin],
                    allowed_companies: vec![],
                    allowed_plants: vec![],
                },
                is_agent: false,
            },
        );

        // 2. Register and grant membership for every remaining human role in Role::ALL.
        for &role in Role::ALL {
            if matches!(role, Role::Admin | Role::Agent) {
                continue;
            }
            let slug = role_slug(role);
            let email = format!("{slug}@{tenant}.example");
            let display = format!("Test {role:?}");
            let pass = format!("Pass!2026-{slug}");
            let user = state
                .auth
                .register_user(&email, &display, &pass)
                .expect("register role user");
            state
                .auth
                .grant_membership(&user.user_id, tenant, vec![role], vec![], vec![])
                .expect("grant role membership");
            let sess = state
                .auth
                .authenticate_password(&email, &pass)
                .expect("login role user");
            creds_by_role.insert(
                role,
                RoleCreds {
                    header_name: "Cookie",
                    header_value: format!("{SESSION_COOKIE_NAME}={}", sess.raw_token),
                    actor: Actor {
                        id: user.user_id,
                        display_name: user.display_name,
                        roles: vec![role],
                        allowed_companies: vec![],
                        allowed_plants: vec![],
                    },
                    is_agent: false,
                },
            );
        }

        // 3. Mint a real scoped Agent bearer token (`bca_...`) for Role::Agent.
        let minted_agent = state
            .auth
            .mint_agent_token(
                &admin_user.user_id,
                tenant,
                "rbac-matrix-agent",
                vec![],
                vec![],
                None,
            )
            .expect("mint agent token");
        creds_by_role.insert(
            Role::Agent,
            RoleCreds {
                header_name: "Authorization",
                header_value: format!("Bearer {}", minted_agent.raw_token),
                actor: Actor {
                    id: admin_user.user_id.clone(),
                    display_name: admin_user.display_name.clone(),
                    roles: vec![Role::Agent],
                    allowed_companies: vec![],
                    allowed_plants: vec![],
                },
                is_agent: true,
            },
        );

        // Also register a session-backed user whose tenant role is exclusively `Role::Agent`
        // so capability parity checks both agent bearer tokens and `Role::Agent` memberships.
        let ag_email = format!("agent-user@{tenant}.example");
        let ag_pass = "AgentPass!2026";
        let ag_user = state
            .auth
            .register_user(&ag_email, "Agent Member", ag_pass)
            .expect("register agent member");
        state
            .auth
            .grant_membership(&ag_user.user_id, tenant, vec![Role::Agent], vec![], vec![])
            .expect("grant agent membership");
        let ag_sess = state
            .auth
            .authenticate_password(&ag_email, ag_pass)
            .expect("login agent member");
        let agent_session_creds = RoleCreds {
            header_name: "Cookie",
            header_value: format!("{SESSION_COOKIE_NAME}={}", ag_sess.raw_token),
            actor: Actor {
                id: ag_user.user_id,
                display_name: ag_user.display_name,
                roles: vec![Role::Agent],
                allowed_companies: vec![],
                allowed_plants: vec![],
            },
            is_agent: false,
        };

        // Ensure canonical plant exists in MasterStore.
        let pl = PlantRecord {
            plant_id: PlantId::new(&plant),
            company: CompanyCode::new(company),
            name: "Main Factory".into(),
            address: sample_address(),
            country_iso2: "US".into(),
            timezone: "America/New_York".into(),
            calendar_code: "US-5DAY".into(),
        };
        let (st_pl, _, pl_body) = send_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/{tenant}/master/plants"),
            &[("Cookie", &admin_cookie)],
            Some(&serde_json::to_value(&pl).expect("serialize plant")),
        )
        .await;
        assert!(
            st_pl == StatusCode::CREATED || st_pl == StatusCode::CONFLICT,
            "seed plant failed ({st_pl}): {pl_body}"
        );

        Self {
            state,
            app,
            tenant: tenant.to_string(),
            company: company.to_string(),
            plant,
            creds_by_role,
            agent_session_creds,
        }
    }

    fn creds(&self, role: Role) -> &RoleCreds {
        self.creds_by_role
            .get(&role)
            .unwrap_or_else(|| panic!("missing fixture credentials for role {role:?}"))
    }

    fn latest_seq(&self) -> u64 {
        let db = self
            .state
            .open_tenant_for_master(&self.tenant)
            .expect("open tenant db");
        db.latest_seq().expect("EventStore::latest_seq")
    }

    async fn call_raw(
        &self,
        role: Role,
        method: Method,
        uri: &str,
        body: Option<&Value>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let c = self.creds(role);
        send_req(
            &self.app,
            method,
            uri,
            &[(c.header_name, c.header_value.as_str())],
            body,
        )
        .await
    }

    async fn call_json(
        &self,
        role: Role,
        method: Method,
        uri: &str,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let c = self.creds(role);
        let (st, _, val) = send_json(
            &self.app,
            method,
            uri,
            &[(c.header_name, c.header_value.as_str())],
            body,
        )
        .await;
        (st, val)
    }

    async fn call_json_creds(
        &self,
        creds: &RoleCreds,
        method: Method,
        uri: &str,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let (st, _, val) = send_json(
            &self.app,
            method,
            uri,
            &[(creds.header_name, creds.header_value.as_str())],
            body,
        )
        .await;
        (st, val)
    }
}

async fn send_req(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req_body = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(v).expect("serialize JSON request"))
        }
        None => Body::empty(),
    };
    let req = builder.body(req_body).expect("build request");
    let resp = app.clone().oneshot(req).await.expect("oneshot router");
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("read response body")
        .to_vec();
    (status, resp_headers, bytes)
}

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (StatusCode, HeaderMap, Value) {
    let (status, resp_headers, bytes) = send_req(app, method, uri, headers, body).await;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "expected JSON response for {uri} (status {status}), got parse error {e}: {}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, resp_headers, parsed)
}

/// Extracts every `CapabilityMap` emitted for `tenant` from `GET /api/v2/auth/me` `data`
/// (supporting per-tenant `capabilities[tenant]`, `capabilities_by_tenant[tenant]`, flat
/// single-tenant `capabilities`, and `memberships[i].capabilities`), asserting at least one
/// canonical capability map is emitted and that every emitted copy matches `expected` 1:1.
fn assert_auth_me_capabilities_match(
    data: &Value,
    tenant: &str,
    expected: &CapabilityMap,
    label: &str,
) {
    let mut checked = 0usize;

    if let Some(caps_val) = data.get("capabilities") {
        if caps_val.get("is_admin").is_some() {
            let parsed: CapabilityMap = serde_json::from_value(caps_val.clone()).unwrap_or_else(
                |e| panic!("[{label}] failed deserializing data.capabilities: {e}: {caps_val}"),
            );
            assert_eq!(
                &parsed, expected,
                "[{label}] data.capabilities diverged from capabilities_for_actor"
            );
            checked += 1;
        } else if let Some(per_tenant) = caps_val.get(tenant) {
            let parsed: CapabilityMap =
                serde_json::from_value(per_tenant.clone()).unwrap_or_else(|e| {
                    panic!(
                        "[{label}] failed deserializing data.capabilities[{tenant}]: {e}: {per_tenant}"
                    )
                });
            assert_eq!(
                &parsed, expected,
                "[{label}] data.capabilities[{tenant}] diverged from capabilities_for_actor"
            );
            checked += 1;
        }
    }

    if let Some(per_tenant) = data
        .get("capabilities_by_tenant")
        .and_then(|m| m.get(tenant))
    {
        let parsed: CapabilityMap =
            serde_json::from_value(per_tenant.clone()).unwrap_or_else(|e| {
                panic!(
                    "[{label}] failed deserializing data.capabilities_by_tenant[{tenant}]: {e}: {per_tenant}"
                )
            });
        assert_eq!(
            &parsed, expected,
            "[{label}] data.capabilities_by_tenant[{tenant}] diverged from capabilities_for_actor"
        );
        checked += 1;
    }

    if let Some(memberships) = data.get("memberships").and_then(Value::as_array) {
        for m in memberships {
            if m.get("tenant_slug").and_then(Value::as_str) == Some(tenant)
                && let Some(m_caps) = m.get("capabilities")
            {
                let parsed: CapabilityMap =
                    serde_json::from_value(m_caps.clone()).unwrap_or_else(|e| {
                        panic!(
                            "[{label}] failed deserializing memberships[].capabilities: {e}: {m_caps}"
                        )
                    });
                assert_eq!(
                    &parsed, expected,
                    "[{label}] memberships[].capabilities diverged from capabilities_for_actor"
                );
                checked += 1;
            }
        }
    }

    assert!(
        checked > 0,
        "[{label}] GET /api/v2/auth/me emitted no CapabilityMap for tenant '{tenant}': {data}"
    );
}

fn make_item(company: &str, id: &str, kind: ItemKind, unit_cost: &str) -> ItemRecord {
    let inv_acct = match kind {
        ItemKind::Manufactured => accounts::INVENTORY_FG,
        _ => accounts::INVENTORY_RAW,
    };
    ItemRecord {
        id: PartId::new(id),
        company: CompanyCode::new(company),
        sku: id.to_string(),
        name: format!("Part {id}"),
        description: format!("Matrix test part {id}"),
        kind,
        base_unit: Unit::Ea,
        uom_conversions: vec![],
        standard_unit_cost_6dp: dec(unit_cost),
        default_sell_price: dec("60.00"),
        revenue_account: Some(AccountCode::new(accounts::PRODUCT_REVENUE)),
        cogs_account: Some(AccountCode::new(accounts::COGS)),
        inventory_account: Some(AccountCode::new(inv_acct)),
        service_tax_category: None,
        cad_part_id: None,
        cad_file: None,
        cad_digest: None,
        min_remaining_shelf_life_days: None,
        total_shelf_life_days: None,
        valuation_method: None,
        plant_mrp: BTreeMap::new(),
        revision: Some(Revision::new("A")),
        material_status: None,
        purchasing_group: None,
        procurement_type: None,
    }
}

fn make_customer(company: &str, id: &str, with_credit_limit: Option<Decimal>) -> CustomerRecord {
    CustomerRecord {
        id: CustomerId::new(id),
        company: CompanyCode::new(company),
        code: id.to_string(),
        name: format!("Customer {id}"),
        email: Some(format!("{}@cust.example", id.to_ascii_lowercase())),
        phone: None,
        sms_opt_in: false,
        billing_address: Some(sample_address()),
        shipping_address: Some(sample_address()),
        payment_terms_days: 30,
        credit_limit: with_credit_limit,
        tax_exempt: false,
        exemption_cert_no: None,
        saved_payment_ref: None,
        properties: vec![],
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts: Vec::new(),
        customer_tier: None,
        price_list_id: None,
    }
}

fn make_po(
    company: &str,
    plant: &str,
    id: &str,
    status: PurchaseOrderStatus,
    item_id: &str,
    qty: &str,
    expected_date: Option<NaiveDate>,
    vendor_confirmed_date: Option<NaiveDate>,
) -> PurchaseOrderRecord {
    PurchaseOrderRecord {
        id: id.to_string(),
        company: CompanyCode::new(company),
        plant_id: PlantId::new(plant),
        vendor_id: VendorId::new("VEND-01"),
        order_date: date(2026, 6, 1),
        expected_date,
        currency: Currency::USD,
        is_subcontract: false,
        parent_wo_id: None,
        status,
        lines: vec![PoLineRecord {
            line_no: 10,
            item_id: PartId::new(item_id),
            description: format!("Stock {item_id}"),
            unit_cost: dec("10.00"),
            unit: Unit::Ea,
            qty_ordered: dec(qty),
            qty_received: Decimal::ZERO,
            require_mtr_cert: false,
            item_category: "stock".to_string(),
            expense_account: None,
            cost_center: None,
            vendor_promise_date: expected_date,
            work_order_id: None,
            wbs_id: None,
            required_date: None,
            vendor_confirmed_date,
        }],
        landed_cost_charges: Vec::new(),
        required_date: None,
        vendor_confirmed_date,
        vendor_ack_status: None,
        carrier: None,
        tracking_number: None,
        expedite_notes: Vec::new(),
    }
}

// ============================================================================
// Test 1: Capability parity across ALL 11 roles in Role::ALL + Agent token
// ============================================================================

#[tokio::test]
async fn capabilities_parity_across_all_roles() {
    let fx = RbacFixture::open("rbac-caps", "RC01").await;

    for &role in Role::ALL {
        let creds = fx.creds(role);
        let (st, body) = fx
            .call_json_creds(creds, Method::GET, "/api/v2/auth/me", None)
            .await;
        assert_eq!(st, StatusCode::OK, "auth/me failed for {role:?}: {body}");
        assert_eq!(body["ok"], true, "auth/me envelope for {role:?}: {body}");

        let expected = capabilities_for_actor(&creds.actor, creds.is_agent);
        assert_auth_me_capabilities_match(
            &body["data"],
            &fx.tenant,
            &expected,
            &format!("{role:?} (is_agent={})", creds.is_agent),
        );
    }

    // Also verify session-authenticated Role::Agent membership matches capabilities_for_actor.
    let (st_ag, ag_body) = fx
        .call_json_creds(&fx.agent_session_creds, Method::GET, "/api/v2/auth/me", None)
        .await;
    assert_eq!(st_ag, StatusCode::OK, "auth/me failed for Agent session: {ag_body}");
    let expected_ag = capabilities_for_actor(
        &fx.agent_session_creds.actor,
        fx.agent_session_creds.is_agent,
    );
    assert_auth_me_capabilities_match(
        &ag_body["data"],
        &fx.tenant,
        &expected_ag,
        "Role::Agent session",
    );
}

// ============================================================================
// Test 2: Exhaustive Role × Endpoint authorization matrix + zero pre-auth writes
// ============================================================================

#[tokio::test]
async fn exhaustive_role_x_endpoint_matrix() {
    let fx = RbacFixture::open("rbac-matrix", "RB01").await;
    let t = &fx.tenant;
    let co = &fx.company;
    let pl = &fx.plant;

    // ------------------------------------------------------------------------
    // Seed baseline tenant data as Admin
    // ------------------------------------------------------------------------
    let wc = WorkCenterRecord {
        id: "WC-CNC-01".into(),
        company: CompanyCode::new(co),
        plant_id: PlantId::new(pl),
        code: "CNC-01".into(),
        name: "Haas VF-4".into(),
        daily_capacity_minutes: 960,
        shifts_per_day: 2,
        machine_count: 1,
        labor_rate_per_hr: dec("40.00"),
        machine_overhead_rate_per_hr: dec("85.00"),
        setup_rate_per_hr: None,
        alternate_wc_id: None,
        equipment_ids: vec![],
    };
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/work-centers"),
            Some(&serde_json::to_value(&wc).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed WC: {r}");

    let vend = VendorRecord {
        id: VendorId::new("VEND-01"),
        company: CompanyCode::new(co),
        code: "V-01".into(),
        name: "Midwest Metals".into(),
        email: Some("orders@midwest.example".into()),
        phone: None,
        address: Some(sample_address()),
        currency: Currency::USD,
        payment_terms_days: 30,
        tax_id_tin: Some("31-0000001".into()),
        legal_entity_type: Some("LLC".into()),
        track_1099: true,
        form_1099_type: Form1099Type::Nec,
        default_expense_account: None,
        is_subcontractor: false,
        intercompany_partner: None,
    };
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/vendors"),
            Some(&serde_json::to_value(&vend).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed vendor: {r}");

    let cust_base = make_customer(co, "CUST-01", Some(dec("500000.00")));
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/customers"),
            Some(&serde_json::to_value(&cust_base).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed customer: {r}");

    let raw_item = make_item(co, "PART-RAW", ItemKind::Purchased, "10.000000");
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/items"),
            Some(&serde_json::to_value(&raw_item).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed PART-RAW: {r}");

    let fg_item = make_item(co, "PART-FG", ItemKind::Manufactured, "25.000000");
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/items"),
            Some(&serde_json::to_value(&fg_item).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed PART-FG: {r}");

    // Seed unrestricted FG stock (500 EA) for shipment testing.
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/ledger/movements"),
            Some(&json!({
                "movement_type": "101",
                "company": co,
                "plant": pl,
                "storage_location": "MAIN",
                "part_id": "PART-FG",
                "qty": "500",
                "unit": "ea",
                "unit_cost": "25.00",
                "posting_date": "2026-06-01"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed stock PART-FG: {r}");

    // ------------------------------------------------------------------------
    // 1. Engineering Master: Item create, BOM create, Routing create, WorkCenter edit
    // ------------------------------------------------------------------------
    for &role in Role::ALL {
        let slug = role_slug(role);
        let item_id = format!("ITEM-ENG-{slug}");
        let item = make_item(co, &item_id, ItemKind::Manufactured, "15.000000");
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/master/items"),
                Some(&serde_json::to_value(&item).unwrap()),
            )
            .await;
        if matches!(role, Role::Admin | Role::Engineer) {
            assert_eq!(st, StatusCode::CREATED, "POST /master/items {role:?}: {r}");
        } else {
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "POST /master/items must forbid {role:?}: {r}"
            );
        }

        let bom = BomRecord {
            id: format!("BOM-{slug}"),
            company: CompanyCode::new(co),
            plant_id: PlantId::new(pl),
            parent_item_id: PartId::new("PART-FG"),
            revision: Revision::new("A"),
            alt_bom: format!("A{}", slug.len()),
            valid_from: Some(date(2026, 1, 1)),
            valid_to: None,
            base_qty: dec("1"),
            lines: vec![BomLineRecord {
                component_item_id: PartId::new("PART-RAW"),
                qty_per: dec("2"),
                unit: Unit::Ea,
                component_scrap_pct: Decimal::ZERO,
                is_phantom: false,
                operation_seq: Some(10),
                is_optional: false,
                effective_from: None,
                effective_to: None,
                alt_group: None,
                usage_probability_pct: None,
                is_co_product: false,
                is_by_product: false,
            }],
        };
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/master/boms"),
                Some(&serde_json::to_value(&bom).unwrap()),
            )
            .await;
        if matches!(role, Role::Admin | Role::Engineer) {
            assert_eq!(st, StatusCode::CREATED, "POST /master/boms {role:?}: {r}");
        } else {
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "POST /master/boms must forbid {role:?}: {r}"
            );
        }

        let rtg = RoutingRecord {
            id: format!("RTG-{slug}"),
            company: CompanyCode::new(co),
            plant_id: PlantId::new(pl),
            item_id: PartId::new("PART-FG"),
            revision: Revision::new("A"),
            ops: vec![RoutingOpRecord {
                op_seq: 10,
                name: "CNC Mill".into(),
                work_center_id: "WC-CNC-01".into(),
                setup_minutes: dec("30"),
                run_minutes_per_unit: dec("10"),
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None,
                outside_per_unit_charge: None,
                inspection_plan_id: None,
            }],
        };
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/master/routings"),
                Some(&serde_json::to_value(&rtg).unwrap()),
            )
            .await;
        if matches!(role, Role::Admin | Role::Engineer) {
            assert_eq!(st, StatusCode::CREATED, "POST /master/routings {role:?}: {r}");
        } else {
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "POST /master/routings must forbid {role:?}: {r}"
            );
        }
    }

    // Work Center edit: Admin, Engineer, Planner allow; all other roles 403.
    let mut wc_ver = 1u64;
    for &role in Role::ALL {
        let mut wc_edit = wc.clone();
        wc_edit.name = format!("Haas VF-4 ({role:?})");
        let (st, r) = fx
            .call_json(
                role,
                Method::PUT,
                &format!("/api/v2/tenants/{t}/master/work-centers/WC-CNC-01"),
                Some(&json!({
                    "expected_version": wc_ver,
                    "data": wc_edit,
                })),
            )
            .await;
        if matches!(role, Role::Admin | Role::Engineer | Role::Planner) {
            assert_eq!(st, StatusCode::OK, "PUT /master/work-centers {role:?}: {r}");
            wc_ver = r["data"]["version"].as_u64().expect("wc version");
        } else {
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "PUT /master/work-centers must forbid {role:?}: {r}"
            );
        }
    }

    // ------------------------------------------------------------------------
    // 2. Planning MM02 Item edit, Non-Stock PR, Work Order create, Draft PO
    // ------------------------------------------------------------------------
    let mut fg_ver = 1u64;
    for &role in Role::ALL {
        let mut edited = fg_item.clone();
        let mut pm = PlantMrpSettings::default();
        pm.safety_stock = dec("25");
        pm.lead_time_days = 7;
        pm.mrp_controller = format!("M{}", role_slug(role));
        edited.plant_mrp.insert(pl.clone(), pm);
        let (st, r) = fx
            .call_json(
                role,
                Method::PUT,
                &format!("/api/v2/tenants/{t}/master/items/PART-FG"),
                Some(&json!({
                    "expected_version": fg_ver,
                    "data": edited,
                })),
            )
            .await;
        if matches!(role, Role::Admin | Role::Engineer | Role::Planner) {
            assert_eq!(st, StatusCode::OK, "PUT /master/items (MM02) {role:?}: {r}");
            fg_ver = r["data"]["version"].as_u64().expect("item version");
        } else {
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "PUT /master/items (MM02) must forbid {role:?}: {r}"
            );
        }
    }

    // Non-Stock Purchase Requisition (`POST /master/requisitions`):
    // Admin, Planner, Buyer, Engineer allow; WarehouseOperator, ShopFloorOperator, SalesRep,
    // Accountant, QualityInspector, Auditor, Agent -> 403.
    for &role in Role::ALL {
        let slug = role_slug(role);
        let pr = PurchaseRequisitionRecord {
            id: format!("PR-NS-{slug}"),
            company: CompanyCode::new(co),
            plant_id: PlantId::new(pl),
            item_id: PartId::new("NON-STOCK"),
            qty: dec("5"),
            unit: Unit::Ea,
            needed_date: date(2026, 6, 20),
            source_planned_order_id: None,
            preferred_vendor_id: Some(VendorId::new("VEND-01")),
            buyer: None,
            status: PurchaseRequisitionStatus::Open,
            converted_po_id: None,
            item_category: "non_stock".to_string(),
            description: Some("Carbide Endmill Pack".to_string()),
            expense_account: Some("5200".to_string()),
            cost_center: Some("CC-MACH".to_string()),
            work_order_id: None,
            estimated_unit_cost: Some(dec("45.00")),
            currency: Some(Currency::USD.to_string()),
        };
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/master/requisitions"),
                Some(&serde_json::to_value(&pr).unwrap()),
            )
            .await;
        if matches!(
            role,
            Role::Admin | Role::Planner | Role::Buyer | Role::Engineer
        ) {
            assert_eq!(
                st,
                StatusCode::CREATED,
                "POST /master/requisitions {role:?}: {r}"
            );
        } else {
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "POST /master/requisitions must forbid {role:?}: {r}"
            );
        }
    }

    // Work Order create (`POST /ops/work-orders`):
    // Admin, Planner, ShopFloorOperator allow; SalesRep, QualityInspector, Accountant, Auditor, Agent, etc. -> 403.
    for &role in Role::ALL {
        let slug = role_slug(role);
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/ops/work-orders"),
                Some(&json!({
                    "id": format!("WO-MTX-{slug}"),
                    "company": co,
                    "plant_id": pl,
                    "item_id": "PART-FG",
                    "qty_ordered": "5",
                    "start_date": "2026-06-05",
                    "due_date": "2026-06-15",
                    "auto_release": true
                })),
            )
            .await;
        if matches!(role, Role::Admin | Role::Planner | Role::ShopFloorOperator) {
            assert_eq!(st, StatusCode::CREATED, "POST /ops/work-orders {role:?}: {r}");
        } else {
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "POST /ops/work-orders must forbid {role:?}: {r}"
            );
        }
    }

    // Draft PO via `POST /procure/purchase-orders` (`status: "draft"`):
    // Admin, Planner, Buyer allow; all other 8 roles -> 403.
    for &role in Role::ALL {
        let slug = role_slug(role);
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/procure/purchase-orders"),
                Some(&json!({
                    "id": format!("PO-DFT-{slug}"),
                    "company": co,
                    "plant_id": pl,
                    "vendor_id": "VEND-01",
                    "status": "draft",
                    "lines": [{
                        "line_no": 10,
                        "item_id": "PART-RAW",
                        "description": "Raw Stock",
                        "unit_cost": "10.00",
                        "unit": "ea",
                        "qty_ordered": "20"
                    }]
                })),
            )
            .await;
        if matches!(role, Role::Admin | Role::Planner | Role::Buyer) {
            assert_eq!(
                st,
                StatusCode::CREATED,
                "POST /procure/purchase-orders (draft) {role:?}: {r}"
            );
        } else {
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "POST /procure/purchase-orders (draft) must forbid {role:?}: {r}"
            );
        }
    }

    // Planner creating an ISSUED PO via `/master/purchase-orders` -> 403, while Draft -> 201!
    let planner_issued_po = make_po(
        co,
        pl,
        "PO-PLN-ISSUED",
        PurchaseOrderStatus::Issued,
        "PART-RAW",
        "10",
        Some(date(2026, 6, 20)),
        None,
    );
    let (st_pi, r_pi) = fx
        .call_json(
            Role::Planner,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/purchase-orders"),
            Some(&serde_json::to_value(&planner_issued_po).unwrap()),
        )
        .await;
    assert_eq!(
        st_pi,
        StatusCode::FORBIDDEN,
        "Planner must NOT create Issued PO via /master/purchase-orders: {r_pi}"
    );
    let planner_draft_po = make_po(
        co,
        pl,
        "PO-PLN-DRAFT",
        PurchaseOrderStatus::Draft,
        "PART-RAW",
        "10",
        Some(date(2026, 6, 20)),
        None,
    );
    let (st_pd, r_pd) = fx
        .call_json(
            Role::Planner,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/purchase-orders"),
            Some(&serde_json::to_value(&planner_draft_po).unwrap()),
        )
        .await;
    assert_eq!(
        st_pd,
        StatusCode::CREATED,
        "Planner MUST be able to create Draft PO via /master/purchase-orders: {r_pd}"
    );

    // ------------------------------------------------------------------------
    // 3. PO Issue / Expedite / Reschedule / Cancel + ZERO pre-auth EventStore writes!
    // ------------------------------------------------------------------------
    // Seed MasterStore-only POs (ZERO EventStore events yet!) so any pre-auth backfill bug
    // immediately increments `EventStore::latest_seq()` and fails this test.
    for (po_id, status) in [
        ("PO-GUARD-DRAFT", PurchaseOrderStatus::Draft),
        ("PO-GUARD-ISSUED", PurchaseOrderStatus::Issued),
        ("PO-ISSUE-BUYER", PurchaseOrderStatus::Draft),
        ("PO-ISSUE-ADMIN", PurchaseOrderStatus::Draft),
        ("PO-CANCEL-BUYER", PurchaseOrderStatus::Issued),
        ("PO-CANCEL-ADMIN", PurchaseOrderStatus::Issued),
    ] {
        let rec = make_po(
            co,
            pl,
            po_id,
            status,
            "PART-RAW",
            "50",
            Some(date(2026, 6, 25)),
            None,
        );
        let (st, r) = fx
            .call_json(
                Role::Admin,
                Method::POST,
                &format!("/api/v2/tenants/{t}/master/purchase-orders"),
                Some(&serde_json::to_value(&rec).unwrap()),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "seed {po_id}: {r}");
    }

    // Verify EVERY denied role gets 403 AND EventStore::latest_seq() is UNCHANGED!
    for &role in Role::ALL {
        if !matches!(role, Role::Admin | Role::Buyer) {
            let seq_before = fx.latest_seq();
            let (st, r) = fx
                .call_json(
                    role,
                    Method::POST,
                    &format!("/api/v2/tenants/{t}/procure/purchase-orders/PO-GUARD-DRAFT/issue"),
                    Some(&json!({ "company": co })),
                )
                .await;
            assert_eq!(st, StatusCode::FORBIDDEN, "PO issue must forbid {role:?}: {r}");
            assert_eq!(
                fx.latest_seq(),
                seq_before,
                "PRE-AUTH MUTATION BUG on PO issue for {role:?}!"
            );

            let seq_before = fx.latest_seq();
            let (st, r) = fx
                .call_json(
                    role,
                    Method::POST,
                    &format!("/api/v2/tenants/{t}/procure/purchase-orders/PO-GUARD-ISSUED/cancel"),
                    Some(&json!({ "company": co, "reason": "Unauthorized cancel" })),
                )
                .await;
            assert_eq!(st, StatusCode::FORBIDDEN, "PO cancel must forbid {role:?}: {r}");
            assert_eq!(
                fx.latest_seq(),
                seq_before,
                "PRE-AUTH MUTATION BUG on PO cancel for {role:?}!"
            );
        }

        if !matches!(role, Role::Admin | Role::Buyer | Role::Planner) {
            let seq_before = fx.latest_seq();
            let (st, r) = fx
                .call_json(
                    role,
                    Method::POST,
                    &format!("/api/v2/tenants/{t}/procure/purchase-orders/PO-GUARD-ISSUED/expedite"),
                    Some(&json!({
                        "company": co,
                        "required_date": "2026-06-18",
                        "vendor_ack_status": "expedite_requested",
                        "note": "Unauthorized expedite"
                    })),
                )
                .await;
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "PO expedite must forbid {role:?}: {r}"
            );
            assert_eq!(
                fx.latest_seq(),
                seq_before,
                "PRE-AUTH MUTATION BUG on PO expedite for {role:?}!"
            );

            let seq_before = fx.latest_seq();
            let (st, r) = fx
                .call_json(
                    role,
                    Method::POST,
                    &format!(
                        "/api/v2/tenants/{t}/procure/purchase-orders/PO-GUARD-ISSUED/reschedule"
                    ),
                    Some(&json!({
                        "company": co,
                        "expected_date": "2026-06-28",
                        "reason": "Unauthorized reschedule"
                    })),
                )
                .await;
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "PO reschedule must forbid {role:?}: {r}"
            );
            assert_eq!(
                fx.latest_seq(),
                seq_before,
                "PRE-AUTH MUTATION BUG on PO reschedule for {role:?}!"
            );
        }
    }

    // Allowed roles succeed cleanly on PO issue / expedite / reschedule / cancel.
    for (role, po_id) in [(Role::Buyer, "PO-ISSUE-BUYER"), (Role::Admin, "PO-ISSUE-ADMIN")] {
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/procure/purchase-orders/{po_id}/issue"),
                Some(&json!({ "company": co })),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "PO issue {role:?}: {r}");
    }
    for role in [Role::Planner, Role::Buyer, Role::Admin] {
        let (st_e, r_e) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/procure/purchase-orders/PO-GUARD-ISSUED/expedite"),
                Some(&json!({
                    "company": co,
                    "required_date": "2026-06-18",
                    "vendor_ack_status": "expedite_requested",
                    "note": format!("Expedite by {role:?}")
                })),
            )
            .await;
        assert_eq!(st_e, StatusCode::OK, "PO expedite {role:?}: {r_e}");

        let (st_r, r_r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/procure/purchase-orders/PO-GUARD-ISSUED/reschedule"),
                Some(&json!({
                    "company": co,
                    "expected_date": "2026-06-26",
                    "reason": format!("Reschedule by {role:?}")
                })),
            )
            .await;
        assert_eq!(st_r, StatusCode::OK, "PO reschedule {role:?}: {r_r}");
    }
    for (role, po_id) in [
        (Role::Buyer, "PO-CANCEL-BUYER"),
        (Role::Admin, "PO-CANCEL-ADMIN"),
    ] {
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/procure/purchase-orders/{po_id}/cancel"),
                Some(&json!({ "company": co, "reason": "No longer needed" })),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "PO cancel {role:?}: {r}");
    }

    // ------------------------------------------------------------------------
    // 4. Goods Receipt & Ship Order (`PostStock` decoupled from `ManageQuality`!)
    // ------------------------------------------------------------------------
    // MasterStore-only Issued PO (ZERO po.* events in EventStore yet!).
    let po_gr = make_po(
        co,
        pl,
        "PO-GR-ISSUED",
        PurchaseOrderStatus::Issued,
        "PART-RAW",
        "100",
        Some(date(2026, 6, 15)),
        None,
    );
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/purchase-orders"),
            Some(&serde_json::to_value(&po_gr).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed PO-GR-ISSUED: {r}");

    // Denied roles (explicitly including QualityInspector!) MUST get 403 + zero EventStore writes.
    for &role in Role::ALL {
        if matches!(
            role,
            Role::WarehouseOperator | Role::ShopFloorOperator | Role::Admin
        ) {
            continue;
        }
        let seq_before = fx.latest_seq();
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/procure/purchase-orders/PO-GR-ISSUED/receive"),
                Some(&json!({
                    "company": co,
                    "posting_date": "2026-06-10",
                    "storage_location": "MAIN",
                    "lines": [{ "po_line_no": 10, "quantity_received": "1" }]
                })),
            )
            .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "PO Goods Receipt must forbid {role:?}: {r}"
        );
        assert_eq!(
            fx.latest_seq(),
            seq_before,
            "PRE-AUTH MUTATION BUG on PO Goods Receipt for {role:?}!"
        );
    }

    // WarehouseOperator receiving a DRAFT PO must return 400 Bad Request (never auto-approve!).
    let seq_before_draft_gr = fx.latest_seq();
    let (st_draft_gr, r_draft_gr) = fx
        .call_json(
            Role::WarehouseOperator,
            Method::POST,
            &format!("/api/v2/tenants/{t}/procure/purchase-orders/PO-GUARD-DRAFT/receive"),
            Some(&json!({
                "company": co,
                "posting_date": "2026-06-10",
                "storage_location": "MAIN",
                "lines": [{ "po_line_no": 10, "quantity_received": "1" }]
            })),
        )
        .await;
    assert_eq!(
        st_draft_gr,
        StatusCode::BAD_REQUEST,
        "Receiving a Draft PO must return 400 Bad Request: {r_draft_gr}"
    );
    assert_eq!(
        fx.latest_seq(),
        seq_before_draft_gr,
        "Receiving a Draft PO must never mutate EventStore!"
    );

    // WarehouseOperator (first!), ShopFloorOperator, and Admin MUST succeed on Issued PO GR!
    for role in [Role::WarehouseOperator, Role::ShopFloorOperator, Role::Admin] {
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/procure/purchase-orders/PO-GR-ISSUED/receive"),
                Some(&json!({
                    "company": co,
                    "posting_date": "2026-06-10",
                    "storage_location": "MAIN",
                    "lines": [{ "po_line_no": 10, "quantity_received": "2" }]
                })),
            )
            .await;
        assert_eq!(
            st,
            StatusCode::CREATED,
            "PO Goods Receipt must succeed for {role:?}: {r}"
        );
    }

    // MasterStore-only Confirmed Sales Order (ZERO so.* events in EventStore yet!).
    let so_ship = SalesOrderRecord {
        id: "SO-SHIP-01".into(),
        company: CompanyCode::new(co),
        plant_id: PlantId::new(pl),
        customer_id: CustomerId::new("CUST-01"),
        customer_po: Some("CPO-100".into()),
        order_date: date(2026, 6, 1),
        requested_date: Some(date(2026, 6, 15)),
        currency: Currency::USD,
        payment_terms_days: 30,
        bill_to: Some(sample_address()),
        ship_to: Some(sample_address()),
        status: SalesOrderStatus::Confirmed,
        lines: vec![SalesOrderLineRecord {
            line_no: 10,
            item_id: PartId::new("PART-FG"),
            description: "Finished Assembly".into(),
            qty_ordered: dec("100"),
            qty_shipped: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("60.00"),
            requested_date: Some(date(2026, 6, 15)),
            wbs_id: None,
            configuration_json: None,
            configured_sku: None,
            configured_file_id: None,
            is_configured_mto: false,
            configured_bom_json: None,
            configured_routing_json: None,
        }],
        delivery_block: None,
        billing_block: None,
        credit_status: None,
        partners: None,
        notes: Vec::new(),
    };
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/sales-orders"),
            Some(&serde_json::to_value(&so_ship).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed SO-SHIP-01: {r}");

    // Denied roles (explicitly including QualityInspector!) MUST get 403 + zero EventStore writes.
    for &role in Role::ALL {
        if matches!(
            role,
            Role::WarehouseOperator | Role::ShopFloorOperator | Role::Admin
        ) {
            continue;
        }
        let seq_before = fx.latest_seq();
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/sales/orders/SO-SHIP-01/ship"),
                Some(&json!({
                    "company": co,
                    "posting_date": "2026-06-10",
                    "storage_location": "MAIN",
                    "lines": [{ "line_no": 10, "quantity_shipped": "1" }]
                })),
            )
            .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "SO Ship must forbid {role:?}: {r}"
        );
        assert_eq!(
            fx.latest_seq(),
            seq_before,
            "PRE-AUTH MUTATION BUG on SO Ship for {role:?}!"
        );
    }
    for role in [Role::WarehouseOperator, Role::ShopFloorOperator, Role::Admin] {
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/sales/orders/SO-SHIP-01/ship"),
                Some(&json!({
                    "company": co,
                    "posting_date": "2026-06-10",
                    "storage_location": "MAIN",
                    "lines": [{ "line_no": 10, "quantity_shipped": "1" }]
                })),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "SO Ship must succeed for {role:?}: {r}");
    }

    // ------------------------------------------------------------------------
    // 5. Quality NCR open / MRB disposition / CAPA open & verify-close
    //    (`ManageQuality` decoupled from `PostStock`: Warehouse & ShopFloor -> 403!)
    // ------------------------------------------------------------------------
    let mut open_ncrs: Vec<(Role, String)> = Vec::new();
    for &role in Role::ALL {
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/quality/ncrs"),
                Some(&json!({
                    "company": co,
                    "plant": pl,
                    "part_id": "PART-FG",
                    "severity": "major",
                    "description": format!("Surface defect reported by {role:?}")
                })),
            )
            .await;
        if matches!(role, Role::QualityInspector | Role::Engineer | Role::Admin) {
            assert_eq!(st, StatusCode::CREATED, "POST /quality/ncrs {role:?}: {r}");
            let ncr_id = r["data"]["ncr"]["ncr_id"]
                .as_str()
                .expect("ncr_id")
                .to_string();
            open_ncrs.push((role, ncr_id));
        } else {
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "POST /quality/ncrs must forbid {role:?}: {r}"
            );
        }
    }

    let target_ncr_for_deny = open_ncrs[0].1.clone();
    for &role in Role::ALL {
        if matches!(role, Role::QualityInspector | Role::Engineer | Role::Admin) {
            continue;
        }
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/quality/ncrs/{target_ncr_for_deny}/disposition"),
                Some(&json!({
                    "company": co,
                    "disposition": "rework",
                    "rationale": format!("Unauthorized MRB by {role:?}")
                })),
            )
            .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "MRB disposition must forbid {role:?}: {r}"
        );
    }
    for (role, ncr_id) in &open_ncrs {
        let (st, r) = fx
            .call_json(
                *role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/quality/ncrs/{ncr_id}/disposition"),
                Some(&json!({
                    "company": co,
                    "disposition": "rework",
                    "rationale": format!("MRB rework approved by {role:?}")
                })),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "MRB disposition {role:?}: {r}");
    }

    let mut open_capas: Vec<(Role, String)> = Vec::new();
    for &role in Role::ALL {
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/quality/capas"),
                Some(&json!({
                    "company": co,
                    "plant": pl,
                    "ncr_id": target_ncr_for_deny,
                    "root_cause": format!("Tool wear identified by {role:?}"),
                    "corrective_actions": [{
                        "action_id": "CA-1",
                        "description": "Replace worn insert and re-verify first article",
                        "action_type": "corrective"
                    }]
                })),
            )
            .await;
        if matches!(role, Role::QualityInspector | Role::Engineer | Role::Admin) {
            assert_eq!(st, StatusCode::CREATED, "POST /quality/capas {role:?}: {r}");
            let capa_id = r["data"]["capa"]["capa_id"]
                .as_str()
                .expect("capa_id")
                .to_string();
            open_capas.push((role, capa_id));
        } else {
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "POST /quality/capas must forbid {role:?}: {r}"
            );
        }
    }

    // Complete CA-1 on each CAPA, verify denied roles cannot verify-close, then close with allowed roles.
    for (role, capa_id) in &open_capas {
        let (st, r) = fx
            .call_json(
                *role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/quality/capas/{capa_id}/actions/CA-1/complete"),
                Some(&json!({ "company": co })),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "complete CAPA action {role:?}: {r}");
    }
    let capa_for_deny = open_capas[0].1.clone();
    for &role in Role::ALL {
        if matches!(role, Role::QualityInspector | Role::Admin) {
            continue;
        }
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/quality/capas/{capa_for_deny}/verify-close"),
                Some(&json!({
                    "company": co,
                    "effective": true,
                    "method": "Unauthorized close attempt"
                })),
            )
            .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "CAPA verify-close must forbid {role:?}: {r}"
        );
    }
    for (role, capa_id) in &open_capas {
        let verifier = if matches!(role, Role::QualityInspector | Role::Admin) {
            *role
        } else {
            Role::QualityInspector
        };
        let (st, r) = fx
            .call_json(
                verifier,
                Method::POST,
                &format!("/api/v2/tenants/{t}/quality/capas/{capa_id}/verify-close"),
                Some(&json!({
                    "company": co,
                    "effective": true,
                    "method": "30-piece SPC verification",
                    "notes": format!("Closed by {verifier:?}")
                })),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "CAPA verify-close {verifier:?}: {r}");
    }

    // ------------------------------------------------------------------------
    // 6. Sales CRUD + archive/restore + sequences/next + books.invoices.create + CoA
    // ------------------------------------------------------------------------
    for &role in Role::ALL {
        let slug = role_slug(role);
        let cust_id = format!("CUST-MTX-{slug}");
        let cust = make_customer(co, &cust_id, None);
        let (st_c, r_c) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/master/customers"),
                Some(&serde_json::to_value(&cust).unwrap()),
            )
            .await;
        if matches!(role, Role::SalesRep | Role::Accountant | Role::Admin) {
            assert_eq!(st_c, StatusCode::CREATED, "create customer {role:?}: {r_c}");
            let (st_a, r_a) = fx
                .call_json(
                    role,
                    Method::DELETE,
                    &format!("/api/v2/tenants/{t}/master/customers/{cust_id}?expected_version=1"),
                    None,
                )
                .await;
            assert_eq!(st_a, StatusCode::OK, "archive customer {role:?}: {r_a}");
            let (st_r, r_r) = fx
                .call_json(
                    role,
                    Method::POST,
                    &format!(
                        "/api/v2/tenants/{t}/master/customers/{cust_id}/restore?expected_version=2"
                    ),
                    None,
                )
                .await;
            assert_eq!(st_r, StatusCode::OK, "restore customer {role:?}: {r_r}");
        } else {
            assert_eq!(
                st_c,
                StatusCode::FORBIDDEN,
                "POST /master/customers must forbid {role:?}: {r_c}"
            );
        }

        let qt_id = format!("QT-MTX-{slug}");
        let qt = QuoteEstimateRecord {
            id: qt_id.clone(),
            company: CompanyCode::new(co),
            customer_id: CustomerId::new("CUST-01"),
            quote_date: date(2026, 6, 1),
            valid_until: Some(date(2026, 7, 1)),
            title: format!("Quote by {role:?}"),
            mode: QuoteMode::StandardLines,
            lines: vec![],
            qty_options: vec![],
            tax_amount: Decimal::ZERO,
            status: QuoteStatus::Draft,
            converted_invoice_ids: vec![],
            converted_so_id: None,
            approval_token: None,
            approved_at: None,
            notes: None,
        };
        let (st_qc, r_qc) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/master/quotes"),
                Some(&serde_json::to_value(&qt).unwrap()),
            )
            .await;
        if matches!(role, Role::SalesRep | Role::Accountant | Role::Admin) {
            assert_eq!(st_qc, StatusCode::CREATED, "create quote {role:?}: {r_qc}");
            let (st_qa, r_qa) = fx
                .call_json(
                    role,
                    Method::DELETE,
                    &format!("/api/v2/tenants/{t}/master/quotes/{qt_id}?expected_version=1"),
                    None,
                )
                .await;
            assert_eq!(st_qa, StatusCode::OK, "archive quote {role:?}: {r_qa}");
            let (st_qr, r_qr) = fx
                .call_json(
                    role,
                    Method::POST,
                    &format!("/api/v2/tenants/{t}/master/quotes/{qt_id}/restore?expected_version=2"),
                    None,
                )
                .await;
            assert_eq!(st_qr, StatusCode::OK, "restore quote {role:?}: {r_qr}");
        } else {
            assert_eq!(
                st_qc,
                StatusCode::FORBIDDEN,
                "POST /master/quotes must forbid {role:?}: {r_qc}"
            );
        }

        let so_id = format!("SO-MTX-{slug}");
        let so_rec = SalesOrderRecord {
            id: so_id.clone(),
            company: CompanyCode::new(co),
            plant_id: PlantId::new(pl),
            customer_id: CustomerId::new("CUST-01"),
            customer_po: Some(format!("CPO-{slug}")),
            order_date: date(2026, 6, 1),
            requested_date: Some(date(2026, 6, 20)),
            currency: Currency::USD,
            payment_terms_days: 30,
            bill_to: Some(sample_address()),
            ship_to: Some(sample_address()),
            status: SalesOrderStatus::Confirmed,
            lines: vec![],
            delivery_block: None,
            billing_block: None,
            credit_status: None,
            partners: None,
            notes: Vec::new(),
        };
        let (st_sc, r_sc) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/master/sales-orders"),
                Some(&serde_json::to_value(&so_rec).unwrap()),
            )
            .await;
        if matches!(role, Role::SalesRep | Role::Accountant | Role::Admin) {
            assert_eq!(st_sc, StatusCode::CREATED, "create SO {role:?}: {r_sc}");
            let (st_sa, r_sa) = fx
                .call_json(
                    role,
                    Method::DELETE,
                    &format!("/api/v2/tenants/{t}/master/sales-orders/{so_id}?expected_version=1"),
                    None,
                )
                .await;
            assert_eq!(st_sa, StatusCode::OK, "archive SO {role:?}: {r_sa}");
            let (st_sr, r_sr) = fx
                .call_json(
                    role,
                    Method::POST,
                    &format!(
                        "/api/v2/tenants/{t}/master/sales-orders/{so_id}/restore?expected_version=2"
                    ),
                    None,
                )
                .await;
            assert_eq!(st_sr, StatusCode::OK, "restore SO {role:?}: {r_sr}");
        } else {
            assert_eq!(
                st_sc,
                StatusCode::FORBIDDEN,
                "POST /master/sales-orders must forbid {role:?}: {r_sc}"
            );
        }

        // Sales sequence allocation (`POST /master/sequences/next` with prefix `"SO"`):
        let (st_seq, r_seq) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/master/sequences/next"),
                Some(&json!({ "company": co, "prefix": "SO", "year": 2026 })),
            )
            .await;
        if matches!(role, Role::SalesRep | Role::Accountant | Role::Admin) {
            assert_eq!(st_seq, StatusCode::OK, "sequences/next SO {role:?}: {r_seq}");
        } else {
            assert_eq!(
                st_seq,
                StatusCode::FORBIDDEN,
                "sequences/next SO must forbid {role:?}: {r_seq}"
            );
        }

        // Books Invoice create (`POST /books/op/books.invoices.create`):
        let (st_inv, r_inv) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/books/op/books.invoices.create"),
                Some(&json!({
                    "company": co,
                    "invoice_id": format!("INV-MTX-{slug}"),
                    "date": "2026-06-10",
                    "due_date": "2026-07-10",
                    "customer_id": "CUST-01",
                    "customer_name": "Customer CUST-01",
                    "lines": [{
                        "description": "Assembly delivery",
                        "quantity": "1",
                        "unit_price": "120.00",
                        "is_service": true
                    }],
                    "confirmed": true
                })),
            )
            .await;
        if matches!(role, Role::SalesRep | Role::Accountant | Role::Admin) {
            assert_eq!(
                st_inv,
                StatusCode::OK,
                "books.invoices.create {role:?}: {r_inv}"
            );
        } else {
            assert_eq!(
                st_inv,
                StatusCode::FORBIDDEN,
                "books.invoices.create must forbid {role:?}: {r_inv}"
            );
        }

        // Chart of Accounts write (`POST /master/accounts`): ONLY Accountant & Admin allowed!
        let acct_in = UpsertAccountInput {
            code: AccountCode::new(format!("69{}", 10 + (slug.len() % 80))),
            company: CompanyCode::new(co),
            name: format!("Test Expense {slug}"),
            account_type: AccountType::Expense,
            parent_code: None,
            role: None,
            tax_line_hint: None,
            is_control: false,
            is_active: true,
        };
        let (st_coa, r_coa) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/master/accounts"),
                Some(&serde_json::to_value(&acct_in).unwrap()),
            )
            .await;
        if matches!(role, Role::Accountant | Role::Admin) {
            assert_eq!(st_coa, StatusCode::CREATED, "POST /master/accounts {role:?}: {r_coa}");
        } else {
            assert_eq!(
                st_coa,
                StatusCode::FORBIDDEN,
                "POST /master/accounts must forbid {role:?}: {r_coa}"
            );
        }
    }

    // SalesRep MUST still be forbidden from editing Vendors or altering Customer credit_limit!
    let (st_sr_vend, r_sr_vend) = fx
        .call_json(
            Role::SalesRep,
            Method::DELETE,
            &format!("/api/v2/tenants/{t}/master/vendors/VEND-01?expected_version=1"),
            None,
        )
        .await;
    assert_eq!(
        st_sr_vend,
        StatusCode::FORBIDDEN,
        "SalesRep must NOT archive Vendors: {r_sr_vend}"
    );

    let mut cust_credit_tamper = cust_base.clone();
    cust_credit_tamper.credit_limit = Some(dec("9999999.00"));
    let (st_sr_cred, r_sr_cred) = fx
        .call_json(
            Role::SalesRep,
            Method::PUT,
            &format!("/api/v2/tenants/{t}/master/customers/CUST-01"),
            Some(&json!({
                "expected_version": 1,
                "data": cust_credit_tamper,
            })),
        )
        .await;
    assert_eq!(
        st_sr_cred,
        StatusCode::FORBIDDEN,
        "SalesRep must NOT alter customer credit_limit: {r_sr_cred}"
    );

    // ------------------------------------------------------------------------
    // 7. Sensitive Finance Exports (`ExportFinancials`):
    //    Accountant, Admin, Auditor allow; ALL 8 other roles -> 403!
    // ------------------------------------------------------------------------
    let finance_exports = [
        format!("/api/v2/tenants/{t}/finance/cpa-zip?company={co}"),
        format!("/api/v2/tenants/{t}/finance/1099-summary?company={co}&year=2026"),
        format!("/api/v2/tenants/{t}/finance/payroll-filing-summary?company={co}&year=2026"),
    ];
    for uri in &finance_exports {
        for &role in Role::ALL {
            let (st, _, bytes) = fx.call_raw(role, Method::GET, uri, None).await;
            if matches!(role, Role::Accountant | Role::Admin | Role::Auditor) {
                assert_eq!(
                    st,
                    StatusCode::OK,
                    "Finance export {uri} must allow {role:?}, got {st}: {}",
                    String::from_utf8_lossy(&bytes)
                );
            } else {
                assert_eq!(
                    st,
                    StatusCode::FORBIDDEN,
                    "Finance export {uri} must FORBID {role:?}, got {st}: {}",
                    String::from_utf8_lossy(&bytes)
                );
            }
        }
    }

    // ------------------------------------------------------------------------
    // 8. Tenant Backup Download (`GET /tenants/{tenant}/backup`):
    //    Accountant, Admin allow; SalesRep, Planner, Agent, etc. -> 403!
    // ------------------------------------------------------------------------
    let backup_uri = format!("/api/v2/tenants/{t}/backup");
    for &role in Role::ALL {
        let (st, _, bytes) = fx.call_raw(role, Method::GET, &backup_uri, None).await;
        if matches!(role, Role::Accountant | Role::Admin) {
            assert_eq!(
                st,
                StatusCode::OK,
                "Backup download must allow {role:?}, got {st}: {}",
                String::from_utf8_lossy(&bytes)
            );
            assert!(
                !bytes.is_empty(),
                "Backup archive bytes should be non-empty for {role:?}"
            );
        } else {
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "Backup download must FORBID {role:?}, got {st}: {}",
                String::from_utf8_lossy(&bytes)
            );
        }
    }
}

// ============================================================================
// Test 3: OMDU Expedite honesty — never fakes vendor_confirmed_date!
// ============================================================================

#[tokio::test]
async fn omdu_expedite_never_fakes_vendor_confirmed_date() {
    let fx = RbacFixture::open("rbac-omdu", "EX01").await;
    let t = &fx.tenant;
    let co = &fx.company;
    let pl = &fx.plant;

    let item = make_item(co, "BAR-4140", ItemKind::Purchased, "18.500000");
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/items"),
            Some(&serde_json::to_value(&item).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed item: {r}");

    // PO 1: unconfirmed supplier (`vendor_confirmed_date: None`).
    let po_unconfirmed = make_po(
        co,
        pl,
        "PO-OMDU-UNCONF",
        PurchaseOrderStatus::Issued,
        "BAR-4140",
        "40",
        Some(date(2026, 7, 15)),
        None,
    );
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/purchase-orders"),
            Some(&serde_json::to_value(&po_unconfirmed).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed PO-OMDU-UNCONF: {r}");

    // PO 2: supplier previously confirmed 2026-07-15 — OMDU expedite must preserve that prior
    // actual supplier confirmation until the supplier confirms a new date.
    let po_confirmed = make_po(
        co,
        pl,
        "PO-OMDU-CONF",
        PurchaseOrderStatus::Issued,
        "BAR-4140",
        "40",
        Some(date(2026, 7, 15)),
        Some(date(2026, 7, 15)),
    );
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/purchase-orders"),
            Some(&serde_json::to_value(&po_confirmed).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed PO-OMDU-CONF: {r}");

    // Denied roles get 403 BEFORE any EventStore mutation!
    for role in [
        Role::SalesRep,
        Role::WarehouseOperator,
        Role::QualityInspector,
        Role::Auditor,
        Role::Agent,
    ] {
        let seq_before = fx.latest_seq();
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/mrp/exceptions/execute"),
                Some(&json!({
                    "company": co,
                    "exception_code": "10",
                    "reference_id": "PO-OMDU-UNCONF",
                    "action": "expedite",
                    "target_date": "2026-07-02",
                    "reason": "Unauthorized OMDU expedite"
                })),
            )
            .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "OMDU expedite must forbid {role:?}: {r}");
        assert_eq!(
            fx.latest_seq(),
            seq_before,
            "PRE-AUTH MUTATION BUG on OMDU expedite for {role:?}!"
        );
    }

    // Planner executes OMDU Expedite on unconfirmed PO.
    let (st_ex, r_ex) = fx
        .call_json(
            Role::Planner,
            Method::POST,
            &format!("/api/v2/tenants/{t}/mrp/exceptions/execute"),
            Some(&json!({
                "company": co,
                "exception_code": "10",
                "reference_id": "PO-OMDU-UNCONF",
                "action": "expedite",
                "target_date": "2026-07-02",
                "reason": "Customer rush order pulled in"
            })),
        )
        .await;
    assert_eq!(st_ex, StatusCode::OK, "Planner OMDU expedite failed: {r_ex}");

    let (st_get, r_get) = fx
        .call_json(
            Role::Planner,
            Method::GET,
            &format!("/api/v2/tenants/{t}/master/purchase-orders/PO-OMDU-UNCONF"),
            None,
        )
        .await;
    assert_eq!(st_get, StatusCode::OK, "reload PO-OMDU-UNCONF: {r_get}");
    let po_doc = &r_get["data"]["data"];
    assert_eq!(po_doc["required_date"], "2026-07-02", "{po_doc}");
    assert_eq!(po_doc["lines"][0]["required_date"], "2026-07-02", "{po_doc}");
    assert_eq!(
        po_doc["vendor_ack_status"], "expedite_requested",
        "{po_doc}"
    );
    assert!(
        po_doc["vendor_confirmed_date"].is_null(),
        "OMDU Expedite MUST NEVER fabricate header vendor_confirmed_date: {po_doc}"
    );
    assert!(
        po_doc["lines"][0]["vendor_confirmed_date"].is_null(),
        "OMDU Expedite MUST NEVER fabricate line vendor_confirmed_date: {po_doc}"
    );

    let notes = po_doc["expedite_notes"]
        .as_array()
        .expect("expedite_notes array");
    assert_eq!(notes.len(), 1, "expected 1 expedite note: {po_doc}");
    assert_eq!(notes[0]["status"], "expedite_requested");
    assert!(
        notes[0]["confirmed_date"].is_null(),
        "expedite request note must have confirmed_date = None: {:?}",
        notes[0]
    );
    assert_eq!(notes[0]["author"], "Test Planner");
    assert!(
        notes[0]["note"]
            .as_str()
            .unwrap_or("")
            .contains("2026-07-02"),
        "expedite note should state requested date: {:?}",
        notes[0]
    );

    // Planner executes OMDU Expedite on already-confirmed PO: prior vendor_confirmed_date preserved!
    let (st_ex2, r_ex2) = fx
        .call_json(
            Role::Planner,
            Method::POST,
            &format!("/api/v2/tenants/{t}/mrp/exceptions/execute"),
            Some(&json!({
                "company": co,
                "exception_code": "10",
                "reference_id": "PO-OMDU-CONF",
                "action": "expedite",
                "target_date": "2026-07-01",
                "reason": "Request pull-in"
            })),
        )
        .await;
    assert_eq!(st_ex2, StatusCode::OK, "OMDU expedite PO-OMDU-CONF: {r_ex2}");

    let (st_get2, r_get2) = fx
        .call_json(
            Role::Planner,
            Method::GET,
            &format!("/api/v2/tenants/{t}/master/purchase-orders/PO-OMDU-CONF"),
            None,
        )
        .await;
    assert_eq!(st_get2, StatusCode::OK, "reload PO-OMDU-CONF: {r_get2}");
    let po_doc2 = &r_get2["data"]["data"];
    assert_eq!(po_doc2["required_date"], "2026-07-01", "{po_doc2}");
    assert_eq!(po_doc2["vendor_ack_status"], "expedite_requested", "{po_doc2}");
    assert_eq!(
        po_doc2["vendor_confirmed_date"], "2026-07-15",
        "prior supplier-confirmed date must remain untouched until supplier confirms pull-in: {po_doc2}"
    );
    assert_eq!(
        po_doc2["lines"][0]["vendor_confirmed_date"], "2026-07-15",
        "prior line supplier-confirmed date must remain untouched: {po_doc2}"
    );
}

#[tokio::test]
async fn wave2_foundation6_rbac_matrix_and_zero_pre_auth_mutations() {
    let fx = RbacFixture::open("wave2-f6-rbac", "W201").await;
    let t = &fx.tenant;
    let co = &fx.company;
    let pl = &fx.plant;
    let pl2 = format!("{co}-02");

    // Seed second plant, items, customer, quote, SO, ECO, and 2D drawing file as Admin.
    let plant2 = PlantRecord {
        plant_id: PlantId::new(&pl2),
        company: CompanyCode::new(co),
        name: "Secondary Regional Plant".into(),
        address: sample_address(),
        country_iso2: "US".into(),
        timezone: "America/Chicago".into(),
        calendar_code: "US-5DAY".into(),
    };
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/plants"),
            Some(&serde_json::to_value(&plant2).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed plant2: {r}");

    for (id, kind, cost) in [
        ("F6-PART-A", ItemKind::Manufactured, "25.00"),
        ("F6-PART-B", ItemKind::Manufactured, "28.00"),
        ("F6-COMP-1", ItemKind::Purchased, "5.00"),
    ] {
        let item = make_item(co, id, kind, cost);
        let (st, r) = fx
            .call_json(
                Role::Admin,
                Method::POST,
                &format!("/api/v2/tenants/{t}/master/items"),
                Some(&serde_json::to_value(&item).unwrap()),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "seed item {id}: {r}");
    }

    let cust = make_customer(co, "CUST-F6", Some(dec("100000")));
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/customers"),
            Some(&serde_json::to_value(&cust).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed customer: {r}");

    let so = SalesOrderRecord {
        id: "SO-F6-01".to_string(),
        company: CompanyCode::new(co),
        plant_id: PlantId::new(pl),
        customer_id: CustomerId::new("CUST-F6"),
        customer_po: Some("PO-CUST-F6".into()),
        order_date: date(2026, 6, 10),
        requested_date: Some(date(2026, 6, 25)),
        currency: Currency::USD,
        payment_terms_days: 30,
        bill_to: Some(sample_address()),
        ship_to: Some(sample_address()),
        status: SalesOrderStatus::Confirmed,
        lines: vec![SalesOrderLineRecord {
            line_no: 10,
            item_id: PartId::new("F6-PART-A"),
            description: "Assembly A".into(),
            qty_ordered: dec("10"),
            qty_shipped: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            requested_date: Some(date(2026, 6, 25)),
            wbs_id: None,
            configuration_json: None,
            configured_sku: None,
            configured_file_id: None,
            is_configured_mto: false,
            configured_bom_json: None,
            configured_routing_json: None,
        }],
        delivery_block: None,
        billing_block: None,
        credit_status: None,
        partners: None,
        notes: Vec::new(),
    };
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/sales-orders"),
            Some(&serde_json::to_value(&so).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed SO-F6-01: {r}");

    let quote = QuoteEstimateRecord {
        id: "QT-F6-01".to_string(),
        company: CompanyCode::new(co),
        customer_id: CustomerId::new("CUST-F6"),
        quote_date: date(2026, 6, 1),
        valid_until: Some(date(2026, 12, 31)),
        title: "F6 Initial Quote".into(),
        mode: QuoteMode::StandardLines,
        lines: vec![],
        qty_options: vec![],
        tax_amount: Decimal::ZERO,
        status: QuoteStatus::Draft,
        converted_invoice_ids: vec![],
        converted_so_id: None,
        approval_token: None,
        approved_at: None,
        notes: Some("Initial quote".into()),
    };
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/quotes"),
            Some(&serde_json::to_value(&quote).unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed QT-F6-01: {r}");

    // Seed an active expense account for Non-Stock PR validation.
    let exp_acct = UpsertAccountInput {
        code: AccountCode::new("6300"),
        company: CompanyCode::new(co),
        name: "Shop Supplies & MRO".into(),
        account_type: AccountType::Expense,
        parent_code: None,
        role: None,
        tax_line_hint: None,
        is_control: false,
        is_active: true,
    };
    let (st, r) = fx
        .call_json(
            Role::Admin,
            Method::POST,
            &format!("/api/v2/tenants/{t}/master/accounts"),
            Some(&serde_json::to_value(&exp_acct).unwrap()),
        )
        .await;
    assert!(
        st == StatusCode::CREATED || st == StatusCode::OK,
        "seed expense account 6300: {r}"
    );

    // Seed a 2D drawing file & ECO as Engineer.
    let (st, r_file) = fx
        .call_json(
            Role::Engineer,
            Method::POST,
            &format!("/api/v2/tenants/{t}/files"),
            Some(&json!({
                "company": co,
                "filename": "F6-PART-A-revA.pdf",
                "content_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "part_id": "F6-PART-A",
                "revision": "A"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed drawing file: {r_file}");
    let file_id = r_file["data"]["file"]["file_id"]
        .as_str()
        .or_else(|| r_file["data"]["file_id"].as_str())
        .expect("file_id")
        .to_string();

    let (st, r_eco) = fx
        .call_json(
            Role::Engineer,
            Method::POST,
            &format!("/api/v2/tenants/{t}/ecm/ecos"),
            Some(&json!({
                "company": co,
                "part_id": "F6-PART-A",
                "from_rev": "A",
                "to_rev": "B",
                "title": "F6 Special Order ECO",
                "reason": "Tighten bore tolerance"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "seed ECO: {r_eco}");
    let eco_id = r_eco["data"]["eco"]["eco_id"]
        .as_str()
        .or_else(|| r_eco["data"]["eco"]["id"].as_str())
        .or_else(|| r_eco["data"]["eco_id"].as_str())
        .or_else(|| r_eco["data"]["id"].as_str())
        .unwrap_or_else(|| panic!("missing eco_id in response: {r_eco}"))
        .to_string();

    // Seed one Escalation, one RMA, and one One-Time Vendor Request to test follow-up routes.
    let (st, r_esc) = fx
        .call_json(
            Role::SalesRep,
            Method::POST,
            &format!("/api/v2/tenants/{t}/escalations"),
            Some(&json!({
                "company": co,
                "department": "finance",
                "title": "Pre-order credit check",
                "summary": "Customer requesting $50k limit before PO",
                "pre_order": true,
                "customer_id": "CUST-F6"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "SalesRep create pre-order escalation: {r_esc}");
    let esc_id = r_esc["data"]["id"].as_str().expect("esc_id").to_string();

    let (st, r_rma) = fx
        .call_json(
            Role::SalesRep,
            Method::POST,
            &format!("/api/v2/tenants/{t}/crm/rmas"),
            Some(&json!({
                "company": co,
                "sales_order_id": "SO-F6-01",
                "reason": "Damaged housing in transit",
                "lines": [{ "item_id": "F6-PART-A", "qty_authorized": "2", "unit_price": "100.00" }]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "SalesRep create RMA: {r_rma}");
    let rma_id = r_rma["data"]["id"].as_str().expect("rma_id").to_string();

    let (st, r_otv) = fx
        .call_json(
            Role::Planner,
            Method::POST,
            &format!("/api/v2/tenants/{t}/procure/one-time-vendor-requests"),
            Some(&json!({
                "company": co,
                "vendor_name": "Emergency Calibration Co",
                "justification": "Line-down gauge calibration"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "Planner create OTV request: {r_otv}");
    let otv_id = r_otv["data"]["request"]["id"]
        .as_str()
        .expect("otv_id")
        .to_string();

    // Helper: assert every role in `denied` receives 403 FORBIDDEN with ZERO EventStore drift,
    // even on intentionally empty/incomplete JSON body (proving pre-parse RBAC!).
    async fn assert_denied_pre_parse(
        fx: &RbacFixture,
        label: &str,
        method: Method,
        uri: &str,
        denied: &[Role],
    ) {
        for &role in denied {
            let seq_before = fx.latest_seq();
            let (st, r) = fx
                .call_json(role, method.clone(), uri, Some(&json!({})))
                .await;
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "[{label}] expected 403 FORBIDDEN for {role:?}, got {st}: {r}"
            );
            assert_eq!(
                fx.latest_seq(),
                seq_before,
                "[{label}] PRE-AUTH EVENT MUTATION for {role:?}!"
            );
        }
    }

    // 1. Cross-Department Escalation Hub: Auditor & Agent strictly denied (pre-parse 403, 0 drift).
    assert_denied_pre_parse(
        &fx,
        "POST /escalations",
        Method::POST,
        &format!("/api/v2/tenants/{t}/escalations"),
        &[Role::Auditor, Role::Agent],
    )
    .await;
    assert_denied_pre_parse(
        &fx,
        "POST /escalations/{id}/comments",
        Method::POST,
        &format!("/api/v2/tenants/{t}/escalations/{esc_id}/comments"),
        &[Role::Auditor, Role::Agent],
    )
    .await;
    assert_denied_pre_parse(
        &fx,
        "POST /escalations/{id}/resolve",
        Method::POST,
        &format!("/api/v2/tenants/{t}/escalations/{esc_id}/resolve"),
        &[Role::Auditor, Role::Agent],
    )
    .await;

    // Every operational human role CAN comment on escalations!
    for role in [
        Role::Admin,
        Role::SalesRep,
        Role::Engineer,
        Role::Planner,
        Role::Buyer,
        Role::Accountant,
        Role::QualityInspector,
        Role::ShopFloorOperator,
        Role::WarehouseOperator,
    ] {
        let (st, r) = fx
            .call_json(
                role,
                Method::POST,
                &format!("/api/v2/tenants/{t}/escalations/{esc_id}/comments"),
                Some(&json!({ "company": co, "body": format!("Ack from {role:?}") })),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "Escalation comment failed for {role:?}: {r}");
    }

    // 2. Order-Rescue Workarounds (split-line, swap-sku, plant override): WriteSales | ManageFinanceMaster | Admin
    let order_rescue_denied = [
        Role::Engineer,
        Role::Buyer,
        Role::Planner,
        Role::WarehouseOperator,
        Role::ShopFloorOperator,
        Role::QualityInspector,
        Role::Auditor,
        Role::Agent,
    ];
    assert_denied_pre_parse(
        &fx,
        "POST /sales/orders/{id}/split-line",
        Method::POST,
        &format!("/api/v2/tenants/{t}/sales/orders/SO-F6-01/split-line"),
        &order_rescue_denied,
    )
    .await;
    assert_denied_pre_parse(
        &fx,
        "POST /sales/orders/{id}/lines/10/swap-sku",
        Method::POST,
        &format!("/api/v2/tenants/{t}/sales/orders/SO-F6-01/lines/10/swap-sku"),
        &order_rescue_denied,
    )
    .await;
    assert_denied_pre_parse(
        &fx,
        "PATCH /sales/orders/{id}/lines/10/plant",
        Method::PATCH,
        &format!("/api/v2/tenants/{t}/sales/orders/SO-F6-01/lines/10/plant"),
        &order_rescue_denied,
    )
    .await;

    // SalesRep executes line plant override cleanly.
    let (st, r) = fx
        .call_json(
            Role::SalesRep,
            Method::PATCH,
            &format!("/api/v2/tenants/{t}/sales/orders/SO-F6-01/lines/10/plant"),
            Some(&json!({ "company": co, "fulfillment_plant_id": pl2, "reason": "Regional stock" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "SalesRep plant override failed: {r}");

    // 3. Real Custom Configurator Families: ConfigureQuote | EditEngineeringMaster | Admin
    let cpq_denied = [
        Role::Buyer,
        Role::Planner,
        Role::WarehouseOperator,
        Role::ShopFloorOperator,
        Role::Accountant,
        Role::QualityInspector,
        Role::Auditor,
        Role::Agent,
    ];
    assert_denied_pre_parse(
        &fx,
        "POST /configurator/custom-families",
        Method::POST,
        &format!("/api/v2/tenants/{t}/configurator/custom-families"),
        &cpq_denied,
    )
    .await;
    assert_denied_pre_parse(
        &fx,
        "POST /sales/orders/{id}/lines/10/reconfigure",
        Method::POST,
        &format!("/api/v2/tenants/{t}/sales/orders/SO-F6-01/lines/10/reconfigure"),
        &[
            Role::Buyer,
            Role::Planner,
            Role::WarehouseOperator,
            Role::ShopFloorOperator,
            Role::QualityInspector,
            Role::Auditor,
            Role::Agent,
        ],
    )
    .await;

    // 4. Real CRM Depth: Opportunities, Activities, Blanket Orders, Quote Lifecycle, RMAs
    let crm_sales_denied = [
        Role::Engineer,
        Role::Buyer,
        Role::Planner,
        Role::WarehouseOperator,
        Role::ShopFloorOperator,
        Role::QualityInspector,
        Role::Auditor,
        Role::Agent,
    ];
    assert_denied_pre_parse(
        &fx,
        "POST /crm/opportunities",
        Method::POST,
        &format!("/api/v2/tenants/{t}/crm/opportunities"),
        &crm_sales_denied,
    )
    .await;
    assert_denied_pre_parse(
        &fx,
        "POST /crm/blanket-orders",
        Method::POST,
        &format!("/api/v2/tenants/{t}/crm/blanket-orders"),
        &crm_sales_denied,
    )
    .await;
    assert_denied_pre_parse(
        &fx,
        "POST /crm/quotes/{id}/send",
        Method::POST,
        &format!("/api/v2/tenants/{t}/crm/quotes/QT-F6-01/send"),
        &crm_sales_denied,
    )
    .await;
    assert_denied_pre_parse(
        &fx,
        "POST /crm/rmas/{id}/receive",
        Method::POST,
        &format!("/api/v2/tenants/{t}/crm/rmas/{rma_id}/receive"),
        &[
            Role::SalesRep,
            Role::Accountant,
            Role::Buyer,
            Role::Planner,
            Role::Auditor,
            Role::Agent,
        ],
    )
    .await;
    assert_denied_pre_parse(
        &fx,
        "POST /crm/rmas/{id}/credit-memo",
        Method::POST,
        &format!("/api/v2/tenants/{t}/crm/rmas/{rma_id}/credit-memo"),
        &[
            Role::SalesRep,
            Role::Engineer,
            Role::Buyer,
            Role::Planner,
            Role::WarehouseOperator,
            Role::ShopFloorOperator,
            Role::QualityInspector,
            Role::Auditor,
            Role::Agent,
        ],
    )
    .await;

    // WarehouseOperator receives RMA into Quarantine, Accountant issues real balanced Credit Memo!
    let (st, r) = fx
        .call_json(
            Role::WarehouseOperator,
            Method::POST,
            &format!("/api/v2/tenants/{t}/crm/rmas/{rma_id}/receive"),
            Some(&json!({
                "company": co,
                "plant_id": pl,
                "bucket": "quarantine",
                "lines": [{ "item_id": "F6-PART-A", "qty_received": "2" }]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "WarehouseOperator RMA receive failed: {r}");

    let (st, r) = fx
        .call_json(
            Role::Accountant,
            Method::POST,
            &format!("/api/v2/tenants/{t}/crm/rmas/{rma_id}/credit-memo"),
            Some(&json!({ "company": co })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "Accountant RMA credit memo failed: {r}");

    // 5. 2D Drawing Redlining & Special-Order ECO Linkage
    assert_denied_pre_parse(
        &fx,
        "POST /files/{file_id}/redlines",
        Method::POST,
        &format!("/api/v2/tenants/{t}/files/{file_id}/redlines"),
        &[
            Role::SalesRep,
            Role::Buyer,
            Role::Planner,
            Role::WarehouseOperator,
            Role::ShopFloorOperator,
            Role::Accountant,
            Role::Auditor,
            Role::Agent,
        ],
    )
    .await;
    let (st, r) = fx
        .call_json(
            Role::QualityInspector,
            Method::POST,
            &format!("/api/v2/tenants/{t}/files/{file_id}/redlines"),
            Some(&json!({
                "company": co,
                "kind": "callout",
                "page": 1,
                "x": 0.4,
                "y": 0.5,
                "text": "Verify bore runout <= 0.02mm",
                "eco_id": eco_id
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "QA create drawing redline failed: {r}");

    assert_denied_pre_parse(
        &fx,
        "POST /ecm/ecos/{id}/link-sales-order",
        Method::POST,
        &format!("/api/v2/tenants/{t}/ecm/ecos/{eco_id}/link-sales-order"),
        &[
            Role::Buyer,
            Role::Planner,
            Role::WarehouseOperator,
            Role::ShopFloorOperator,
            Role::Auditor,
            Role::Agent,
        ],
    )
    .await;
    let (st, r) = fx
        .call_json(
            Role::SalesRep,
            Method::POST,
            &format!("/api/v2/tenants/{t}/ecm/ecos/{eco_id}/link-sales-order"),
            Some(&json!({ "company": co, "sales_order_id": "SO-F6-01", "reason": "Customer requested rev change" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "SalesRep link ECO to SO failed: {r}");

    // 6. Non-Stock PR (`ME51N`), One-Time Vendor Approval & Multi-Plant Transfer Expedite
    assert_denied_pre_parse(
        &fx,
        "POST /procure/requisitions/non-stock",
        Method::POST,
        &format!("/api/v2/tenants/{t}/procure/requisitions/non-stock"),
        &[
            Role::SalesRep,
            Role::Accountant,
            Role::WarehouseOperator,
            Role::ShopFloorOperator,
            Role::QualityInspector,
            Role::Auditor,
            Role::Agent,
        ],
    )
    .await;
    assert_denied_pre_parse(
        &fx,
        "POST /procure/one-time-vendor-requests/{id}/approve",
        Method::POST,
        &format!("/api/v2/tenants/{t}/procure/one-time-vendor-requests/{otv_id}/approve"),
        &[
            Role::Planner,
            Role::Engineer,
            Role::SalesRep,
            Role::WarehouseOperator,
            Role::ShopFloorOperator,
            Role::QualityInspector,
            Role::Auditor,
            Role::Agent,
        ],
    )
    .await;
    let (st, r) = fx
        .call_json(
            Role::Planner,
            Method::POST,
            &format!("/api/v2/tenants/{t}/procure/requisitions/non-stock"),
            Some(&json!({
                "company": co,
                "plant_id": pl,
                "description": "Emergency CMM probe tip",
                "quantity": "2",
                "estimated_unit_cost": "145.00",
                "needed_by_date": "2026-06-20",
                "expense_account": "6300",
                "urgency": "urgent"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "Planner create non-stock PR failed: {r}");

    let (st, r) = fx
        .call_json(
            Role::Buyer,
            Method::POST,
            &format!("/api/v2/tenants/{t}/procure/one-time-vendor-requests/{otv_id}/approve"),
            Some(&json!({ "company": co })),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "Buyer approve OTV failed: {r}");

    assert_denied_pre_parse(
        &fx,
        "POST /ops/transfers/expedite",
        Method::POST,
        &format!("/api/v2/tenants/{t}/ops/transfers/expedite"),
        &[
            Role::SalesRep,
            Role::Accountant,
            Role::Engineer,
            Role::QualityInspector,
            Role::Auditor,
            Role::Agent,
        ],
    )
    .await;
    let (st, r) = fx
        .call_json(
            Role::Planner,
            Method::POST,
            &format!("/api/v2/tenants/{t}/ops/transfers/expedite"),
            Some(&json!({
                "company": co,
                "from_plant_id": pl2,
                "to_plant_id": pl,
                "part_id": "F6-COMP-1",
                "qty": "5",
                "priority": "expedite",
                "dispatch_now": false
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "Planner expedite transfer failed: {r}");
}
