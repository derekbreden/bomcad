//! Fail-closed authentication, per-tenant RBAC authorization, loopback single-owner mode,
//! scoped API/agent tokens, HS256 JWT/OIDC bearer verification, and strict CORS allowlisting.

#![forbid(unsafe_code)]

pub mod cors;
pub mod jwt;
pub mod members;
pub mod service;
pub mod store;

pub use cors::CorsPolicy;
pub use jwt::{JwtAudience, JwtClaims, JwtVerifier, base64url_decode, base64url_encode};
pub use members::{
    AVAILABLE_MEMBER_ROLES, GrantMemberInput, GrantMemberOutcome, MemberError, TenantMemberView,
    UpdateMemberInput, format_friendly_role, parse_member_role, parse_member_roles,
};
pub use service::{
    AuthMethod, AuthMode, AuthService, AuthenticatedPrincipal, AuthenticatedSession,
    DEFAULT_SESSION_TTL_SECS, SESSION_COOKIE_NAME, agent_actor_id, agent_display_name,
    agent_person_id, computer_account_full_name, extract_bearer_token, extract_session_cookie,
    format_clear_session_cookie, format_session_set_cookie,
};
pub use store::{
    AUTH_DB_FILENAME, ApiTokenRecord, AuthStore, MintedApiToken, MintedSession, SessionRecord,
    TOKEN_PREFIX_AGENT, TOKEN_PREFIX_API, TOKEN_PREFIX_LOOPBACK, TOKEN_PREFIX_SESSION,
    TenantMemberRecord, TenantMembership, UserRecord, constant_time_eq, generate_random_token,
    hash_password, normalize_email, sha256_hex, validate_tenant_slug, verify_password,
};

#[cfg(test)]
mod tests {
    use bomcad_erp_core::{CompanyCode, ErpError, Permission, PlantId, Role};
    use chrono::{Duration, Utc};

    use super::*;

    fn is_unauthorized<T>(res: &Result<T, ErpError>) -> bool {
        matches!(res, Err(ErpError::Unauthorized { .. }))
    }

    #[test]
    fn argon2id_hash_and_verify_rejects_wrong_password() {
        let h1 = hash_password("correct-horse-battery-staple").expect("hash_password");
        let h2 = hash_password("correct-horse-battery-staple").expect("second hash");

        assert!(h1.starts_with("$argon2id$"), "expected argon2id PHC: {h1}");
        assert_ne!(h1, h2, "each password hash must use a fresh random salt");

        assert!(verify_password("correct-horse-battery-staple", &h1));
        assert!(verify_password("correct-horse-battery-staple", &h2));
        assert!(!verify_password("wrong-password", &h1));
        assert!(!verify_password("", &h1));
        assert!(!verify_password("anything", "!"));
        assert!(!verify_password("anything", "not-a-phc-hash"));
        assert!(matches!(hash_password(""), Err(ErpError::Validation(_))));
    }

