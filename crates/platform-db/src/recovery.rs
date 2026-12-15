//! Capture the whole workspace before the server opens a database with a new release.

use std::fs::{self, File};
use std::path::Path;

use bomcad_erp_core::{ErpError, ErpResult};
use rusqlite::{Connection, DatabaseName, OpenFlags};
use uuid::Uuid;

use crate::sqlite_pool::{
    reject_symlink_path, set_private_dir_perms, set_private_file_perms,
    validate_db_and_sidecars_no_symlink,
};

pub fn prepare_release(root: &Path, version: &str) -> ErpResult<()> {
    reject_symlink_path(root, "workspace")?;
    fs::create_dir_all(root)?;
    set_private_dir_perms(root)?;
    let recovery = root.join(".recovery");
    reject_symlink_path(&recovery, "recovery folder")?;
    fs::create_dir_all(&recovery)?;
    set_private_dir_perms(&recovery)?;
    let lock = recovery.join("lock");
    reject_symlink_path(&lock, "recovery lock")?;
    let guard = File::options()
        .create(true)
        .append(true)
        .read(true)
        .open(lock)?;
    guard.try_lock().map_err(|e| {
        ErpError::Storage(format!(
            "Another copy of Bomcad is preparing this workspace: {e}"
        ))
    })?;
    let marker = recovery.join("release");
    reject_symlink_path(&marker, "release marker")?;
    let previous = match fs::read_to_string(&marker) {
        Ok(v) if v.trim() == version => return Ok(()),
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };

    let id = Uuid::now_v7();
    if root.join("auth.sqlite").try_exists()? || root.join("tenants").try_exists()? {
        let staging = recovery.join(format!(".copy-{id}"));
        let result = (|| -> ErpResult<()> {
            copy_workspace(root, Path::new(""), &staging)?;
            if !previous.is_empty() {
                fs::create_dir(staging.join(".recovery"))?;
                fs::write(staging.join(".recovery/release"), previous)?;
            }
            fs::rename(&staging, recovery.join(format!("before-{id}")))?;
            Ok(())
        })();
        if let Err(err) = result {
            let _ = fs::remove_dir_all(&staging);
            return Err(ErpError::Storage(format!(
                "Could not save a recovery copy. Your company was left untouched. {err}"
            )));
        }
    }
    let next = recovery.join(format!(".release-{id}"));
    fs::write(&next, version)?;
    File::options().write(true).open(&next)?.sync_all()?;
    fs::rename(next, marker)?;
    Ok(())
}

fn copy_workspace(root: &Path, relative: &Path, dest: &Path) -> ErpResult<()> {
    fs::create_dir(dest)?;
    set_private_dir_perms(dest)?;
    for entry in fs::read_dir(root.join(relative))? {
        let entry = entry?;
        let name = entry.file_name();
        let rel = relative.join(&name);
        if rel == Path::new(".recovery") {
            continue;
        }
        let source = entry.path();
        let target = dest.join(&name);
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_workspace(root, &rel, &target)?;
            continue;
        }
        if !kind.is_file() {
            return Err(ErpError::Validation(
                "A workspace entry is a link or special file".into(),
            ));
        }
        let database = if relative.as_os_str().is_empty() {
            "auth.sqlite"
        } else if relative.parent() == Some(Path::new("tenants")) {
            "workspace.sqlite"
        } else {
            ""
        };
        if name == database {
            validate_db_and_sidecars_no_symlink(&source)?;
            let conn = Connection::open_with_flags(&source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            conn.backup(DatabaseName::Main, &target, None)?;
            let check = Connection::open_with_flags(&target, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let status: String = check.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
            if status != "ok" {
                return Err(ErpError::Storage(
                    "Recovery copy failed verification".into(),
                ));
            }
        } else if !database.is_empty()
            && ["-wal", "-shm", "-journal"]
                .iter()
                .any(|suffix| name == format!("{database}{suffix}").as_str())
        {
            continue;
        } else {
            let copied = fs::copy(&source, &target)?;
            if copied != entry.metadata()?.len() {
                return Err(ErpError::Storage(
                    "A file changed while saving a recovery copy".into(),
                ));
            }
        }
        set_private_file_perms(&target)?;
        File::options().write(true).open(&target)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_one_complete_set_before_open_including_uncheckpointed_rows() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        prepare_release(root, "1.0.0").unwrap();
        let company = root.join("tenants/farm");
        fs::create_dir_all(company.join("attachments")).unwrap();
        fs::write(company.join("attachments/check"), b"receipt").unwrap();
        fs::write(root.join(".vault_master.key"), b"test key").unwrap();
        let mut open = Vec::new();
        for path in [root.join("auth.sqlite"), company.join("workspace.sqlite")] {
            let db = Connection::open(path).unwrap();
            db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE totals(total); INSERT INTO totals VALUES(19860)").unwrap();
            open.push(db);
        }
        prepare_release(root, "1.1.0").unwrap();
        open[1].execute_batch("DELETE FROM totals").unwrap();
        prepare_release(root, "1.1.0").unwrap();
        let copies: Vec<_> = fs::read_dir(root.join(".recovery"))
            .unwrap()
            .flatten()
            .map(|x| x.path())
            .filter(|p| p.is_dir())
            .collect();
        assert_eq!(copies.len(), 1);
        let saved = &copies[0];
        for file in ["auth.sqlite", "tenants/farm/workspace.sqlite"] {
            let db = Connection::open(saved.join(file)).unwrap();
            let total: i64 = db
                .query_row("SELECT total FROM totals", [], |r| r.get(0))
                .unwrap();
            assert_eq!(total, 19860);
        }
        assert_eq!(
            fs::read(saved.join(".vault_master.key")).unwrap(),
            b"test key"
        );
        assert_eq!(
            fs::read(saved.join("tenants/farm/attachments/check")).unwrap(),
            b"receipt"
        );
        assert_eq!(
            fs::read_to_string(saved.join(".recovery/release")).unwrap(),
            "1.0.0"
        );
    }

    #[test]
    fn failed_copy_does_not_advance_the_release() {
        let dir = tempfile::tempdir().unwrap();
        prepare_release(dir.path(), "1.0.0").unwrap();
        let db = dir.path().join("auth.sqlite");
        fs::write(&db, b"not a database").unwrap();
        assert!(prepare_release(dir.path(), "1.1.0").is_err());
        assert_eq!(fs::read(db).unwrap(), b"not a database");
        assert_eq!(
            fs::read_to_string(dir.path().join(".recovery/release")).unwrap(),
            "1.0.0"
        );
    }
}
