//! One hosted company, its invited members and the days someone opened it.
use super::{AuthStore, generate_random_token, hash_password, normalize_email, sha256_hex};
use bomcad_erp_core::{ErpError, ErpResult};
use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

impl AuthStore {
    pub fn configure_hosting(&mut self, owner: &str) -> ErpResult<()> {
        let email = normalize_email(owner)?;
        let conn = self.lock_conn()?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS hosted_company (
                id INTEGER PRIMARY KEY CHECK(id=1), owner TEXT NOT NULL,
                first_day TEXT, last_day TEXT
             );
             CREATE TABLE IF NOT EXISTS access_links (
                email TEXT PRIMARY KEY, digest TEXT UNIQUE NOT NULL, expires INTEGER NOT NULL
             );",
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO hosted_company(id,owner) VALUES(1,?1)",
            [&email],
        )?;
        let recorded: String =
            conn.query_row("SELECT owner FROM hosted_company WHERE id=1", [], |r| {
                r.get(0)
            })?;
        if recorded != email {
            return Err(ErpError::Validation(
                "This workspace belongs to another hosted owner.".into(),
            ));
        }
        drop(conn);
        self.hosted_owner = Some(email);
        Ok(())
    }

    pub fn is_hosted_workspace(&self) -> ErpResult<bool> {
        Ok(self.lock_conn()?.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='hosted_company')",[],|r|r.get(0))?)
    }

    pub fn hosted_owner(&self) -> Option<&str> {
        self.hosted_owner.as_deref()
    }

    pub fn record_open(&self) -> ErpResult<()> {
        if self.hosted_owner.is_some() {
            self.lock_conn()?.execute(
                "UPDATE hosted_company SET first_day=coalesce(first_day,date('now')),last_day=date('now')
                 WHERE id=1 AND last_day IS NOT date('now')",[]
            )?;
        }
        Ok(())
    }

    pub fn activity(&self) -> ErpResult<(Option<String>, Option<String>)> {
        Ok(self.lock_conn()?.query_row(
            "SELECT first_day,last_day FROM hosted_company WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    /// The operator can admit the first owner or issue recovery for a verified member.
    pub fn issue_link(&self, address: &str) -> ErpResult<String> {
        let email = normalize_email(address)?;
        let owner = self
            .hosted_owner()
            .ok_or_else(|| ErpError::Validation("Hosting is off.".into()))?;
        let conn = self.lock_conn()?;
        let eligible: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE email=?1 AND is_active=1
             AND (email=?2 OR EXISTS(SELECT 1 FROM memberships WHERE user_id=users.user_id)))
             OR (?1=?2 AND NOT EXISTS(SELECT 1 FROM users WHERE email=?2))",
            params![email, owner],
            |r| r.get(0),
        )?;
        if !eligible {
            return Err(ErpError::Validation(
                "Choose the owner or an active member.".into(),
            ));
        }
        let token = generate_random_token("join_");
        conn.execute("INSERT OR REPLACE INTO access_links(email,digest,expires) VALUES(?1,?2,unixepoch()+3600)",
            params![email,sha256_hex(&token)])?;
        Ok(token)
    }

    pub fn accept_link(
        &self,
        address: &str,
        name: &str,
        password: &str,
        token: &str,
    ) -> ErpResult<()> {
        let denied = || {
            ErpError::Validation(
                "This link has expired or belongs to another email. Ask for a new one.".into(),
            )
        };
        let owner = self.hosted_owner().ok_or_else(denied)?;
        let email = normalize_email(address)?;
        if name.trim().is_empty() || name.len() > 160 || token.len() != 69 {
            return Err(denied());
        }
        let digest = sha256_hex(token);
        let mut conn = self.lock_conn()?;
        let valid:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM access_links WHERE email=?1 AND digest=?2 AND expires>unixepoch())",params![email,digest],|r|r.get(0))?;
        if !valid {
            return Err(denied());
        }
        let hash = hash_password(password)?;
        let tx = conn.transaction()?;
        if tx.execute(
            "DELETE FROM access_links WHERE email=?1 AND digest=?2 AND expires>unixepoch()",
            params![email, digest],
        )? != 1
        {
            return Err(denied());
        }
        let existing: Option<String> = tx
            .query_row(
                "SELECT user_id FROM users WHERE email=?1 AND is_active=1 AND
            (email=?2 OR EXISTS(SELECT 1 FROM memberships WHERE user_id=users.user_id))",
                params![email, owner],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            tx.execute(
                "UPDATE users SET display_name=?1,password_hash=?2 WHERE user_id=?3",
                params![name.trim(), hash, id],
            )?;
            tx.execute("UPDATE sessions SET revoked=1 WHERE user_id=?1", [&id])?;
            tx.execute("UPDATE api_tokens SET revoked=1 WHERE user_id=?1", [&id])?;
        } else if email == owner {
            tx.execute("INSERT INTO users(user_id,email,display_name,password_hash,is_active,created_at) VALUES(?1,?2,?3,?4,1,?5)",
                params![Uuid::now_v7().to_string(),email,name.trim(),hash,Utc::now().to_rfc3339()])?;
        } else {
            return Err(denied());
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invitation_is_bound_to_email_expires_and_recovery_revokes_sessions() {
        let mut store = AuthStore::open_in_memory().unwrap();
        let email = "owner@example.org";
        store.configure_hosting(email).unwrap();
        assert!(store.issue_link("other@example.org").is_err());
        let link = store.issue_link(email).unwrap();
        let password = "personal password for this sample";
        assert!(
            store
                .accept_link("other@example.org", "Alex", password, &link)
                .is_err()
        );
        store.accept_link(email, "Alex", password, &link).unwrap();
        assert!(store.accept_link(email, "Alex", password, &link).is_err());
        let user = store.get_user_by_email(email).unwrap().unwrap();
        store
            .insert_session(
                &user.user_id,
                "old session",
                Utc::now() + chrono::Duration::hours(1),
            )
            .unwrap();
        let stale = store.issue_link(email).unwrap();
        store
            .lock_conn()
            .unwrap()
            .execute("UPDATE access_links SET expires=0", [])
            .unwrap();
        assert!(store.accept_link(email, "Alex", password, &stale).is_err());
        store
            .accept_link(
                email,
                "Alex",
                "a different long password",
                &store.issue_link(email).unwrap(),
            )
            .unwrap();
        assert!(
            store
                .find_session_by_token("old session")
                .unwrap()
                .is_none_or(|s| s.revoked)
        );
        assert_eq!(store.activity().unwrap(), (None, None));
        store.record_open().unwrap();
        let (first, last) = store.activity().unwrap();
        assert!(first.is_some());
        assert_eq!(first, last);
    }
}
