//! Tenant team-membership administration: role parsing, user invitation, active-status
//! persistence, and local-owner / last-active-administrator protection.

use std::collections::BTreeSet;

use bomcad_erp_core::{CompanyCode, ErpError, PlantId, Role};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::service::{AuthMode, AuthService};
use crate::store::{generate_random_token, normalize_email};

/// Role labels accepted by team management clients.
pub const AVAILABLE_MEMBER_ROLES: &[&str] = &[
    "admin",
    "engineer",
    "quality",
    "manufacturing",
    "planner",
    "buyer",
    "accountant",
    "sales_rep",
    "operator",
    "warehouse_operator",
    "viewer",
];

/// Domain errors returned by team membership administration operations.
#[derive(Debug, Error)]
pub enum MemberError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    Conflict(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

/// Request input for granting or inviting a tenant member.
#[derive(Debug, Default, Deserialize)]
pub struct GrantMemberInput {
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub allowed_companies: Vec<CompanyCode>,
    #[serde(default)]
    pub allowed_plants: Vec<PlantId>,
}

/// Request input for updating an existing tenant member's roles, scopes, or active status.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateMemberInput {
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub allowed_companies: Option<Vec<CompanyCode>>,
    #[serde(default)]
    pub allowed_plants: Option<Vec<PlantId>>,
    #[serde(default)]
    pub is_active: Option<bool>,
}

/// Serialized view of one tenant workspace member.
#[derive(Debug, Clone, Serialize)]
pub struct TenantMemberView {
    pub user_id: String,
    pub email: String,
    pub display_name: String,
    pub is_active: bool,
    pub created_at: String,
    pub role: &'static str,
    pub roles: Vec<Role>,
    pub role_labels: Vec<&'static str>,
    pub allowed_companies: Vec<CompanyCode>,
    pub allowed_plants: Vec<PlantId>,
    pub is_local_owner: bool,
}

/// Outcome of inviting or granting a tenant member.
#[derive(Debug, Clone, Serialize)]
pub struct GrantMemberOutcome {
    pub member: TenantMemberView,
    pub created_user: bool,
    pub temporary_password_generated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invitation: Option<String>,
}

/// Parses one friendly or canonical role string.
pub fn parse_member_role(raw: &str) -> Result<Role, MemberError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "admin" | "administrator" => Ok(Role::Admin),
        "engineer" | "engineering" => Ok(Role::Engineer),
        "buyer" | "procurement" => Ok(Role::Buyer),
        "planner" | "planning" => Ok(Role::Planner),
        "warehouse" | "warehouse_operator" | "receiving" => Ok(Role::WarehouseOperator),
        "operator" | "manufacturing" | "shop_floor_operator" | "production" => {
            Ok(Role::ShopFloorOperator)
        }
        "sales" | "sales_rep" => Ok(Role::SalesRep),
        "cashier" | "counter_clerk" | "clerk" => Ok(Role::Cashier),
        "accountant" | "finance" | "controller" => Ok(Role::Accountant),
        "quality" | "qa" | "quality_inspector" => Ok(Role::QualityInspector),
        "viewer" | "auditor" | "read_only" => Ok(Role::Auditor),
        "agent" => Ok(Role::Agent),
        other => Err(MemberError::Validation(format!(
            "unsupported team role '{other}'"
        ))),
    }
}

/// Parses a deduplicated, non-empty role list from an optional single role and role array.
pub fn parse_member_roles(
    single: Option<&str>,
    many: &[String],
) -> Result<Vec<Role>, MemberError> {
    let mut parsed = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in single.into_iter().chain(many.iter().map(String::as_str)) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let role = parse_member_role(trimmed)?;
        if seen.insert(role) {
            parsed.push(role);
        }
    }
    if parsed.is_empty() {
        return Err(MemberError::Validation(
            "Please select at least one role for this team member".into(),
        ));
    }
    Ok(parsed)
}

/// Maps a canonical [`Role`] to its friendly label.
pub fn format_friendly_role(role: Role) -> &'static str {
    match role {
        Role::Admin => "admin",
        Role::Engineer => "engineer",
        Role::QualityInspector => "quality",
        Role::Planner => "planner",
        Role::Buyer => "buyer",
        Role::Accountant => "accountant",
        Role::SalesRep => "sales_rep",
        Role::Cashier => "cashier",
        Role::ShopFloorOperator => "operator",
        Role::WarehouseOperator => "warehouse_operator",
        Role::Auditor => "viewer",
        Role::Agent => "agent",
    }
}

struct MemberViewInput {
    user_id: String,
    email: String,
    display_name: String,
    is_active: bool,
    created_at: String,
    roles: Vec<Role>,
    allowed_companies: Vec<CompanyCode>,
    allowed_plants: Vec<PlantId>,
    is_local_owner: bool,
}

