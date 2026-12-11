use crate::types::{
    ChangeEntry, FitItem, GuideDocument, MaterialItem, SearchHit, SearchResponse,
};
use bomcad_print::types::PlateSummary;
use std::collections::{HashMap, HashSet};

const SINGULAR_EXCEPTIONS: [&str; 37] = [
    "lens",
    "acvus",
    "status",
    "axis",
    "chassis",
    "radius",
    "bus",
    "plus",
    "gas",
    "brass",
    "glass",
    "press",
    "pass",
    "cross",
    "boss",
    "series",
    "process",
    "access",
    "harness",
    "bypass",
    "stainless",
    "westbrass",
    "less",
    "mass",
    "class",
    "thickness",
    "clearance",
    "alias",
    "species",
    "shcs",
    "mains",
    "degas",
    "bias",
    "cmos",
    "bios",
    "electronics",
    "magnetics",
];

const SYNONYM_GROUPS: &[&[&str]] = &[
    &["earth", "ground"],
    &["zip tie", "cable tie"],
    &["ptfe", "teflon", "thread tape"],
    &["push to connect", "push connect", "push fit", "quick connect"],
    &["screw", "bolt"],
    &["r600a", "isobutane"],
    &["psu", "power supply"],
    &["o ring", "oring"],
    &["braze", "brazing", "silver solder"],
    &["jg", "john guest"],
    &["fws", "fresh water systems"],
    &["scs", "sendcutsend"],
    &["prv", "pressure relief valve", "relief valve"],
    &["pcb", "pcba", "circuit board", "control board"],
    &["soda", "carbonated water"],
    &["chiller", "cold core", "refrigeration"],
    &["battery", "coin cell", "cr2032"],
    &["wiring", "harness"],
    &["grip", "handhold"],
    &["backflow preventer", "asse 1022"],
    &["ethernet", "keystone"],
    &["sim", "simulation"],
    &["manual", "guide"],
    &["mto", "made to order"],
    &["ots", "off the shelf"],
    &["filament", "spool"],
];

/// Normalizes text into lowercase ASCII tokens with digit/letter splitting and singularization.
pub fn search_words(text: &str) -> Vec<String> {
    let mut normalized = String::with_capacity(text.len() + 8);
    let chars: Vec<char> = text.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        let lower = ch.to_ascii_lowercase();
        match lower {
            '×' => normalized.push_str(" x "),
            '"' | '″' | '”' => {
                if i > 0 && chars[i - 1].is_ascii_digit() {
                    normalized.push_str(" inch ");
                } else {
                    normalized.push(' ');
                }
            }
            '.' => {
                let prev_d = i > 0 && chars[i - 1].is_ascii_digit();
                let next_d = i + 1 < chars.len() && chars[i + 1].is_ascii_digit();
                if prev_d && next_d {
                    normalized.push('.');
                } else {
                    normalized.push(' ');
                }
            }
            '₂' => normalized.push('2'),
            '₃' => normalized.push('3'),
            '₀' => normalized.push('0'),
            '₁' => normalized.push('1'),
            c if c.is_ascii_alphanumeric() => normalized.push(c),
            _ => normalized.push(' '),
        }
    }

    // Split digit <-> letter boundaries (e.g. `m3x12` -> `m 3 x 12`)
    let mut split_buf = String::with_capacity(normalized.len() + 8);
    let mut prev: Option<char> = None;
    for ch in normalized.chars() {
        if let Some(p) = prev
            && ((p.is_ascii_digit() && ch.is_ascii_lowercase())
                || (p.is_ascii_lowercase() && ch.is_ascii_digit()))
        {
            split_buf.push(' ');
        }
        split_buf.push(ch);
        prev = Some(ch);
    }

    split_buf
        .split_whitespace()
        .map(singularize)
        .filter(|w| !w.is_empty())
        .collect()
}