    #[test]
    fn auth_store_permissions_and_symlink_refusal() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let auth_dir = tmp.path().join("auth-secure");
        let store = AuthStore::open_in_dir(&auth_dir).expect("open_in_dir");
        let db_path = store.path().expect("disk path");
        assert!(db_path.ends_with(AUTH_DB_FILENAME));

        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};

            let dir_mode = std::fs::metadata(&auth_dir)
                .expect("dir meta")
                .permissions()
                .mode()
                & 0o777;
            let file_mode = std::fs::metadata(db_path)
                .expect("db meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700, "auth directory must be 0o700");
            assert_eq!(file_mode, 0o600, "auth.sqlite must be 0o600");

            // Symlinked DB file must be refused.
            let target_file = tmp.path().join("real.sqlite");
            std::fs::write(&target_file, b"").expect("write target");
            let sym_db_dir = tmp.path().join("sym-file-dir");
            std::fs::create_dir(&sym_db_dir).expect("mkdir");
            let sym_db = sym_db_dir.join("auth.sqlite");
            symlink(&target_file, &sym_db).expect("symlink db");
            assert!(matches!(
                AuthStore::open(&sym_db),
                Err(ErpError::Validation(_))
            ));

            // Symlinked parent directory must be refused.
            let real_dir = tmp.path().join("real-dir");
            std::fs::create_dir(&real_dir).expect("mkdir real");
            let sym_dir = tmp.path().join("sym-dir");
            symlink(&real_dir, &sym_dir).expect("symlink dir");
            assert!(matches!(
                AuthStore::open_in_dir(&sym_dir),
                Err(ErpError::Validation(_))
            ));
        }
    }

    #[test]
    fn raw_tokens_are_never_stored_only_sha256_hashes() {
        let store = AuthStore::open_in_memory().expect("in-memory store");
        let svc = AuthService::multi_user(store);

        let user = svc
            .register_user("Alice@Acme.Example", "Alice", "super-secret-pass")
            .expect("register");
        assert_eq!(user.email, "alice@acme.example");

        let user_json = serde_json::to_string(&user).expect("serialize user");
        assert!(!user_json.contains("$argon2id$"));
        assert!(!user_json.contains("password_hash"));

        svc.grant_membership(&user.user_id, "acme", vec![Role::Admin], vec![], vec![])
            .expect("grant");

        let session = svc
            .authenticate_password("alice@acme.example", "super-secret-pass")
            .expect("login");
        assert!(session.raw_token.starts_with(TOKEN_PREFIX_SESSION));
        let stored_sess = svc
            .store()
            .find_session_by_token(&session.raw_token)
            .expect("lookup")
            .expect("session exists");
        assert_eq!(stored_sess.token_hash, sha256_hex(&session.raw_token));
        assert_ne!(stored_sess.token_hash, session.raw_token);

        let api = svc
            .mint_api_token(
                &user.user_id,
                "acme",
                "ci-sync",
                vec![Role::Engineer],
                vec![],
                vec![],
                None,
            )
            .expect("mint api");
        assert!(api.raw_token.starts_with(TOKEN_PREFIX_API));
        let stored_api = svc
            .store()
            .find_api_token_by_raw(&api.raw_token)
            .expect("lookup api")
            .expect("api exists");
        assert_eq!(stored_api.token_hash, sha256_hex(&api.raw_token));
        assert_ne!(stored_api.token_hash, api.raw_token);

        let api_json = serde_json::to_string(&stored_api).expect("serialize api token");
        assert!(!api_json.contains(&api.raw_token));
        assert!(!api_json.contains(&stored_api.token_hash));
    }

    #[test]
    fn missing_and_invalid_credentials_fail_closed() {
        let svc = AuthService::multi_user(AuthStore::open_in_memory().expect("store"));
        let _user = svc
            .register_user("alice@acme.example", "Alice", "valid-password")
            .expect("register");

        assert!(is_unauthorized(&svc.verify_session_token("", "tenant-1")));
        assert!(is_unauthorized(
            &svc.verify_session_token("bcs_deadbeef", "tenant-1")
        ));
        assert!(is_unauthorized(&svc.verify_bearer_token("", "tenant-1")));
        assert!(is_unauthorized(
            &svc.verify_bearer_token("bct_deadbeef", "tenant-1")
        ));
        assert!(is_unauthorized(
            &svc.verify_credentials(None, None, "tenant-1")
        ));
        assert!(is_unauthorized(
            &svc.authenticate_password("missing@acme.example", "valid-password")
        ));
        assert!(is_unauthorized(
            &svc.authenticate_password("alice@acme.example", "wrong-password")
        ));
    }

    #[test]
    fn cross_tenant_access_denied_and_tenant_listing_isolated() {
        let svc = AuthService::multi_user(AuthStore::open_in_memory().expect("store"));
        let alice = svc
            .register_user("alice@acme.example", "Alice", "alice-pass")
            .expect("register alice");
        let bob = svc
            .register_user("bob@beta.example", "Bob", "bob-pass")
            .expect("register bob");

        svc.grant_membership(
            &alice.user_id,
            "tenant-1",
            vec![Role::Accountant],
            vec![CompanyCode::new("US01")],
            vec![],
        )
        .expect("grant alice tenant-1");
        svc.grant_membership(&bob.user_id, "tenant-2", vec![Role::Admin], vec![], vec![])
            .expect("grant bob tenant-2");

        // Vault listing strictly returns only explicitly authorized tenants.
        assert_eq!(
            svc.list_user_tenants(&alice.user_id).expect("alice tenants"),
            vec!["tenant-1".to_string()]
        );
        assert_eq!(
            svc.list_user_tenants(&bob.user_id).expect("bob tenants"),
            vec!["tenant-2".to_string()]
        );

        let alice_session = svc
            .authenticate_password("alice@acme.example", "alice-pass")
            .expect("alice login");

        // Allowed on tenant-1 / US01.
        let p = svc
            .verify_session_token(&alice_session.raw_token, "tenant-1")
            .expect("verify tenant-1");
        assert_eq!(p.tenant_slug, "tenant-1");
        assert_eq!(p.auth_method, AuthMethod::SessionCookie);
        assert!(!p.is_agent);
        assert!(
            p.authorize(&CompanyCode::new("US01"), Permission::PostJournal)
                .is_ok()
        );
        // Company scope enforced inside tenant-1.
        assert!(is_unauthorized(&p.authorize(
            &CompanyCode::new("DE01"),
            Permission::PostJournal
        )));

        // Cross-tenant access to tenant-2 MUST fail closed.
        assert!(is_unauthorized(
            &svc.verify_session_token(&alice_session.raw_token, "tenant-2")
        ));

        // Tenant-pinned API token for tenant-1 MUST fail closed on tenant-2.
        let tok = svc
            .mint_api_token(
                &alice.user_id,
                "tenant-1",
                "gl-sync",
                vec![Role::Accountant],
                vec![CompanyCode::new("US01")],
                vec![],
                None,
            )
            .expect("mint api token");
        assert!(svc.verify_bearer_token(&tok.raw_token, "tenant-1").is_ok());
        assert!(is_unauthorized(
            &svc.verify_bearer_token(&tok.raw_token, "tenant-2")
        ));
    }

    #[test]
    fn agent_token_strictly_forced_to_agent_role_and_refused_commit_permissions() {
        let svc = AuthService::multi_user(AuthStore::open_in_memory().expect("store"));
        let admin = svc
            .register_user("admin@acme.example", "Admin", "admin-pass")
            .expect("register admin");
        let buyer = svc
            .register_user("buyer@acme.example", "Buyer", "buyer-pass")
            .expect("register buyer");

        svc.grant_membership(
            &admin.user_id,
            "tenant-1",
            vec![Role::Admin],
            vec![],
            vec![],
        )
        .expect("grant admin");
        svc.grant_membership(
            &buyer.user_id,
            "tenant-1",
            vec![Role::Buyer],
            vec![CompanyCode::new("US01")],
            vec![],
        )
        .expect("grant buyer");

        // Even when minted by an Admin, an agent token is strictly forced to Role::Agent.
        let agent_tok = svc
            .mint_agent_token(
                &admin.user_id,
                "tenant-1",
                "bom-copilot",
                vec![],
                vec![],
                None,
            )
            .expect("mint agent token");
        assert!(agent_tok.raw_token.starts_with(TOKEN_PREFIX_AGENT));
        assert!(agent_tok.record.is_agent);
        assert_eq!(agent_tok.record.roles, vec![Role::Agent]);

        let principal = svc
            .verify_bearer_token(&agent_tok.raw_token, "tenant-1")
            .expect("verify agent token");
        assert!(principal.is_agent);
        assert_eq!(principal.auth_method, AuthMethod::AgentToken);
        assert_eq!(principal.actor.roles, vec![Role::Agent]);
        // What the agent does is recorded as the admin's agent, and the grant stays the admin's.
        assert_eq!(principal.actor.id, format!("agent:{}", admin.user_id));
        assert_eq!(principal.actor.display_name, "Admin (Agent)");
        assert_eq!(agent_person_id(&principal.actor.id), Some(admin.user_id.as_str()));
        assert_eq!(principal.user_id, admin.user_id);
        assert_eq!(principal.display_name, "Admin");

        let co = CompanyCode::new("US01");
        // Non-posting agent capabilities are permitted.
        assert!(principal.authorize(&co, Permission::ReadAll).is_ok());
        assert!(principal.authorize(&co, Permission::WriteDraft).is_ok());
        assert!(principal.authorize(&co, Permission::ConfigureQuote).is_ok());
        assert!(principal.authorize(&co, Permission::RunSimulation).is_ok());

        // Commit / approval / admin permissions MUST be refused.
        for forbidden in [
            Permission::PostJournal,
            Permission::ApprovePo,
            Permission::PostStock,
            Permission::ClosePeriod,
            Permission::ApproveEco,
            Permission::ReleaseProduction,
            Permission::PostInvoice,
            Permission::ManageMasterData,
            Permission::Admin,
        ] {
            assert!(
                is_unauthorized(&principal.authorize(&co, forbidden)),
                "agent token must be refused {forbidden}"
            );
        }

        // Privilege-escalation defense: Buyer cannot mint an Admin API token or widen company scope.
        assert!(is_unauthorized(&svc.mint_api_token(
            &buyer.user_id,
            "tenant-1",
            "escalate",
            vec![Role::Admin],
            vec![],
            vec![],
            None,
        )));
        assert!(is_unauthorized(&svc.mint_api_token(
            &buyer.user_id,
            "tenant-1",
            "wrong-co",
            vec![Role::Buyer],
            vec![CompanyCode::new("DE01")],
            vec![],
            None,
        )));
    }

    #[test]
    fn revoked_session_and_api_token_immediately_fail() {
        let svc = AuthService::multi_user(AuthStore::open_in_memory().expect("store"));
        let user = svc
            .register_user("eng@acme.example", "Engineer", "eng-pass")
            .expect("register");
        svc.grant_membership(
            &user.user_id,
            "tenant-1",
            vec![Role::Engineer],
            vec![],
            vec![],
        )
        .expect("grant");

        let session = svc
            .authenticate_password("eng@acme.example", "eng-pass")
            .expect("login");
        assert!(
            svc.verify_session_token(&session.raw_token, "tenant-1")
                .is_ok()
        );
        assert!(svc.logout_session(&session.raw_token).expect("logout"));
        assert!(is_unauthorized(
            &svc.verify_session_token(&session.raw_token, "tenant-1")
        ));

        let api_tok = svc
            .mint_api_token(
                &user.user_id,
                "tenant-1",
                "cad-cli",
                vec![Role::Engineer],
                vec![],
                vec![],
                Some(Utc::now() + Duration::hours(1)),
            )
            .expect("mint api");
        assert!(svc.verify_bearer_token(&api_tok.raw_token, "tenant-1").is_ok());
        assert_eq!(
            svc.list_api_tokens(&user.user_id, Some("tenant-1"))
                .expect("list")
                .len(),
            1
        );
        assert!(
            svc.revoke_api_token(&api_tok.record.token_id)
                .expect("revoke")
        );
        assert!(is_unauthorized(
            &svc.verify_bearer_token(&api_tok.raw_token, "tenant-1")
        ));
    }

    #[test]
    fn loopback_single_owner_exchange_works_and_anonymous_fails() {
        let store = AuthStore::open_in_memory().expect("store");
        let (svc, raw_loopback) =
            AuthService::local_single_owner(store, "local-owner").expect("local single owner");

        assert!(svc.mode().is_local_single_owner());
        assert!(raw_loopback.starts_with(TOKEN_PREFIX_LOOPBACK));

        // Anonymous requests MUST fail closed even in LocalSingleOwner mode.
        assert!(is_unauthorized(
            &svc.verify_credentials(None, None, "homesodamachine")
        ));
        assert!(is_unauthorized(
            &svc.verify_session_token("", "homesodamachine")
        ));
        assert!(is_unauthorized(
            &svc.verify_bearer_token("bcl_wrong_token", "homesodamachine")
        ));
        assert!(is_unauthorized(
            &svc.exchange_loopback_token("bcl_wrong_token")
        ));

        // Valid loopback token exchanges cleanly into an HttpOnly; SameSite=Lax session.
        let session = svc
            .exchange_loopback_token(&raw_loopback)
            .expect("loopback exchange");
        let set_cookie =
            format_session_set_cookie(&session.raw_token, svc.session_ttl_secs(), false);
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Lax"));
        assert_eq!(
            extract_session_cookie(&format!("other=1; {SESSION_COOKIE_NAME}={}", session.raw_token)),
            Some(session.raw_token.as_str())
        );

        let via_cookie = svc
            .verify_session_token(&session.raw_token, "homesodamachine")
            .expect("verify exchanged session");
        assert_eq!(via_cookie.user_id, "local-owner");
        assert_eq!(via_cookie.auth_method, AuthMethod::SessionCookie);
        assert!(
            via_cookie
                .authorize(&CompanyCode::new("US01"), Permission::Admin)
                .is_ok()
        );

        // Loopback bearer token also verifies directly.
        let via_bearer = svc
            .verify_bearer_token(&raw_loopback, "homesodamachine")
            .expect("verify loopback bearer");
        assert_eq!(via_bearer.auth_method, AuthMethod::LoopbackToken);
        assert_eq!(via_bearer.user_id, "local-owner");

        // Logging out revokes the exchanged session immediately.
        assert!(svc.logout_session(&session.raw_token).expect("logout"));
        assert!(is_unauthorized(
            &svc.verify_session_token(&session.raw_token, "homesodamachine")
        ));

        // Loopback exchange is strictly disabled in MultiUser mode.
        let multi = AuthService::multi_user(AuthStore::open_in_memory().expect("store"));
        assert!(is_unauthorized(&multi.exchange_loopback_token(&raw_loopback)));
    }

    #[test]
    fn jwt_hs256_bearer_verification_enforces_all_claims() {
        let secret = b"enterprise-sso-hs256-shared-key-32b";
        let verifier =
            JwtVerifier::new_hs256(secret.as_slice(), "https://sso.acme.example", "bomcad-api")
                .expect("verifier");
        let svc = AuthService::multi_user(AuthStore::open_in_memory().expect("store"))
            .with_jwt_verifier(verifier.clone());

        let now = Utc::now();
        let valid_claims = JwtClaims {
            sub: "oidc|buyer-42".into(),
            email: Some("buyer@acme.example".into()),
            name: Some("Taylor Buyer".into()),
            iss: "https://sso.acme.example".into(),
            aud: JwtAudience::Multiple(vec!["other-app".into(), "bomcad-api".into()]),
            exp: (now + Duration::minutes(5)).timestamp(),
            nbf: Some((now - Duration::seconds(5)).timestamp()),
            iat: Some(now.timestamp()),
            tenant: "acme".into(),
            roles: vec![Role::Buyer],
            companies: vec![CompanyCode::new("US01")],
            plants: vec![PlantId::new("US-01")],
            is_agent: None,
        };
        let token = verifier.sign_hs256(&valid_claims).expect("sign");

        let principal = svc
            .verify_bearer_token(&token, "acme")
            .expect("verify valid JWT");
        assert_eq!(principal.auth_method, AuthMethod::JwtBearer);
        assert_eq!(principal.user_id, "oidc|buyer-42");
        assert_eq!(principal.display_name, "Taylor Buyer");
        assert!(!principal.is_agent);
        assert!(
            principal
                .authorize_plant(
                    &CompanyCode::new("US01"),
                    Some(&PlantId::new("US-01")),
                    Permission::ApprovePo
                )
                .is_ok()
        );
        assert!(is_unauthorized(&principal.authorize_plant(
            &CompanyCode::new("US01"),
            Some(&PlantId::new("DE-01")),
            Permission::ApprovePo
        )));
        assert!(is_unauthorized(&principal.authorize(
            &CompanyCode::new("US01"),
            Permission::PostJournal
        )));

        // Wrong tenant rejected.
        assert!(is_unauthorized(&svc.verify_bearer_token(&token, "other")));

        // Tampered signature rejected (flips high bits while keeping canonical trailing bits).
        let mut tampered = token.clone();
        let last = tampered.pop().expect("non-empty");
        tampered.push(if last == 'A' { 'E' } else { 'A' });
        assert!(is_unauthorized(&svc.verify_bearer_token(&tampered, "acme")));

        // alg: "none" rejected.
        let none_hdr = base64url_encode(br#"{"alg":"none","typ":"JWT"}"#);
        let payload = base64url_encode(&serde_json::to_vec(&valid_claims).expect("json"));
        let alg_none = format!("{none_hdr}.{payload}.{}", base64url_encode(&[0u8; 32]));
        assert!(is_unauthorized(&svc.verify_bearer_token(&alg_none, "acme")));

        // Expired token rejected.
        let mut expired = valid_claims.clone();
        expired.exp = (now - Duration::seconds(1)).timestamp();
        let expired_tok = verifier.sign_hs256(&expired).expect("sign expired");
        assert!(is_unauthorized(
            &svc.verify_bearer_token(&expired_tok, "acme")
        ));

        // Not-before in future rejected.
        let mut future_nbf = valid_claims.clone();
        future_nbf.nbf = Some((now + Duration::minutes(2)).timestamp());
        let future_tok = verifier.sign_hs256(&future_nbf).expect("sign nbf");
        assert!(is_unauthorized(
            &svc.verify_bearer_token(&future_tok, "acme")
        ));

        // Wrong issuer / audience rejected.
        let mut bad_iss = valid_claims.clone();
        bad_iss.iss = "https://evil.example".into();
        let bad_iss_tok = verifier.sign_hs256(&bad_iss).expect("sign bad iss");
        assert!(is_unauthorized(
            &svc.verify_bearer_token(&bad_iss_tok, "acme")
        ));

        let mut bad_aud = valid_claims.clone();
        bad_aud.aud = JwtAudience::Single("wrong-aud".into());
        let bad_aud_tok = verifier.sign_hs256(&bad_aud).expect("sign bad aud");
        assert!(is_unauthorized(
            &svc.verify_bearer_token(&bad_aud_tok, "acme")
        ));

        // Agent-flagged JWT attempting to escalate to Admin rejected.
        let mut bad_agent = valid_claims;
        bad_agent.is_agent = Some(true);
        bad_agent.roles = vec![Role::Admin];
        let bad_agent_tok = verifier.sign_hs256(&bad_agent).expect("sign bad agent");
        assert!(is_unauthorized(
            &svc.verify_bearer_token(&bad_agent_tok, "acme")
        ));
    }

    #[test]
    fn cors_policy_rejects_evil_and_wildcard_allows_exact_origins() {
        let policy = CorsPolicy::for_local_port_with_origins(8080, ["https://erp.acme.example"])
            .expect("policy");

        assert!(policy.allow_credentials());
        assert!(policy.is_origin_allowed("http://127.0.0.1:8080"));
        assert!(policy.is_origin_allowed("http://localhost:8080"));
        assert!(policy.is_origin_allowed("tauri://localhost"));
        assert!(policy.is_origin_allowed("https://tauri.localhost"));
        assert!(policy.is_origin_allowed("https://erp.acme.example"));

        assert!(!policy.is_origin_allowed("https://evil.example"));
        assert!(!policy.is_origin_allowed("*"));
        assert!(!policy.is_origin_allowed("null"));
        assert!(!policy.is_origin_allowed("http://127.0.0.1:8081"));
        assert!(!policy.is_origin_allowed("http://localhost:8080.evil.example"));
        assert!(!policy.is_origin_allowed("http://localhost:8080/"));
        assert!(!policy.is_origin_allowed("https://erp.acme.example:8443"));

        // Wildcard origins must be explicitly rejected at policy construction time.
        assert!(matches!(
            CorsPolicy::from_origins(["*"]),
            Err(ErpError::Validation(_))
        ));
        assert!(matches!(
            CorsPolicy::for_local_port(8080).with_origin("*"),
            Err(ErpError::Validation(_))
        ));
        assert!(matches!(
            CorsPolicy::for_local_port(8080).with_origin("https://*.acme.example"),
            Err(ErpError::Validation(_))
        ));
        assert!(matches!(
            CorsPolicy::for_local_port(8080).with_origin("null"),
            Err(ErpError::Validation(_))
        ));
    }

    #[test]
    fn base64url_and_header_extractors_behave_strictly() {
        let samples: &[&[u8]] = &[
            b"",
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            &[0xfb, 0xff, 0xfe, 0x00, 0x7f, 0x80],
        ];
        for sample in samples {
            let enc = base64url_encode(sample);
            assert!(!enc.contains('='));
            assert!(!enc.contains('+'));
            assert!(!enc.contains('/'));
            let dec = base64url_decode(&enc).expect("decode");
            assert_eq!(dec.as_slice(), *sample);
        }
        assert!(base64url_decode("Zg==").is_err());
        assert!(base64url_decode("Zh").is_err(), "non-canonical trailing bits");
        assert!(base64url_decode("a").is_err());

        assert_eq!(extract_bearer_token("Bearer abc.def.ghi"), Some("abc.def.ghi"));
        assert_eq!(extract_bearer_token("bearer bct_1234"), Some("bct_1234"));
        assert_eq!(extract_bearer_token("Basic dXNlcjpwYXNz"), None);
        assert_eq!(extract_bearer_token("Bearer   "), None);
        assert_eq!(extract_bearer_token("Bearer tok extra"), None);
        assert!(format_clear_session_cookie(true).contains("Max-Age=0"));
        assert!(format_clear_session_cookie(true).contains("Secure"));

        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<AuthStore>();
        assert_send_sync::<AuthService>();
        assert_send_sync::<JwtVerifier>();
        assert_send_sync::<CorsPolicy>();
        assert_send_sync::<AuthenticatedPrincipal>();
        assert_send_sync::<AuthenticatedSession>();
    }

    #[test]
    fn the_local_owner_goes_by_the_name_given_first_until_renamed() {
        let store = AuthStore::open_in_memory().expect("store");
        let (svc, _) = AuthService::local_single_owner(store, "local-owner").expect("local");
        let owner = |svc: &AuthService| {
            svc.store()
                .get_user_by_id("local-owner")
                .expect("lookup")
                .expect("owner")
                .display_name
        };
        assert_eq!(owner(&svc), "");

        svc.name_unnamed_owner("Dana Whitfield").expect("name");
        assert_eq!(owner(&svc), "Dana Whitfield");
        svc.name_unnamed_owner("root").expect("second name");
        assert_eq!(owner(&svc), "Dana Whitfield");

        let renamed = svc
            .set_display_name("local-owner", "  Dana W. Whitfield ")
            .expect("rename");
        assert_eq!(renamed.display_name, "Dana W. Whitfield");
        assert_eq!(owner(&svc), "Dana W. Whitfield");

        for bad in ["", "   ", "Dana\nWhitfield", &"x".repeat(121)] {
            assert!(svc.set_display_name("local-owner", bad).is_err(), "{bad:?}");
        }
        assert!(svc.set_display_name("nobody", "Dana").is_err());
        assert_eq!(owner(&svc), "Dana W. Whitfield");
    }

    #[test]
    fn verify_user_credentials_and_tenant_scoped_token_revocation() {
        let store = AuthStore::open_in_memory().expect("store");
        let (svc, loopback) =
            AuthService::local_single_owner(store, "local-owner").expect("local");

        // Loopback bearer resolves to local owner without a tenant parameter.
        let lb_sess = svc
            .verify_user_credentials(None, Some(&loopback))
            .expect("loopback user creds");
        assert!(lb_sess.is_local_owner);
        assert!(!lb_sess.is_agent);
        assert_eq!(lb_sess.auth_method, AuthMethod::LoopbackToken);
        assert_eq!(lb_sess.pinned_tenant, None);

        // Exchanged session cookie resolves cleanly.
        let minted = svc.exchange_loopback_token(&loopback).expect("exchange");
        let cookie_sess = svc
            .verify_user_credentials(Some(&minted.raw_token), None)
            .expect("cookie user creds");
        assert!(cookie_sess.is_local_owner);
        assert_eq!(cookie_sess.auth_method, AuthMethod::SessionCookie);

        // Tenant-scoped token revocation refuses to revoke a token owned by another tenant.
        let tok_a = svc
            .mint_api_token(
                "local-owner",
                "tenant-a",
                "sync-a",
                vec![Role::Engineer],
                vec![],
                vec![],
                None,
            )
            .expect("mint tenant-a");
        let tok_b = svc
            .mint_agent_token("local-owner", "tenant-b", "bot-b", vec![], vec![], None)
            .expect("mint tenant-b");

        let api_sess = svc
            .verify_user_credentials(None, Some(&tok_a.raw_token))
            .expect("api user creds");
        assert_eq!(api_sess.pinned_tenant.as_deref(), Some("tenant-a"));
        assert!(!api_sess.is_agent);
        assert!(api_sess.is_local_owner);

        let agent_sess = svc
            .verify_user_credentials(None, Some(&tok_b.raw_token))
            .expect("agent user creds");
        assert_eq!(agent_sess.pinned_tenant.as_deref(), Some("tenant-b"));
        assert!(agent_sess.is_agent);
        assert!(!agent_sess.is_local_owner);

        assert!(
            !svc.revoke_api_token_for_tenant(&tok_b.record.token_id, "tenant-a")
                .expect("cross-tenant revoke must not revoke")
        );
        assert!(
            svc.verify_bearer_token(&tok_b.raw_token, "tenant-b")
                .is_ok(),
            "tenant-b token must remain valid after cross-tenant revoke attempt"
        );
        assert!(
            svc.revoke_api_token_for_tenant(&tok_b.record.token_id, "tenant-b")
                .expect("same-tenant revoke")
        );
        assert!(is_unauthorized(
            &svc.verify_bearer_token(&tok_b.raw_token, "tenant-b")
        ));
    }

    #[test]
    fn team_members_can_sign_in_with_a_new_or_existing_account() {
        let svc = AuthService::multi_user(AuthStore::open_in_memory().unwrap());
        let grant = || GrantMemberInput {
            email: Some("shari@example.test".into()),
            role: Some("sales_rep".into()),
            ..Default::default()
        };
        assert!(matches!(
            svc.invite_or_grant_member("mill", grant()),
            Err(MemberError::Validation(message)) if message.contains("create an account")
        ));
        svc.register_user("shari@example.test", "Shari", "SalesTeam123!").unwrap();
        let added = svc.invite_or_grant_member("mill", grant()).unwrap();
        assert!(!added.created_user);
        assert!(svc.authenticate_password("shari@example.test", "SalesTeam123!").is_ok());
    }

    #[test]
    fn member_deactivation_persists_and_blocks_login_sessions_and_tokens() {
        let store = AuthStore::open_in_memory().expect("in-memory auth store");
        let svc = AuthService::multi_user(store);

        let admin = svc
            .register_user("admin@acme.test", "Admin User", "AdminPass123!")
            .expect("register admin");
        svc.grant_membership(&admin.user_id, "acme", vec![Role::Admin], vec![], vec![])
            .expect("grant admin");

        let invited = svc
            .invite_or_grant_member(
                "acme",
                GrantMemberInput {
                    email: Some("alex@acme.test".into()),
                    display_name: Some("Alex Engineer".into()),
                    password: Some("AlexPass123!".into()),
                    role: Some("engineer".into()),
                    ..Default::default()
                },
            )
            .expect("invite engineer");
        assert!(invited.created_user);
        assert!(invited.member.is_active);
        let alex_id = invited.member.user_id.clone();

        let alex_sess = svc
            .authenticate_password("alex@acme.test", "AlexPass123!")
            .expect("alex login before deactivation");
        let alex_tok = svc
            .mint_api_token(
                &alex_id,
                "acme",
                "alex-cli",
                vec![Role::Engineer],
                vec![],
                vec![],
                None,
            )
            .expect("alex token");

        // Deactivate Alex -> must persist in AuthStore and immediately reject login, session, and token.
        let updated = svc
            .update_tenant_member(
                "acme",
                &alex_id,
                UpdateMemberInput {
                    is_active: Some(false),
                    ..Default::default()
                },
            )
            .expect("deactivate alex");
        assert!(!updated.is_active);
        assert!(
            !svc.store()
                .get_user_by_id(&alex_id)
                .expect("reload alex")
                .expect("alex exists")
                .is_active
        );
        assert!(
            !svc.get_tenant_member_view("acme", &alex_id)
                .expect("reload member view")
                .is_active
        );
        assert!(is_unauthorized(
            &svc.authenticate_password("alex@acme.test", "AlexPass123!")
        ));
        assert!(is_unauthorized(
            &svc.verify_session_token(&alex_sess.raw_token, "acme")
        ));
        assert!(is_unauthorized(
            &svc.verify_bearer_token(&alex_tok.raw_token, "acme")
        ));

        // Cannot deactivate or demote the last active workspace admin.
        assert!(matches!(
            svc.update_tenant_member(
                "acme",
                &admin.user_id,
                UpdateMemberInput {
                    is_active: Some(false),
                    ..Default::default()
                },
            ),
            Err(MemberError::Conflict(_))
        ));

        // Reactivating Alex restores login and bearer access.
        let reactivated = svc
            .update_tenant_member(
                "acme",
                &alex_id,
                UpdateMemberInput {
                    is_active: Some(true),
                    ..Default::default()
                },
            )
            .expect("reactivate alex");
        assert!(reactivated.is_active);
        assert!(
            svc.authenticate_password("alex@acme.test", "AlexPass123!")
                .is_ok()
        );
        assert!(svc.verify_bearer_token(&alex_tok.raw_token, "acme").is_ok());
    }
}