fn build_member_view(input: MemberViewInput) -> TenantMemberView {
    let role = input
        .roles
        .first()
        .copied()
        .map(format_friendly_role)
        .unwrap_or("viewer");
    let role_labels = input
        .roles
        .iter()
        .copied()
        .map(format_friendly_role)
        .collect();
    TenantMemberView {
        user_id: input.user_id,
        email: input.email,
        display_name: input.display_name,
        is_active: input.is_active,
        created_at: input.created_at,
        role,
        roles: input.roles,
        role_labels,
        allowed_companies: input.allowed_companies,
        allowed_plants: input.allowed_plants,
        is_local_owner: input.is_local_owner,
    }
}

impl AuthService {
    fn is_local_owner_id(&self, user_id: &str) -> bool {
        matches!(
            self.mode(),
            AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == user_id
        )
    }

    fn count_other_active_admins(
        &self,
        tenant_slug: &str,
        excluded_user_id: &str,
    ) -> Result<usize, MemberError> {
        let all = self.list_tenant_member_views(tenant_slug)?;
        Ok(all
            .iter()
            .filter(|m| {
                m.user_id != excluded_user_id && m.is_active && m.roles.contains(&Role::Admin)
            })
            .count())
    }

    /// Lists all members of `tenant_slug`, including the implicit local owner in single-owner mode.
    pub fn list_tenant_member_views(
        &self,
        tenant_slug: &str,
    ) -> Result<Vec<TenantMemberView>, MemberError> {
        let rows = self.store().list_tenant_members(tenant_slug)?;
        let mut members = Vec::with_capacity(rows.len() + 1);
        let mut seen = BTreeSet::new();
        for row in rows {
            let is_local_owner = self.is_local_owner_id(&row.user.user_id);
            seen.insert(row.user.user_id.clone());
            members.push(build_member_view(MemberViewInput {
                user_id: row.user.user_id,
                email: row.user.email,
                display_name: row.user.display_name,
                is_active: row.user.is_active,
                created_at: row.user.created_at.to_rfc3339(),
                roles: row.membership.roles,
                allowed_companies: row.membership.allowed_companies,
                allowed_plants: row.membership.allowed_plants,
                is_local_owner,
            }));
        }
        if let AuthMode::LocalSingleOwner { owner_user_id, .. } = self.mode()
            && !seen.contains(owner_user_id)
        {
            let (email, display_name, is_active, created_at) =
                match self.store().get_user_by_id(owner_user_id)? {
                    Some(u) => (u.email, u.display_name, u.is_active, u.created_at.to_rfc3339()),
                    None => (
                        format!("{owner_user_id}@local.bomcad"),
                        String::new(),
                        true,
                        Utc::now().to_rfc3339(),
                    ),
                };
            members.insert(
                0,
                build_member_view(MemberViewInput {
                    user_id: owner_user_id.clone(),
                    email,
                    display_name,
                    is_active,
                    created_at,
                    roles: vec![Role::Admin],
                    allowed_companies: Vec::new(),
                    allowed_plants: Vec::new(),
                    is_local_owner: true,
                }),
            );
        }
        Ok(members)
    }

    /// Loads one tenant member view by `user_id`, failing with [`MemberError::NotFound`] if absent.
    pub fn get_tenant_member_view(
        &self,
        tenant_slug: &str,
        user_id: &str,
    ) -> Result<TenantMemberView, MemberError> {
        self.list_tenant_member_views(tenant_slug)?
            .into_iter()
            .find(|m| m.user_id == user_id)
            .ok_or_else(|| {
                MemberError::NotFound(format!(
                    "user '{user_id}' is not a member of '{tenant_slug}'"
                ))
            })
    }