pub fn singularize(word: &str) -> String {
    if word.len() < 4 || !word.bytes().all(|b| b.is_ascii_lowercase()) {
        return word.to_string();
    }
    if SINGULAR_EXCEPTIONS.contains(&word) {
        return word.to_string();
    }
    if word == "lenses" {
        return "lens".to_string();
    }
    if word == "aliases" {
        return "alias".to_string();
    }
    if word.len() >= 5 && word.ends_with("ies") {
        let before = word.as_bytes()[word.len() - 4];
        if !matches!(before, b'a' | b'e' | b'i' | b'o' | b'u') {
            return format!("{}y", &word[..word.len() - 3]);
        }
    }
    if word.ends_with("ches")
        || word.ends_with("shes")
        || word.ends_with("xes")
        || word.ends_with("zes")
        || word.ends_with("sses")
    {
        return word[..word.len() - 2].to_string();
    }
    if word.ends_with('s')
        && !(word.ends_with("ss")
            || word.ends_with("us")
            || word.ends_with("is")
            || word.ends_with("as"))
    {
        return word[..word.len() - 1].to_string();
    }
    word.to_string()
}

/// Optimal string alignment (restricted Damerau-Levenshtein) edit distance.
pub fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in dp.iter_mut().enumerate().take(n + 1) {
        row[0] = i;
    }
    for (j, cell) in dp[0].iter_mut().enumerate().take(m + 1) {
        *cell = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(dp[i - 2][j - 2] + 1);
            }
            dp[i][j] = best;
        }
    }
    dp[n][m]
}

fn nearby_spelling(needle: &str, candidate: &str) -> Option<usize> {
    if needle.len() < 4 || candidate.len() < 4 {
        return None;
    }
    if !needle.bytes().all(|b| b.is_ascii_lowercase())
        || !candidate.bytes().all(|b| b.is_ascii_lowercase())
    {
        return None;
    }
    let max_dist = if needle.len() >= 7 { 2 } else { 1 };
    if needle.len().abs_diff(candidate.len()) > max_dist {
        return None;
    }
    let dist = damerau_levenshtein(needle, candidate);
    (dist > 0 && dist <= max_dist).then_some(dist)
}

#[derive(Debug, Clone)]
struct QueryTerm {
    /// Alternative phrases for this term (first is literal, rest are synonyms).
    alternatives: Vec<(Vec<String>, bool)>,
}

fn build_query_terms(query: &str) -> Vec<QueryTerm> {
    let words = search_words(query);
    if words.is_empty() {
        return Vec::new();
    }

    let syn_table: Vec<Vec<Vec<String>>> = SYNONYM_GROUPS
        .iter()
        .map(|grp| grp.iter().map(|s| search_words(s)).collect())
        .collect();

    let mut terms = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let mut best_len = 0usize;
        let mut best_group: Option<&Vec<Vec<String>>> = None;
        let mut best_phrase: Option<&Vec<String>> = None;

        for group in &syn_table {
            for phrase in group {
                if !phrase.is_empty()
                    && i + phrase.len() <= words.len()
                    && words[i..i + phrase.len()] == phrase[..]
                    && phrase.len() > best_len
                {
                    best_len = phrase.len();
                    best_group = Some(group);
                    best_phrase = Some(phrase);
                }
            }
        }

        if let (Some(grp), Some(matched)) = (best_group, best_phrase) {
            let mut alts = vec![(matched.clone(), false)];
            for other in grp {
                if other != matched && !other.is_empty() {
                    alts.push((other.clone(), true));
                }
            }
            terms.push(QueryTerm { alternatives: alts });
            i += best_len;
        } else {
            terms.push(QueryTerm {
                alternatives: vec![(vec![words[i].clone()], false)],
            });
            i += 1;
        }
    }
    terms
}

struct WeightedField {
    weight: f64,
    words: Vec<String>,
}

