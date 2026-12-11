use crate::materials::MaterialCatalog;
use crate::types::GuideDocument;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use walkdir::WalkDir;

const DOC_SIDECAR_SUFFIX: &str = ".pdf.json";

const RETIRED_OWNER_DOCUMENTS: [&str; 5] = [
    "quickstart-codex/quick-start-codex.pdf",
    "quickstart/quick-start.pdf",
    "quickstart-claude/quick-start-claude.pdf",
    "quickstart-codex/edge-study.pdf",
    "quickstart-codex/contour-alternates.pdf",
];

fn is_published_document(pdf_rel: &str) -> bool {
    if pdf_rel.starts_with("assembly/cards/") || pdf_rel.starts_with("hardware/assembly/cards/") {
        return false;
    }
    !RETIRED_OWNER_DOCUMENTS.contains(&pdf_rel)
}

#[derive(Debug, Deserialize)]
struct SidecarMeta {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    subtitle: Option<String>,
    #[serde(default)]
    pages: Option<u32>,
    #[serde(default)]
    cover: Option<String>,
    #[serde(default)]
    kind: Option<String>,
}

fn should_skip_dir(name: &str, path: &Path) -> bool {
    if name.starts_with('.')
        || matches!(
            name,
            "node_modules" | "target" | "__pycache__" | ".git" | ".cache"
        )
    {
        return true;
    }
    path.join(".retired").is_file()
}