    /// Grants membership to an existing user or creates and invites a new user by email.
    pub fn invite_or_grant_member(
        &self,
        tenant_slug: &str,
        input: GrantMemberInput,
    ) -> Result<GrantMemberOutcome, MemberError> {
        let roles = parse_member_roles(input.role.as_deref(), &input.roles)?;
        let hosted = self.store().hosted_owner().is_some();
        if hosted && input.password.is_some() {
            return Err(MemberError::Validation(
                "Invite your teammate to choose their own password.".into(),
            ));
        }
        let mut created_user = false;
        let mut temporary_password_generated = false;

        let user = if let Some(uid) = input
            .user_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.store()
                .get_user_by_id(uid)?
                .ok_or_else(|| MemberError::NotFound(format!("user '{uid}' not found")))?
        } else if let Some(raw_email) = input
            .email
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let normalized_email = normalize_email(raw_email)?;
            match self.store().get_user_by_email(&normalized_email)? {
                Some(existing) => existing,
                None => {
                    let display_name = input
                        .display_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| {
                            normalized_email
                                .split('@')
                                .next()
                                .unwrap_or("Team Member")
                                .to_string()
                        });
                    let password = match input
                        .password
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(pw) => pw.to_string(),
                        None if hosted => {
                            temporary_password_generated = true;
                            generate_random_token("invite_")
                        }
                        None => {
                            return Err(MemberError::Validation(
                                "This person has no account yet. Enter a password or ask them to create an account on this server first.".into(),
                            ));
                        }
                    };
                    created_user = true;
                    self.register_user(&normalized_email, &display_name, &password)?
                }
            }
        } else {
            return Err(MemberError::Validation(
                "granting membership requires either user_id or email".into(),
            ));
        };

        let membership = self.grant_membership(
            &user.user_id,
            tenant_slug,
            roles,
            input.allowed_companies,
            input.allowed_plants,
        )?;

        let is_local_owner = self.is_local_owner_id(&user.user_id);
        let member = build_member_view(MemberViewInput {
            user_id: user.user_id,
            email: user.email,
            display_name: user.display_name,
            is_active: user.is_active,
            created_at: user.created_at.to_rfc3339(),
            roles: membership.roles,
            allowed_companies: membership.allowed_companies,
            allowed_plants: membership.allowed_plants,
            is_local_owner,
        });
        let invitation = if hosted && created_user {
            Some(self.store().issue_link(&member.email)?)
        } else {
            None
        };
        Ok(GrantMemberOutcome {
            invitation,
            member,
            created_user,
            temporary_password_generated,
        })
    }

    /// Updates a tenant member's roles, company/plant scopes, and active flag, persisting active
    /// status changes to [`crate::AuthStore`] and enforcing local-owner and last-admin invariants.
    pub fn update_tenant_member(
        &self,
        tenant_slug: &str,
        user_id: &str,
        input: UpdateMemberInput,
    ) -> Result<TenantMemberView, MemberError> {
        let user = self
            .store()
            .get_user_by_id(user_id)?
            .ok_or_else(|| MemberError::NotFound(format!("Team member '{user_id}' not found")))?;
        let is_local_owner = self.is_local_owner_id(user_id);
        let existing = self.store().get_membership(user_id, tenant_slug)?;
        if existing.is_none() && !is_local_owner {
            return Err(MemberError::NotFound(format!(
                "Team member '{user_id}' is not a member of workspace '{tenant_slug}'"
            )));
        }
        let current_roles = existing
            .as_ref()
            .map(|m| m.roles.clone())
            .unwrap_or_else(|| vec![Role::Admin]);
        let next_roles = if input.role.is_some() || !input.roles.is_empty() {
            parse_member_roles(input.role.as_deref(), &input.roles)?
        } else {
            current_roles.clone()
        };
        let currently_admin = current_roles.contains(&Role::Admin) || is_local_owner;
        let next_is_admin = next_roles.contains(&Role::Admin);
        let next_is_active = input.is_active.unwrap_or(user.is_active);
        if is_local_owner && (!next_is_admin || !next_is_active) {
            return Err(MemberError::Conflict(
                "Cannot remove Admin access from the local workspace owner".into(),
            ));
        }
        if currently_admin
            && (!next_is_admin || !next_is_active)
            && self.count_other_active_admins(tenant_slug, user_id)? == 0
        {
            return Err(MemberError::Conflict(
                "Cannot demote or deactivate the last active workspace administrator".into(),
            ));
        }
        let allowed_companies = input.allowed_companies.unwrap_or_else(|| {
            existing
                .as_ref()
                .map(|m| m.allowed_companies.clone())
                .unwrap_or_default()
        });
        let allowed_plants = input.allowed_plants.unwrap_or_else(|| {
            existing
                .as_ref()
                .map(|m| m.allowed_plants.clone())
                .unwrap_or_default()
        });
        let membership = self.grant_membership(
            user_id,
            tenant_slug,
            next_roles,
            allowed_companies,
            allowed_plants,
        )?;
        if let Some(active) = input.is_active
            && active != user.is_active
        {
            self.store().set_user_active(user_id, active)?;
        }
        let refreshed_active = self
            .store()
            .get_user_by_id(user_id)?
            .map(|u| u.is_active)
            .unwrap_or(next_is_active);
        Ok(build_member_view(MemberViewInput {
            user_id: user.user_id,
            email: user.email,
            display_name: user.display_name,
            is_active: refreshed_active,
            created_at: user.created_at.to_rfc3339(),
            roles: membership.roles,
            allowed_companies: membership.allowed_companies,
            allowed_plants: membership.allowed_plants,
            is_local_owner,
        }))
    }

    /// Revokes `user_id` from `tenant_slug` after checking local-owner and last-admin invariants.
    pub fn revoke_tenant_member(
        &self,
        tenant_slug: &str,
        user_id: &str,
    ) -> Result<bool, MemberError> {
        if self.is_local_owner_id(user_id) {
            return Err(MemberError::Conflict(
                "Cannot remove the local workspace owner".into(),
            ));
        }
        let all = self.list_tenant_member_views(tenant_slug)?;
        let target_is_admin = all
            .iter()
            .find(|m| m.user_id == user_id)
            .is_some_and(|m| m.roles.contains(&Role::Admin));
        if target_is_admin && self.count_other_active_admins(tenant_slug, user_id)? == 0 {
            return Err(MemberError::Conflict(
                "Cannot remove the last active workspace administrator".into(),
            ));
        }
        Ok(self.revoke_membership(user_id, tenant_slug)?)
    }
}
