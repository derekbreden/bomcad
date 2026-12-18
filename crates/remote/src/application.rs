//! Desktop-authorized project application grants for paired remote devices.
//!
//! Grants bind a paired device's live connection to an open Mac project workspace and enforce
//! non-administrator roles without storing persistent credentials on the remote device.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Weak,
};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApplicationScope {
    pub operations: Option<String>,
    pub books: Option<String>,
    pub vault: Option<String>,
    pub companies: Vec<String>,
    pub plants: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApplicationSummary {
    pub device_id: String,
    pub connection_id: String,
    pub project: String,
    pub scope: ApplicationScope,
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && !id.contains("..")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-. ".contains(&c))
        && id.trim() == id
}

fn safe_path_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && !id.contains("..")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
}

/// Inspects existing tenant choices under an open workspace root without creating files.
pub fn application_choices(root: &Path) -> Value {
    let mut vaults = Vec::new();
    let tenants_dir = root.join(".bomcad").join("tenants");
    if tenants_dir.canonicalize().ok().as_ref() == Some(&tenants_dir)
        && let Ok(entries) = fs::read_dir(&tenants_dir)
    {
        for entry in entries.flatten() {
            let Ok(slug) = entry.file_name().into_string() else {
                continue;
            };
            if !safe_path_id(&slug) || slug.starts_with('.') {
                continue;
            }
            let dir = tenants_dir.join(&slug);
            if dir.canonicalize().ok().as_ref() == Some(&dir)
                && dir.join("workspace.sqlite").is_file()
            {
                vaults.push(json!({
                    "slug": slug,
                    "company_name": slug,
                }));
            }
        }
    }
    vaults.sort_by_cached_key(|v| v["slug"].as_str().unwrap_or_default().to_owned());
    json!({
        "vaults": vaults,
        "companies": [],
        "plants": [],
    })
}

pub(crate) struct Grant {
    pub summary: ApplicationSummary,
    root: PathBuf,
    open: Weak<()>,
}

impl Grant {
    pub fn new(summary: ApplicationSummary, project: (&Path, Weak<()>)) -> Result<Self> {
        let scope = &summary.scope;
        let (root, open) = project;
        let canonical = root.canonicalize()?;
        ensure!(
            canonical == root
                && canonical.is_dir()
                && !canonical.join("books-company.json").exists(),
            "Choose the open project workspace."
        );
        ensure!(
            scope.operations.is_some() || scope.books.is_some(),
            "Select the access to share."
        );
        ensure!(
            matches!(
                scope.operations.as_deref(),
                None | Some(
                    "auditor"
                        | "buyer"
                        | "warehouse"
                        | "shop_floor"
                        | "planner"
                        | "sales"
                        | "quality"
                        | "engineer"
                        | "accountant"
                )
            ),
            "Select a non-administrator role."
        );
        ensure!(
            matches!(
                scope.books.as_deref(),
                None | Some("auditor" | "accountant")
            ) && scope.books.is_some() == scope.vault.is_some(),
            "Choose one company for Books."
        );
        ensure!(
            scope.companies.iter().all(|code| safe_id(code)),
            "Choose valid company codes."
        );
        ensure!(
            scope.plants.iter().all(|id| safe_id(id)),
            "Choose valid plant identifiers."
        );
        if let Some(slug) = &scope.vault {
            ensure!(
                safe_path_id(slug) && !slug.starts_with('.'),
                "Select a valid tenant identifier."
            );
        }
        Ok(Self {
            summary,
            root: canonical,
            open,
        })
    }

    pub fn active(&self) -> bool {
        self.open.strong_count() > 0 && self.root.canonicalize().ok().as_ref() == Some(&self.root)
    }

    pub fn access(&self) -> Value {
        let mut access = json!(self.summary.scope);
        access["available_companies"] = json!(self.summary.scope.companies);
        access
    }
}

#[cfg(test)]
mod tests;