fn slugify_id(rel_path: &str) -> String {
    rel_path
        .trim_end_matches(".pdf")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

fn humanize_stem(stem: &str) -> String {
    stem.replace(['_', '-'], " ")
        .split_whitespace()
        .map(|w| {
            let mut ch = w.chars();
            match ch.next() {
                None => String::new(),
                Some(first) => format!("{}{}", first.to_uppercase(), ch.as_str()),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Estimates page count of a raw PDF without external PDF libraries (fallback when no sidecar).
fn estimate_pdf_pages(bytes: &[u8]) -> u32 {
    // Count occurrences of `/Type /Page` (not `/Type /Pages`)
    let needle = b"/Type /Page";
    let mut count = 0u32;
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let next = bytes.get(i + needle.len()).copied().unwrap_or(b' ');
            if next != b's' && next != b'S' {
                count += 1;
            }
            i += needle.len();
        } else {
            i += 1;
        }
    }
    count.max(1)
}

/// Discovers shop guides and engineering drawings under `hardware_dir` (or project root for generic folders).
pub fn discover_guides(hardware_dir: &Path, catalog: &MaterialCatalog) -> Vec<GuideDocument> {
    // Map normalized PDF path -> (owner_material_id, explicit_kind)
    let mut doc_owners: HashMap<String, (String, Option<String>)> = HashMap::new();
    for mat in &catalog.materials {
        for doc in &mat.documents {
            let norm = doc.path.replace('\\', "/");
            let norm = norm.strip_prefix("hardware/").unwrap_or(&norm).to_string();
            doc_owners
                .entry(norm)
                .or_insert_with(|| (mat.id.clone(), doc.kind.clone()));
        }
    }

    let mut sidecar_docs: Vec<GuideDocument> = Vec::new();
    let mut raw_pdfs: Vec<(String, std::path::PathBuf)> = Vec::new();

    let walker = WalkDir::new(hardware_dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            if e.file_type().is_dir() {
                let name = e.file_name().to_str().unwrap_or("");
                return !should_skip_dir(name, e.path());
            }
            true
        });

    for entry in walker.flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_str().unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        let abs = entry.path();
        let Ok(rel_path) = abs.strip_prefix(hardware_dir) else {
            continue;
        };
        let rel = rel_path.to_string_lossy().replace('\\', "/");

        if rel.ends_with(DOC_SIDECAR_SUFFIX) {
            let pdf_rel = format!("{}.pdf", &rel[..rel.len() - DOC_SIDECAR_SUFFIX.len()]);
            if !is_published_document(&pdf_rel) {
                continue;
            }
            let pdf_abs = hardware_dir.join(&pdf_rel);
            let Ok(pdf_meta) = fs::metadata(&pdf_abs) else {
                continue;
            };
            let Ok(sidecar_text) = fs::read_to_string(abs) else {
                continue;
            };
            let Ok(meta) = serde_json::from_str::<SidecarMeta>(&sidecar_text) else {
                continue;
            };

            let stem = Path::new(&pdf_rel)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("document");
            let title = meta
                .title
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| humanize_stem(stem));
            let subtitle = meta.subtitle.unwrap_or_default();
            let pages = meta.pages.unwrap_or(0);

            let cover_path = meta.cover.as_deref().and_then(|cov| {
                let parent = Path::new(&pdf_rel).parent().unwrap_or(Path::new(""));
                let cov_abs = hardware_dir.join(parent).join(cov);
                cov_abs.is_file().then(|| cov_abs.to_string_lossy().to_string())
            });

            let (owner_material_id, mat_doc_kind) = match doc_owners.get(&pdf_rel) {
                Some((mid, k)) => (Some(mid.clone()), k.clone()),
                None => (None, None),
            };

            let is_drawing = meta.kind.as_deref() == Some("drawing")
                || meta.kind.as_deref() == Some("engineering-drawing")
                || mat_doc_kind.as_deref() == Some("engineering-drawing")
                || mat_doc_kind.as_deref() == Some("drawing")
                || pdf_rel.to_ascii_lowercase().ends_with("-drawing.pdf")
                || (cover_path.is_none()
                    && (pdf_rel.to_ascii_lowercase().contains("drawing")
                        || title.to_ascii_lowercase().contains("drawing")));

            sidecar_docs.push(GuideDocument {
                id: slugify_id(&pdf_rel),
                path: pdf_rel,
                absolute_path: pdf_abs.to_string_lossy().to_string(),
                title,
                subtitle,
                pages,
                kind: if is_drawing {
                    "drawing".to_string()
                } else {
                    "guide".to_string()
                },
                cover_path,
                bytes: pdf_meta.len(),
                owner_material_id,
            });
        } else if name.to_ascii_lowercase().ends_with(".pdf") && is_published_document(&rel) {
            raw_pdfs.push((rel, abs.to_path_buf()));
        }
    }

    // In generic folders without `.pdf.json` sidecars, expose all discovered PDFs directly.
    if sidecar_docs.is_empty() && !raw_pdfs.is_empty() {
        for (pdf_rel, pdf_abs) in raw_pdfs {
            let Ok(pdf_meta) = fs::metadata(&pdf_abs) else {
                continue;
            };
            let bytes_vec = fs::read(&pdf_abs).unwrap_or_default();
            let pages = estimate_pdf_pages(&bytes_vec);
            let stem = pdf_abs
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("document");
            let cover_candidate = pdf_abs.with_extension("cover.png");
            let cover_path = cover_candidate
                .is_file()
                .then(|| cover_candidate.to_string_lossy().to_string());
            let (owner_material_id, mat_doc_kind) = match doc_owners.get(&pdf_rel) {
                Some((mid, k)) => (Some(mid.clone()), k.clone()),
                None => (None, None),
            };
            let is_drawing = mat_doc_kind.as_deref() == Some("engineering-drawing")
                || pdf_rel.to_ascii_lowercase().ends_with("-drawing.pdf")
                || pdf_rel.to_ascii_lowercase().contains("drawing");

            sidecar_docs.push(GuideDocument {
                id: slugify_id(&pdf_rel),
                path: pdf_rel,
                absolute_path: pdf_abs.to_string_lossy().to_string(),
                title: humanize_stem(stem),
                subtitle: String::new(),
                pages,
                kind: if is_drawing {
                    "drawing".to_string()
                } else {
                    "guide".to_string()
                },
                cover_path,
                bytes: pdf_meta.len(),
                owner_material_id,
            });
        }
    }

    sidecar_docs.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    sidecar_docs
}
