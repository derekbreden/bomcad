//! Declarative route-gate constructors used in the single route table (`routes.rs`).
//!
//! Every authenticated gate binds [`crate::caller::session_credentials_extractor`] so request
//! credentials are read and verified by `caller.rs` before any handler code runs.

use bomcad_erp_core::{Permission, Role};

use crate::caller::{
    ADMIN_ONLY, PublicGate, READ_ALL, SessionGate, SignedWebhookGate, TenantGate, TenantRolesGate,
    WRITE_DRAFT, session_credentials_extractor,
};

/// Explicitly unauthenticated route (status check, OpenAPI spec, sign-in endpoints).
pub fn public() -> PublicGate {
    PublicGate
}

/// Cryptographically signed external webhook route.
pub fn signed_webhook() -> SignedWebhookGate {
    SignedWebhookGate
}

/// Any signed-in caller (session cookie, loopback token, or scoped API/agent token).
pub fn signed_in() -> SessionGate {
    SessionGate {
        allow_agent: true,
        allow_pinned: true,
        extract: session_credentials_extractor(),
    }
}

/// Human workspace session only; rejects agent tokens and tenant-pinned tokens.
pub fn signed_in_human() -> SessionGate {
    SessionGate {
        allow_agent: false,
        allow_pinned: false,
        extract: session_credentials_extractor(),
    }
}

/// Tenant read access for all tenant members including auditors and agents.
pub fn tenant_read() -> TenantGate {
    TenantGate {
        permissions: READ_ALL,
        allow_agent: true,
        extract: session_credentials_extractor(),
    }
}

/// Tenant draft/work-item write access for working roles and agents; auditors are denied.
pub fn tenant_write() -> TenantGate {
    TenantGate {
        permissions: WRITE_DRAFT,
        allow_agent: true,
        extract: session_credentials_extractor(),
    }
}

/// Human-only tenant write access; auditors and agent tokens are denied.
pub fn tenant_human_write() -> TenantGate {
    TenantGate {
        permissions: WRITE_DRAFT,
        allow_agent: false,
        extract: session_credentials_extractor(),
    }
}

/// Tenant access requiring at least one listed permission, with configurable agent access.
pub fn tenant_any(permissions: &'static [Permission], allow_agent: bool) -> TenantGate {
    TenantGate {
        permissions,
        allow_agent,
        extract: session_credentials_extractor(),
    }
}

/// Human-only tenant access requiring at least one listed permission.
pub fn tenant_human_any(permissions: &'static [Permission]) -> TenantGate {
    TenantGate {
        permissions,
        allow_agent: false,
        extract: session_credentials_extractor(),
    }
}

/// Human-only tenant access requiring at least one listed role.
pub fn tenant_human_roles(roles: &'static [Role]) -> TenantRolesGate {
    TenantRolesGate {
        roles,
        allow_agent: false,
        extract: session_credentials_extractor(),
    }
}

/// Tenant administrator access; non-admin roles and agent tokens are denied.
pub fn tenant_admin() -> TenantGate {
    TenantGate {
        permissions: ADMIN_ONLY,
        allow_agent: false,
        extract: session_credentials_extractor(),
    }
}
