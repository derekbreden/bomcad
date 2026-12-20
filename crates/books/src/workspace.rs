//! A company's books inside its workspace.
//!
//! Every Books event lives in the workspace's [`TenantDb`]. The files a person attaches to the
//! books (receipts, original invoices, visit photos) live content-addressed in an attachments
//! folder beside it.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use bomcad_erp_core::{CompanyCode, Currency, ErpError, ErpResult, EventEnvelope};
use bomcad_master::{BusinessProfile, CompanyRecord, MasterStore};
use bomcad_platform_db::TenantDb;

/// Frozen point-in-time snapshot of a [`BooksWorkspace`]; removes its temp directory on drop.
pub struct WorkspaceSnapshot {
    pub workspace: BooksWorkspace,
    dir: PathBuf,
}

impl Drop for WorkspaceSnapshot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// The company the books belong to, as its company record describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanyDetails {
    pub company_code: CompanyCode,
    pub legal_name: String,
    pub currency: Currency,
    pub fiscal_year_start_month: u8,
    pub tax_id: Option<String>,
    pub street: Option<String>,
    pub city: Option<String>,
    pub state: Option<String>,
    pub postal_code: Option<String>,
    pub country_iso2: String,
}

impl CompanyDetails {
    fn from_record(record: CompanyRecord) -> Self {
        let filled = |s: &str| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        };
        Self {
            tax_id: filled(&record.tax_id),
            street: filled(&record.street),
            city: filled(&record.city),
            state: filled(&record.state),
            postal_code: filled(&record.postal_code),
            country_iso2: country(&record.country_iso2),
            company_code: record.company_code,
            legal_name: record.legal_name,
            currency: record.base_currency,
            fiscal_year_start_month: record.fiscal_year_start_month.clamp(1, 12),
        }
    }

    /// A company with no record yet: named by its code, in dollars, with a calendar year.
    fn unrecorded(company: &CompanyCode) -> Self {
        Self {
            company_code: company.clone(),
            legal_name: company.as_str().to_string(),
            currency: Currency::USD,
            fiscal_year_start_month: 1,
            tax_id: None,
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "US".to_string(),
        }
    }
}

fn country(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() { "US".to_string() } else { t.to_ascii_uppercase() }
}

/// A stored attachment: `<attachments>/<sha256>.bin` beside its `<sha256>.meta.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentMeta {
    pub attachment_id: String,
    pub sha256: String,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub relative_path: String,
    pub stored_at: DateTime<Utc>,
}

/// One company's books in a workspace: its events in the workspace's database and its attached
/// files in the workspace's attachments folder.
pub struct BooksWorkspace {
    db: Arc<TenantDb>,
    attachments_dir: PathBuf,
    details: CompanyDetails,
    business_profile: Option<BusinessProfile>,
}

impl BooksWorkspace {
    /// Opens `company`'s books in the workspace whose database is `db`, keeping attachments in
    /// `attachments_dir`. The company's details come from its company record. A company with no
    /// accounts yet gets the chart of `profile`, or of its record's business profile.
    pub fn open_on_tenant_db(
        db: Arc<TenantDb>,
        company: CompanyCode,
        attachments_dir: PathBuf,
        profile: Option<BusinessProfile>,
    ) -> ErpResult<Self> {
        let code = company.as_str().trim();
        if code.is_empty() {
            return Err(ErpError::Validation("Choose a company to open its books.".into()));
        }

        db.with_writer_tx(|tx| MasterStore::init_schema(tx))?;
        let record = db
            .with_reader(|conn| MasterStore::get::<CompanyRecord>(conn, code))?
            .map(|stored| stored.data);
        let business_profile = profile.or_else(|| record.as_ref().map(|r| r.business_profile));

        if let Some(profile) = business_profile {
            let has_accounts = db
                .with_reader(|conn| Ok(!MasterStore::list_accounts(conn, code, true)?.is_empty()))?;
            if !has_accounts {
                db.with_writer_tx(|tx| {
                    MasterStore::seed_coa_for_profile(tx, code, profile)?;
                    Ok(())
                })?;
            }
        }

        if !attachments_dir.exists() {
            fs::create_dir_all(&attachments_dir)?;
            set_private_dir_perms(&attachments_dir)?;
        }

        let details = match record {
            Some(record) => CompanyDetails::from_record(record),
            None => CompanyDetails::unrecorded(&CompanyCode::new(code)),
        };
        Ok(Self { db, attachments_dir, details, business_profile })
    }

