use super::{AuthedSession, ClientOutbound, RemoteManager, SharedState};
use crate::{ApplicationScope, ApplicationSummary, api::ApiError, application::Grant};
use anyhow::{Result, anyhow, ensure};
use bomcad_server::AppState;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

impl RemoteManager {
    /// Only the Mac initiates or changes a grant. The connection identifier
    /// binds the confirmation to the live session shown in Remote Access.
    pub fn grant_application(
        &self,
        device_id: &str,
        connection_id: &str,
        project: &str,
        state: AppState,
        scope: ApplicationScope,
    ) -> Result<()> {
        let (root, lifetime) = self
            .open_projects
            .live_project(project)
            .ok_or_else(|| anyhow!("Open this project on the Mac first."))?;
        let grant = Grant::new(
            ApplicationSummary {
                device_id: device_id.into(),
                connection_id: connection_id.into(),
                project: project.into(),
                scope,
            },
            state,
            (&root, lifetime),
        )?;
        self.set_application(device_id, connection_id, project, Some(Arc::new(grant)))
    }

    pub fn revoke_application(
        &self,
        device_id: &str,
        connection_id: &str,
        project: &str,
    ) -> Result<()> {
        self.set_application(device_id, connection_id, project, None)
    }

    fn set_application(
        &self,
        device_id: &str,
        connection_id: &str,
        project: &str,
        grant: Option<Arc<Grant>>,
    ) -> Result<()> {
        let shared = self.require_shared_in(None)?;
        let (label, action) = {
            let mut clients = shared
                .clients
                .lock()
                .map_err(|_| anyhow!("Remote Access is unavailable."))?;
            if grant.is_some() {
                ensure!(
                    !clients.values().any(|slot| {
                        slot.connection_id != connection_id
                            && slot
                                .authed
                                .as_ref()
                                .is_some_and(|session| session.device_id == device_id)
                            && slot.applications.values().any(|g| g.active())
                    }),
                    "This device already has an active connection. Review its permissions first."
                );
            }
            let slot = clients
                .values_mut()
                .find(|slot| {
                    slot.connection_id == connection_id
                        && slot
                            .authed
                            .as_ref()
                            .is_some_and(|session| session.device_id == device_id)
                })
                .ok_or_else(|| {
                    anyhow!("This device disconnected. Review the current connection.")
                })?;
            let label = slot.authed.as_ref().unwrap().label.clone();
            let action = if let Some(grant) = grant {
                ensure!(grant.active(), "The project has closed.");
                slot.applications.insert(project.to_owned(), grant);
                "Shared project access"
            } else {
                slot.applications.remove(project);
                "Removed project access"
            };
            let _ = slot.out_tx.send(ClientOutbound::PushEvent(
                json!({"event":"app.changed", "project":project}),
            ));
            (label, action)
        };
        shared.emit_activity(device_id, &label, "access", action, true);
        shared.emit_changed();
        Ok(())
    }
}

impl SharedState {
    pub(super) fn expire_applications(&self) {
        let mut expired = false;
        {
            let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            for slot in clients.values_mut() {
                slot.applications.retain(|project, grant| {
                    if grant.active() {
                        return true;
                    }
                    expired = true;
                    let _ = slot.out_tx.send(ClientOutbound::PushEvent(
                        json!({"event":"app.changed", "project":project}),
                    ));
                    false
                });
            }
        }
        if expired {
            self.emit_changed();
        }
    }

    fn application(
        &self,
        cid: u32,
        out: &UnboundedSender<ClientOutbound>,
        session: &AuthedSession,
        project: &str,
    ) -> Option<Arc<Grant>> {
        let clients = self.clients.lock().ok()?;
        let slot = clients.get(&cid)?;
        if !slot.out_tx.same_channel(out) || slot.authed.as_ref()?.device_id != session.device_id {
            return None;
        }
        slot.applications
            .get(project)
            .filter(|g| g.active())
            .cloned()
    }

    pub(super) async fn application_call(
        self: &Arc<Self>,
        cid: u32,
        out: &UnboundedSender<ClientOutbound>,
        session: &AuthedSession,
        method: &str,
        params: Value,
    ) -> Result<Value, ApiError> {
        let denied = || {
            ApiError::new(
                "forbidden",
                "Ask the Mac to share this project with this device.",
            )
        };
        let project = params["project"]
            .as_str()
            .filter(|p| !p.is_empty())
            .ok_or_else(denied)?
            .to_owned();
        let current = || self.application(cid, out, session, &project);
        if method == "app.access" {
            if params.as_object().is_none_or(|obj| obj.len() != 1)
                || !self.open_projects.contains(&project)
            {
                return Err(denied());
            }
            return Ok(current().map_or_else(
                || {
                    let mut empty = json!(ApplicationScope::default());
                    empty["available_companies"] = json!([]);
                    empty["revisions"] = json!(false);
                    empty
                },
                |g| g.access(),
            ));
        }
        let grant = current().ok_or_else(denied)?;
        let expected = grant.clone();
        let shared = self.clone();
        let connection = out.clone();
        let client = session.clone();
        let handle = tokio::runtime::Handle::current();
        let action = params["method"].as_str().unwrap_or_default().to_owned();
        let result = tokio::task::spawn_blocking(move || {
            if !shared
                .application(cid, &connection, &client, &grant.summary.project)
                .is_some_and(|g| Arc::ptr_eq(&g, &grant))
            {
                return Err(denied());
            }
            handle.block_on(grant.request(params, &shared.mutations))
        })
        .await
        .map_err(|_| ApiError::new("internal", "Project request failed."))?;
        if !current().is_some_and(|g| Arc::ptr_eq(&g, &expected)) {
            return Err(denied());
        }
        if action == "POST" {
            let ok = result.as_ref().is_ok_and(|v| {
                v["status"]
                    .as_u64()
                    .is_some_and(|s| (200..300).contains(&s))
            });
            self.emit_activity(
                &session.device_id,
                &session.label,
                "request",
                "Project request",
                ok,
            );
        }
        result
    }
}