fn match_phrase_in_words(phrase: &[String], words: &[String], is_synonym: bool) -> Option<f64> {
    if phrase.is_empty() || words.is_empty() {
        return None;
    }
    let len = phrase.len();
    // 1. Exact contiguous phrase
    if words.len() >= len {
        for start in 0..=(words.len() - len) {
            if words[start..start + len] == phrase[..] {
                return Some(if is_synonym { 0.85 } else { 1.0 });
            }
        }
    }
    // 2. Compound join match
    if len >= 2 {
        let joined: String = phrase.concat();
        for w in words {
            if w == &joined {
                return Some(if is_synonym { 0.78 } else { 0.92 });
            }
            if joined.len() >= 4 && w.starts_with(&joined) {
                return Some(if is_synonym { 0.65 } else { 0.78 });
            }
        }
    } else {
        let target = &phrase[0];
        if target.len() >= 4 && words.len() >= 2 {
            for w in words.windows(2) {
                if w[0].len() + w[1].len() == target.len()
                    && target.starts_with(&w[0])
                    && target.ends_with(&w[1])
                {
                    return Some(if is_synonym { 0.78 } else { 0.92 });
                }
            }
        }
    }
    // 3. Prefix match (alpha tokens >= 2 chars)
    if words.len() >= len {
        for start in 0..=(words.len() - len) {
            let ok = phrase.iter().enumerate().all(|(k, p)| {
                let cand = &words[start + k];
                cand == p
                    || (p.len() >= 2
                        && p.bytes().all(|b| b.is_ascii_lowercase())
                        && cand.starts_with(p.as_str()))
            });
            if ok {
                return Some(if is_synonym { 0.50 } else { 0.65 });
            }
        }
    }
    None
}

fn score_document(terms: &[QueryTerm], fields: &[WeightedField], allow_fuzzy: bool) -> f64 {
    if terms.is_empty() || fields.is_empty() {
        return 0.0;
    }
    let mut total = 0.0;
    let mut fuzzy_used = 0usize;
    let max_fuzzy = if terms.len() >= 2 { 2 } else { 1 };

    for term in terms {
        let mut best_pts = 0.0_f64;
        for (phrase, is_syn) in &term.alternatives {
            for field in fields {
                if let Some(mult) = match_phrase_in_words(phrase, &field.words, *is_syn) {
                    let pts = field.weight * mult + if mult >= 0.99 { 2.5 } else { 0.0 };
                    if pts > best_pts {
                        best_pts = pts;
                    }
                }
            }
        }
        if best_pts > 0.0 {
            total += best_pts;
            continue;
        }
        if allow_fuzzy && fuzzy_used < max_fuzzy {
            let literal = &term.alternatives[0].0;
            if literal.len() == 1 {
                let needle = &literal[0];
                let mut best_fuzzy = 0.0_f64;
                for field in fields {
                    for w in &field.words {
                        if let Some(dist) = nearby_spelling(needle, w) {
                            let pts = (field.weight * 0.55 - (dist as f64) * 0.8).max(0.5);
                            if pts > best_fuzzy {
                                best_fuzzy = pts;
                            }
                        }
                    }
                }
                if best_fuzzy > 0.0 {
                    fuzzy_used += 1;
                    total += best_fuzzy;
                    continue;
                }
            }
        }
        // All terms must match
        return 0.0;
    }
    total
}

/// Checks for exact or prefix material ID query like `HSM-0048`, `hsm 48`, `BVM-0002`, `bvm2`.
fn parse_material_id_query(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim().to_ascii_uppercase();
    let mut prefix = String::new();
    let mut digits = String::new();
    let mut in_digits = false;
    for ch in trimmed.chars() {
        if !in_digits {
            if ch.is_ascii_alphabetic() {
                prefix.push(ch);
            } else if ch == '-' || ch.is_whitespace() {
                if !prefix.is_empty() {
                    in_digits = true;
                }
            } else if ch.is_ascii_digit() && !prefix.is_empty() {
                in_digits = true;
                digits.push(ch);
            } else {
                return None;
            }
        } else if ch.is_ascii_digit() {
            digits.push(ch);
        } else if ch == '-' || ch.is_whitespace() {
            if !digits.is_empty() {
                return None;
            }
        } else {
            return None;
        }
    }
    if prefix.len() >= 2 && prefix.len() <= 5 && !digits.is_empty() {
        Some((prefix, digits))
    } else {
        None
    }
}