    /// Opens `company`'s books without modifying schema, seeding accounts, or creating directories.
    pub fn open_read_only(db: Arc<TenantDb>, company: CompanyCode) -> ErpResult<Self> {
        let code = company.as_str().trim();
        if code.is_empty() {
            return Err(ErpError::Validation("Choose a company to open its books.".into()));
        }
        let record = db.with_reader(|conn| {
            let has_master: bool = conn
                .query_row(
                    "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'master_entities' LIMIT 1",
                    [],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if !has_master {
                return Ok(None);
            }
            Ok(MasterStore::get::<CompanyRecord>(conn, code)?.map(|stored| stored.data))
        })?;
        let business_profile = record.as_ref().map(|r| r.business_profile);
        let details = match record {
            Some(record) => CompanyDetails::from_record(record),
            None => CompanyDetails::unrecorded(&CompanyCode::new(code)),
        };
        let attachments_dir = db
            .path()
            .and_then(|p| p.parent())
            .map(|p| p.join("attachments"))
            .unwrap_or_else(|| PathBuf::from("attachments"));
        Ok(Self { db, attachments_dir, details, business_profile })
    }

    /// The workspace's database, which holds every Books event.
    pub fn store(&self) -> &TenantDb {
        &self.db
    }

    /// Captures a frozen, point-in-time read-only snapshot of this workspace via SQLite's online
    /// backup API so multi-query exports (CPA ZIP, IIF + stock layers) read one consistent
    /// ledger state even while other processes write concurrently.
    pub fn snapshot(&self) -> ErpResult<WorkspaceSnapshot> {
        let base_tmp = fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
        let dir = base_tmp.join(format!("bomcad-snap-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir)?;
        let snap_path = dir.join("snapshot.sqlite");
        if let Err(err) = self.db.snapshot_to(&snap_path) {
            let _ = fs::remove_dir_all(&dir);
            return Err(err);
        }
        let snap_db = match TenantDb::open_read_only(&snap_path) {
            Ok(db) => Arc::new(db),
            Err(err) => {
                let _ = fs::remove_dir_all(&dir);
                return Err(err);
            }
        };
        let workspace = BooksWorkspace {
            db: snap_db,
            attachments_dir: self.attachments_dir.clone(),
            details: self.details.clone(),
            business_profile: self.business_profile,
        };
        Ok(WorkspaceSnapshot { workspace, dir })
    }

    /// Prepare from a consistent view of the register, payments and bank matches.
    /// A concurrent write makes the database repeat the entire decision.
    pub(crate) fn post_events<T>(
        &self,
        prepare: impl Fn() -> ErpResult<(T, Vec<EventEnvelope>)>,
    ) -> ErpResult<T> {
        self.db.commit_from_snapshot(prepare, |tx, (result, events)| {
            let saved = TenantDb::append_events_in_tx(tx, &events)?;
            if saved.len() != events.len() {
                return Err(ErpError::Storage("A posting could not be saved in full.".into()));
            }
            Ok(result)
        })
    }

    pub fn company(&self) -> &CompanyCode {
        &self.details.company_code
    }

    pub fn company_details(&self) -> &CompanyDetails {
        &self.details
    }

    pub fn currency(&self) -> Currency {
        self.details.currency
    }

    pub fn business_profile(&self) -> Option<BusinessProfile> {
        self.business_profile
    }

    pub fn attachments_dir(&self) -> &Path {
        &self.attachments_dir
    }

    /// Stores attachment bytes as `<sha256>.bin`, so identical files share one copy.
    pub fn store_attachment(
        &self,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> ErpResult<AttachmentMeta> {
        let sha256 = sha256_hex(bytes);
        let dir = &self.attachments_dir;
        let full = dir.join(format!("{sha256}.bin"));
        let sidecar = dir.join(format!("{sha256}.meta.json"));

        fs::create_dir_all(dir)?;
        set_private_dir_perms(dir)?;

        match fs::read(&full) {
            Ok(existing) if existing == bytes => {}
            Ok(_) => write_attachment_file(&full, bytes)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                write_attachment_file(&full, bytes)?;
            }
            Err(err) => return Err(err.into()),
        }

        let meta = AttachmentMeta {
            attachment_id: attachment_id_from_sha256(&sha256),
            filename: sanitize_filename(filename),
            mime_type: if mime_type.trim().is_empty() {
                "application/octet-stream".to_string()
            } else {
                mime_type.trim().to_string()
            },
            size_bytes: bytes.len() as u64,
            relative_path: format!("attachments/{sha256}.bin"),
            stored_at: Utc::now(),
            sha256,
        };
        match fs::read(&sidecar) {
            Ok(existing) => {
                if let Ok(stored) = serde_json::from_slice::<AttachmentMeta>(&existing)
                    && stored.attachment_id == meta.attachment_id
                    && stored.sha256 == meta.sha256
                    && stored.size_bytes == meta.size_bytes
                {
                    return Ok(meta);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        write_attachment_file(&sidecar, &serde_json::to_vec_pretty(&meta)?)?;
        Ok(meta)
    }

    /// Reads a stored attachment by `attachment_id` (`att-<16 hex>`) or full `sha256`.
    pub fn read_attachment(&self, id_or_sha: &str) -> ErpResult<(AttachmentMeta, Vec<u8>)> {
        let needle = id_or_sha.trim();
        if needle.is_empty() || needle.contains('/') || needle.contains('\\') || needle.contains("..") {
            return Err(ErpError::Validation("invalid attachment identifier".into()));
        }
        let dir = &self.attachments_dir;
        if dir.is_dir() {
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                if !path.is_file()
                    || !path.file_name().and_then(|s| s.to_str()).is_some_and(|n| n.ends_with(".meta.json"))
                {
                    continue;
                }
                let Ok(meta) = serde_json::from_str::<AttachmentMeta>(&fs::read_to_string(&path)?) else {
                    continue;
                };
                if meta.attachment_id == needle || meta.sha256 == needle {
                    let bytes = fs::read(dir.join(format!("{}.bin", meta.sha256)))?;
                    let actual_sha = sha256_hex(&bytes);
                    if actual_sha != meta.sha256 {
                        return Err(ErpError::Validation(format!(
                            "attachment '{}' content hash mismatch: expected {}, got {}",
                            meta.attachment_id, meta.sha256, actual_sha
                        )));
                    }
                    if bytes.len() as u64 != meta.size_bytes {
                        return Err(ErpError::Validation(format!(
                            "attachment '{}' size mismatch: expected {} bytes, got {}",
                            meta.attachment_id,
                            meta.size_bytes,
                            bytes.len()
                        )));
                    }
                    let expected_id = attachment_id_from_sha256(&meta.sha256);
                    if meta.attachment_id != expected_id {
                        return Err(ErpError::Validation(format!(
                            "attachment '{}' metadata id does not match sha256 '{}'",
                            meta.attachment_id, meta.sha256
                        )));
                    }
                    return Ok((meta, bytes));
                }
            }
        }
        Err(ErpError::NotFound(format!("attachment '{needle}' not found")))
    }
}

fn write_attachment_file(path: &Path, bytes: &[u8]) -> ErpResult<()> {
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        set_private_file_perms(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

pub(crate) fn attachment_id_from_sha256(sha256: &str) -> String {
    format!("att-{}", &sha256[..16])
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn sanitize_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment.bin");
    let cleaned: String = base
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') { c } else { '_' })
        .collect();
    if cleaned.trim().is_empty() {
        "attachment.bin".to_string()
    } else {
        cleaned.trim().to_string()
    }
}

#[cfg(unix)]
fn set_private_dir_perms(path: &Path) -> ErpResult<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_private_dir_perms(_path: &Path) -> ErpResult<()> {
    Ok(())
}

#[cfg(unix)]
fn set_private_file_perms(path: &Path) -> ErpResult<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_private_file_perms(_path: &Path) -> ErpResult<()> {
    Ok(())
}

/// Books for the crate's own tests: a company in a new workspace, with the Books chart of
/// accounts.
#[cfg(test)]
pub(crate) mod testing {
    use std::path::Path;
    use std::sync::Arc;

    use bomcad_erp_core::ErpResult;
    use bomcad_master::{BusinessProfile, CompanyRecord, MasterStore, UpsertAccountInput};
    use bomcad_platform_db::TenantDb;

    use super::{BooksWorkspace, CompanyDetails};
    use crate::accounts::default_books_accounts;

    /// A company with `details`, its record and the Books chart of accounts in a new workspace
    /// under `dir`.
    pub(crate) fn books(dir: impl AsRef<Path>, details: CompanyDetails) -> ErpResult<BooksWorkspace> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)?;
        let db = Arc::new(TenantDb::open(dir.join("workspace.sqlite"))?);
        let record = CompanyRecord {
            company_code: details.company_code.clone(),
            legal_name: details.legal_name,
            business_profile: BusinessProfile::SmbGeneral,
            base_currency: details.currency,
            fiscal_year_start_month: details.fiscal_year_start_month,
            tax_id: details.tax_id.unwrap_or_default(),
            street: details.street.unwrap_or_default(),
            city: details.city.unwrap_or_default(),
            state: details.state.unwrap_or_default(),
            postal_code: details.postal_code.unwrap_or_default(),
            country_iso2: details.country_iso2,
            phone: None,
            email: None,
            website: None,
            remit_to_note: None,
            logo_base64: None,
            show_barcode: false,
            multi_entity_group_id: None,
        };
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &record)?;
            for account in default_books_accounts().into_values() {
                MasterStore::upsert_account(
                    tx,
                    &UpsertAccountInput {
                        code: account.code,
                        company: record.company_code.clone(),
                        name: account.name,
                        account_type: account.account_type,
                        parent_code: account.parent_code,
                        role: Some(account.role.to_master_role_str().to_string()),
                        tax_line_hint: account.tax_line_hint,
                        is_control: account.is_system,
                        is_active: account.active,
                    },
                )?;
            }
            Ok(())
        })?;
        BooksWorkspace::open_on_tenant_db(db, details.company_code, dir.join("attachments"), None)
    }

    /// `code` named `legal_name`, in dollars, with a calendar fiscal year and no address.
    pub(crate) fn company(code: &str, legal_name: &str) -> CompanyDetails {
        CompanyDetails {
            company_code: code.into(),
            legal_name: legal_name.to_string(),
            currency: bomcad_erp_core::Currency::USD,
            fiscal_year_start_month: 1,
            tax_id: None,
            street: None,
            city: None,
            state: None,
            postal_code: None,
            country_iso2: "US".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{AccountType, EventStore};
    use chrono::NaiveDate;
    use rust_decimal::Decimal;

    use crate::accounts::{
        AccountRole, CreateAccountV2Request, OpeningBalanceLine, OpeningBalanceRequest,
        build_finance_engine, create_account, load_accounts_catalog, record_opening_balances,
        resolve_account_by_role,
    };
    use crate::dispatch::dispatch_json;
    use crate::types::ActionSignOff;

    fn owner() -> ActionSignOff {
        ActionSignOff {
            confirmed: true,
            actor_id: Some("owner".into()),
            display_name: Some("Callahan Farms".into()),
            role: Some("Owner".into()),
        }
    }

    #[test]
    fn a_farm_s_books_use_its_chart_and_keep_custom_accounts_in_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
        let company = CompanyCode::new("CALLAHAN");
        let ws = BooksWorkspace::open_on_tenant_db(
            db.clone(),
            company.clone(),
            dir.path().join("attachments"),
            Some(BusinessProfile::AgFarm),
        )
        .unwrap();
        assert_eq!(ws.business_profile(), Some(BusinessProfile::AgFarm));
        assert!(dir.path().join("attachments").is_dir());

        for (role, fallback, expected) in [
            (AccountRole::Depreciation, "6520", "6140"),
            (AccountRole::Fuel, "6400", "6190"),
            (AccountRole::LoanInterest, "6550", "6215"),
            (AccountRole::OperatingLoc, "2310", "2510"),
        ] {
            assert_eq!(resolve_account_by_role(&ws, role, fallback).unwrap().as_str(), expected);
        }
        let catalog = load_accounts_catalog(&ws).unwrap();
        assert!(catalog[&bomcad_erp_core::AccountCode::from("2510")].role.is_reconcilable());

        create_account(
            &ws,
            CreateAccountV2Request {
                code: "6199".into(),
                name: "Crop Scouting & Agronomy".into(),
                account_type: AccountType::Expense,
                role: AccountRole::Expense,
                parent_code: None,
                tax_line_hint: Some("Schedule F Line 32 Other".into()),
                sign_off: owner(),
            },
        )
        .unwrap();
        let synced = db
            .with_reader(|conn| MasterStore::list_accounts(conn, company.as_str(), true))
            .unwrap();
        assert!(synced.iter().any(|a| a.code.as_str() == "6199"));
        let listed = dispatch_json(&ws, "books.accounts.list", serde_json::json!({})).unwrap();
        assert!(listed.as_array().unwrap().iter().any(|a| a["code"] == "6199"));

        let posted = record_opening_balances(
            &ws,
            OpeningBalanceRequest {
                entry_id: "OPEN-1".into(),
                date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                memo: "Opening".into(),
                lines: vec![
                    OpeningBalanceLine {
                        account: "1100".into(),
                        amount: Decimal::new(5000000, 2),
                        side: Some("debit".into()),
                    },
                    OpeningBalanceLine {
                        account: "3000".into(),
                        amount: Decimal::new(5000000, 2),
                        side: Some("credit".into()),
                    },
                ],
                sign_off: owner(),
            },
        )
        .unwrap();
        assert_eq!(posted.entry.id, "OPEN-OPEN-1");

        let reopened =
            BooksWorkspace::open_on_tenant_db(db, company, dir.path().join("attachments"), None).unwrap();
        let engine = build_finance_engine(&reopened).unwrap();
        let tb = engine
            .trial_balance(reopened.store(), reopened.company(), NaiveDate::from_ymd_opt(2026, 12, 31).unwrap())
            .unwrap();
        assert_eq!(tb.account_debit_minus_credit("1100"), Decimal::new(5000000, 2));
        assert!(reopened.store().latest_seq().unwrap() > 0);
    }

    #[test]
    fn a_company_s_record_names_its_books() {
        let dir = tempfile::tempdir().unwrap();
        let mut company = testing::company("PRAIRIE", "Prairie Supply LLC");
        company.tax_id = Some("47-1234567".into());
        company.city = Some(" York ".into());
        company.fiscal_year_start_month = 7;
        let ws = testing::books(dir.path(), company).unwrap();
        let details = ws.company_details();
        assert_eq!(details.legal_name, "Prairie Supply LLC");
        assert_eq!(details.tax_id.as_deref(), Some("47-1234567"));
        assert_eq!(details.city.as_deref(), Some("York"));
        assert_eq!(details.street, None);
        assert_eq!(details.fiscal_year_start_month, 7);
        assert_eq!(ws.currency(), Currency::USD);

        let unrecorded = BooksWorkspace::open_on_tenant_db(
            Arc::new(TenantDb::open_in_memory().unwrap()),
            CompanyCode::new("SOLO"),
            dir.path().join("solo"),
            None,
        )
        .unwrap();
        assert_eq!(unrecorded.company_details().legal_name, "SOLO");
        assert_eq!(unrecorded.business_profile(), None);
    }

    #[test]
    fn identical_attachments_share_one_file_and_read_back_by_id_or_hash() {
        let dir = tempfile::tempdir().unwrap();
        let ws = testing::books(dir.path(), testing::company("SHOP", "Shop")).unwrap();
        let first = ws.store_attachment("../receipt 1.pdf", "application/pdf", b"%PDF-1.7").unwrap();
        let again = ws.store_attachment("copy.pdf", "", b"%PDF-1.7").unwrap();
        assert_eq!(first.attachment_id, again.attachment_id);
        assert_eq!(first.filename, "receipt 1.pdf");
        assert_eq!(again.mime_type, "application/octet-stream");
        let bins = fs::read_dir(ws.attachments_dir())
            .unwrap()
            .filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "bin"))
            .count();
        assert_eq!(bins, 1);

        let (by_id, bytes) = ws.read_attachment(&first.attachment_id).unwrap();
        assert_eq!(bytes, b"%PDF-1.7");
        assert_eq!(ws.read_attachment(&by_id.sha256).unwrap().1, b"%PDF-1.7");
        assert!(ws.read_attachment("../workspace.sqlite").is_err());
        assert!(matches!(ws.read_attachment("att-0000000000000000"), Err(ErpError::NotFound(_))));
    }
}