/// Executes a unified weighted search across materials, locations, plates, guides, drawings, fits, and changes.
#[allow(clippy::too_many_arguments)]
pub fn search_project(
    query: &str,
    limit: usize,
    materials: &[MaterialItem],
    plates: &[PlateSummary],
    guides: &[GuideDocument],
    fits: &[FitItem],
    changes: &[ChangeEntry],
) -> SearchResponse {
    let raw_query = query.trim();
    if raw_query.is_empty() {
        return SearchResponse {
            query: String::new(),
            total: 0,
            hits: Vec::new(),
        };
    }

    let limit = limit.clamp(1, 200);
    let mut hits: Vec<SearchHit>;

    // Fast path for explicit Part ID queries (HSM-0048, BVM-0002, etc.)
    if let Some((prefix, raw_digits)) = parse_material_id_query(raw_query) {
        let num: u64 = raw_digits.parse().unwrap_or(0);
        let canonical = format!("{prefix}-{num:04}");
        let mut id_hits = Vec::new();
        for m in materials {
            if m.id.eq_ignore_ascii_case(&canonical) {
                id_hits.push(material_to_hit(m, 10_000.0, None));
            } else if raw_digits.starts_with('0') && raw_digits.len() < 4 {
                let want_prefix = format!("{prefix}-{raw_digits}");
                if m.id.to_ascii_uppercase().starts_with(&want_prefix) {
                    id_hits.push(material_to_hit(m, 5000.0, None));
                }
            }
        }
        if !id_hits.is_empty() {
            id_hits.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.uid.cmp(&b.uid))
            });
            let total = id_hits.len();
            id_hits.truncate(limit);
            return SearchResponse {
                query: raw_query.to_string(),
                total,
                hits: id_hits,
            };
        }
    }

    let terms = build_query_terms(raw_query);
    if terms.is_empty() {
        return SearchResponse {
            query: raw_query.to_string(),
            total: 0,
            hits: Vec::new(),
        };
    }

    // Build reverse lookup of placement labels / bodies per material
    let mut placements_by_mat: HashMap<&str, Vec<String>> = HashMap::new();
    for parent in materials {
        for item in &parent.bom_items {
            let entry = placements_by_mat.entry(item.material.as_str()).or_default();
            for p in &item.placements {
                if !p.label.is_empty() {
                    entry.push(p.label.clone());
                }
                for b in &p.bodies {
                    entry.push(b.clone());
                }
            }
            for b in &item.bodies {
                entry.push(b.clone());
            }
        }
    }

    let run_pass = |allow_fuzzy: bool| -> Vec<SearchHit> {
        let mut out = Vec::new();
        let mut seen_uids: HashSet<String> = HashSet::new();

        // 1. Materials
        for m in materials {
            let mut fields = vec![
                WeightedField {
                    weight: 10.0,
                    words: search_words(&m.description),
                },
                WeightedField {
                    weight: 10.0,
                    words: search_words(&m.id),
                },
            ];
            if let Some(ref sn) = m.short_name {
                fields.push(WeightedField {
                    weight: 9.0,
                    words: search_words(sn),
                });
            }
            if let Some(ref mpn) = m.manufacturer_number {
                fields.push(WeightedField {
                    weight: 10.0,
                    words: search_words(mpn),
                });
            }
            for alias in &m.aliases {
                fields.push(WeightedField {
                    weight: 7.0,
                    words: search_words(alias),
                });
            }
            if let Some(ref prov) = m.provider {
                fields.push(WeightedField {
                    weight: 4.5,
                    words: search_words(prov),
                });
            }
            if let Some(locs) = placements_by_mat.get(m.id.as_str()) {
                for loc in locs {
                    fields.push(WeightedField {
                        weight: 5.0,
                        words: search_words(loc),
                    });
                }
            }
            for model in &m.models {
                fields.push(WeightedField {
                    weight: 2.0,
                    words: search_words(&model.file),
                });
            }

            let mut score = score_document(&terms, &fields, allow_fuzzy);
            if score > 0.0 {
                // Boost exact description / id / manufacturer match
                let q_words = search_words(raw_query);
                if q_words == search_words(&m.description) {
                    score += 24.0;
                }
                if m.manufacturer_number
                    .as_deref()
                    .is_some_and(|mpn| q_words == search_words(mpn))
                {
                    score += 60.0;
                }
                let uid = format!("material:{}", m.id);
                if seen_uids.insert(uid) {
                    out.push(material_to_hit(m, score, None));
                }
            }
        }

        // 2. Locations (named installed placements)
        for parent in materials {
            let parent_model = parent.primary_model_key.clone();
            for item in &parent.bom_items {
                for pl in &item.placements {
                    if pl.label.is_empty() {
                        continue;
                    }
                    let fields = vec![
                        WeightedField {
                            weight: 8.5,
                            words: search_words(&pl.label),
                        },
                        WeightedField {
                            weight: 4.0,
                            words: search_words(&item.material),
                        },
                        WeightedField {
                            weight: 3.0,
                            words: search_words(&parent.description),
                        },
                    ];
                    let score = score_document(&terms, &fields, allow_fuzzy);
                    if score > 0.0 {
                        let uid = format!("location:{}:{}:{}", parent.id, item.material, pl.label);
                        if seen_uids.insert(uid.clone()) {
                            out.push(SearchHit {
                                uid,
                                item_type: "location".to_string(),
                                category: "Locations".to_string(),
                                badge: "LOCATION".to_string(),
                                title: pl.label.clone(),
                                subtitle: format!("{} in {}", item.material, parent.description),
                                score,
                                material_id: Some(item.material.clone()),
                                model_key: parent_model.clone(),
                                target_id: pl.bodies.first().cloned(),
                                view: Some("parts".to_string()),
                                thumb_path: None,
                            });
                        }
                    }
                }
            }
        }

        // 3. Print Plates
        for plate in plates {
            let mut fields = vec![
                WeightedField {
                    weight: 9.0,
                    words: search_words(&plate.label),
                },
                WeightedField {
                    weight: 6.0,
                    words: search_words(&plate.material),
                },
                WeightedField {
                    weight: 5.5,
                    words: search_words(&plate.filament),
                },
                WeightedField {
                    weight: 4.0,
                    words: search_words(&plate.detail),
                },
            ];
            for part in &plate.parts {
                fields.push(WeightedField {
                    weight: 6.0,
                    words: search_words(&part.label),
                });
                fields.push(WeightedField {
                    weight: 6.0,
                    words: search_words(&part.material),
                });
            }
            let score = score_document(&terms, &fields, allow_fuzzy);
            if score > 0.0 {
                let uid = format!("plate:{}", plate.id);
                if seen_uids.insert(uid.clone()) {
                    out.push(SearchHit {
                        uid,
                        item_type: "plate".to_string(),
                        category: "Print Plates".to_string(),
                        badge: "PRINT".to_string(),
                        title: plate.label.clone(),
                        subtitle: format!("{} · {} layers", plate.filament, plate.layers),
                        score,
                        material_id: plate.parts.first().map(|p| p.material.clone()),
                        model_key: None,
                        target_id: Some(plate.id.clone()),
                        view: Some("prints".to_string()),
                        thumb_path: plate.thumbnail_path.clone(),
                    });
                }
            }
        }

        // 4. Guides & Engineering Drawings
        for doc in guides {
            let fields = vec![
                WeightedField {
                    weight: 9.5,
                    words: search_words(&doc.title),
                },
                WeightedField {
                    weight: 6.0,
                    words: search_words(&doc.subtitle),
                },
                WeightedField {
                    weight: 4.0,
                    words: search_words(&doc.path),
                },
                WeightedField {
                    weight: 5.0,
                    words: search_words(doc.owner_material_id.as_deref().unwrap_or("")),
                },
            ];
            let score = score_document(&terms, &fields, allow_fuzzy);
            if score > 0.0 {
                let is_dwg = doc.kind == "drawing";
                let uid = format!("{}:{}", doc.kind, doc.id);
                if seen_uids.insert(uid.clone()) {
                    out.push(SearchHit {
                        uid,
                        item_type: doc.kind.clone(),
                        category: if is_dwg {
                            "Drawings".to_string()
                        } else {
                            "Guides".to_string()
                        },
                        badge: if is_dwg {
                            "DRAWING".to_string()
                        } else {
                            "GUIDE".to_string()
                        },
                        title: doc.title.clone(),
                        subtitle: if doc.subtitle.is_empty() {
                            format!("{} pages", doc.pages)
                        } else {
                            doc.subtitle.clone()
                        },
                        score,
                        material_id: doc.owner_material_id.clone(),
                        model_key: None,
                        target_id: Some(doc.id.clone()),
                        view: Some("guides".to_string()),
                        thumb_path: doc.cover_path.clone(),
                    });
                }
            }
        }

        // 5. Fits
        for fit in fits {
            let fields = vec![
                WeightedField {
                    weight: 9.0,
                    words: search_words(&fit.title),
                },
                WeightedField {
                    weight: 6.5,
                    words: search_words(&fit.host_name),
                },
                WeightedField {
                    weight: 6.5,
                    words: search_words(&fit.mate_name),
                },
                WeightedField {
                    weight: 6.0,
                    words: search_words(&fit.host_material),
                },
                WeightedField {
                    weight: 6.0,
                    words: search_words(&fit.mate_material),
                },
                WeightedField {
                    weight: 3.5,
                    words: search_words(&fit.note),
                },
            ];
            let score = score_document(&terms, &fields, allow_fuzzy);
            if score > 0.0 {
                let uid = format!("fit:{}", fit.id);
                if seen_uids.insert(uid.clone()) {
                    out.push(SearchHit {
                        uid,
                        item_type: "fit".to_string(),
                        category: "Fits".to_string(),
                        badge: "FIT".to_string(),
                        title: fit.title.clone(),
                        subtitle: format!("{} ↔ {}", fit.host_name, fit.mate_name),
                        score,
                        material_id: Some(fit.host_material.clone()),
                        model_key: fit.model_key.clone(),
                        target_id: Some(fit.id.clone()),
                        view: Some("fits".to_string()),
                        thumb_path: None,
                    });
                }
            }
        }

        // 6. Changes
        for ch in changes {
            let fields = vec![
                WeightedField {
                    weight: 9.0,
                    words: search_words(&ch.title),
                },
                WeightedField {
                    weight: 6.0,
                    words: search_words(&ch.lede),
                },
                WeightedField {
                    weight: 3.0,
                    words: search_words(&ch.body_markdown),
                },
            ];
            let score = score_document(&terms, &fields, allow_fuzzy);
            if score > 0.0 {
                let uid = format!("change:{}", ch.id);
                if seen_uids.insert(uid.clone()) {
                    out.push(SearchHit {
                        uid,
                        item_type: "change".to_string(),
                        category: "Changes".to_string(),
                        badge: "CHANGE".to_string(),
                        title: ch.title.clone(),
                        subtitle: if ch.lede.is_empty() {
                            ch.display_date.clone()
                        } else {
                            ch.lede.clone()
                        },
                        score,
                        material_id: None,
                        model_key: ch.model_path.clone(),
                        target_id: Some(ch.id.clone()),
                        view: Some("changes".to_string()),
                        thumb_path: ch.views.first().map(|v| v.after_path.clone()),
                    });
                }
            }
        }

        out
    };

    hits = run_pass(false);
    if hits.is_empty() {
        hits = run_pass(true);
    }

    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            .then_with(|| a.uid.cmp(&b.uid))
    });

    let total = hits.len();
    hits.truncate(limit);
    SearchResponse {
        query: raw_query.to_string(),
        total,
        hits,
    }
}

fn material_to_hit(m: &MaterialItem, score: f64, matched_subtitle: Option<String>) -> SearchHit {
    let subtitle = matched_subtitle.unwrap_or_else(|| {
        let mut parts = vec![m.id.clone(), m.kind.clone()];
        if let Some(ref prov) = m.provider {
            parts.push(prov.clone());
        }
        parts.join(" · ")
    });
    SearchHit {
        uid: format!("material:{}", m.id),
        item_type: "material".to_string(),
        category: "Parts & Materials".to_string(),
        badge: m.id.clone(),
        title: m.description.clone(),
        subtitle,
        score,
        material_id: Some(m.id.clone()),
        model_key: m.primary_model_key.clone(),
        target_id: Some(m.id.clone()),
        view: Some("parts".to_string()),
        thumb_path: m.thumbnail_path.clone(),
    }
}
