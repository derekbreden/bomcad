//! Revision, date/serial effectivity, and multi-hop supersession chain engine.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{ErpError, ErpResult, PartId, Qty, Revision};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Lifecycle state of an engineering [`PartRevision`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionStatus {
    Draft,
    Released,
    Superseded,
    Obsolete,
}

impl RevisionStatus {
    pub fn is_buyable(self) -> bool {
        matches!(self, Self::Released)
    }

    pub fn is_effective_candidate(self) -> bool {
        !matches!(self, Self::Draft)
    }
}

/// Form-fit-function interchangeability of a revision relative to the revision it supersedes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "adapter_part_id", rename_all = "snake_case")]
pub enum Interchangeability {
    /// Fully form-fit-function backward compatible; drops in directly.
    DropIn,
    /// Backward compatible in service when installed with the named adapter kit part.
    AdapterRequired(PartId),
    /// Not form-fit-function compatible; cannot directly replace the prior revision.
    NonInterchangeable,
}

/// Aggregated interchangeability across an entire multi-hop supersession chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "adapter_kits", rename_all = "snake_case")]
pub enum ChainInterchangeability {
    DropIn,
    AdapterRequired(Vec<PartId>),
    NonInterchangeable,
}

/// Single BOM component line attached to a [`PartRevision`] or ECO before/after snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionBomLine {
    pub line_no: u32,
    pub component_part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_rev: Option<Revision>,
    pub qty: Qty,
    /// Standard unit cost per 1 `qty.unit`.
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_designator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl RevisionBomLine {
    pub fn new(
        line_no: u32,
        component_part_id: impl Into<PartId>,
        qty: Qty,
        unit_cost: Decimal,
    ) -> Self {
        Self {
            line_no,
            component_part_id: component_part_id.into(),
            component_rev: None,
            qty,
            unit_cost,
            reference_designator: None,
            notes: None,
        }
    }

    pub fn with_rev(mut self, rev: impl Into<Revision>) -> Self {
        self.component_rev = Some(rev.into());
        self
    }

    pub fn with_designator(mut self, designator: impl Into<String>) -> Self {
        self.reference_designator = Some(designator.into());
        self
    }

    pub fn with_notes(mut self, notes: impl Into<String>) -> Self {
        self.notes = Some(notes.into());
        self
    }

    pub fn extended_cost(&self) -> Decimal {
        self.qty.value * self.unit_cost
    }
}

/// Versioned engineering master record for one `(part_id, rev)` pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartRevision {
    pub part_id: PartId,
    pub rev: Revision,
    pub status: RevisionStatus,
    pub effective_from: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_to: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    pub bom_lines: Vec<RevisionBomLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<Revision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<Revision>,
    /// Optional target part ID when supersession crosses into a new part number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by_part: Option<PartId>,
    pub interchangeability: Interchangeability,
}

impl PartRevision {
    pub fn validate(&self) -> ErpResult<()> {
        if self.part_id.as_str().trim().is_empty() {
            return Err(ErpError::Validation("part_id cannot be empty".into()));
        }
        if self.rev.as_str().trim().is_empty() {
            return Err(ErpError::Validation("revision cannot be empty".into()));
        }
        if let Some(to) = self.effective_to
            && to < self.effective_from
        {
            return Err(ErpError::Validation(format!(
                "part '{}' rev '{}' effective_to ({to}) precedes effective_from ({})",
                self.part_id, self.rev, self.effective_from
            )));
        }
        if let (Some(from), Some(to)) = (&self.serial_from, &self.serial_to)
            && compare_serial(to, from) == Ordering::Less
        {
            return Err(ErpError::Validation(format!(
                "part '{}' rev '{}' serial_to ('{to}') precedes serial_from ('{from}')",
                self.part_id, self.rev
            )));
        }
        if self.unit_cost < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "part '{}' rev '{}' unit_cost cannot be negative",
                self.part_id, self.rev
            )));
        }
        let mut seen_lines = BTreeSet::new();
        for line in &self.bom_lines {
            if line.component_part_id == self.part_id {
                return Err(ErpError::Validation(format!(
                    "part '{}' rev '{}' BOM line {} cannot reference itself (BOM self-loop)",
                    self.part_id, self.rev, line.line_no
                )));
            }
            if line.qty.value <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "part '{}' rev '{}' BOM line {} qty must be positive",
                    self.part_id, self.rev, line.line_no
                )));
            }
            if line.unit_cost < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "part '{}' rev '{}' BOM line {} unit_cost cannot be negative",
                    self.part_id, self.rev, line.line_no
                )));
            }
            if !seen_lines.insert(line.line_no) {
                return Err(ErpError::Validation(format!(
                    "part '{}' rev '{}' duplicate BOM line_no {}",
                    self.part_id, self.rev, line.line_no
                )));
            }
        }
        if self.supersedes.as_ref() == Some(&self.rev) {
            return Err(ErpError::Validation(format!(
                "part '{}' rev '{}' cannot supersede itself",
                self.part_id, self.rev
            )));
        }
        if self.superseded_by_part.as_ref().unwrap_or(&self.part_id) == &self.part_id
            && self.superseded_by.as_ref() == Some(&self.rev)
        {
            return Err(ErpError::Validation(format!(
                "part '{}' rev '{}' cannot supersede itself",
                self.part_id, self.rev
            )));
        }
        Ok(())
    }

    pub fn is_effective_on(&self, date: NaiveDate) -> bool {
        if !self.status.is_effective_candidate() {
            return false;
        }
        date >= self.effective_from && self.effective_to.is_none_or(|to| date <= to)
    }

    pub fn is_effective_for_serial(&self, serial: &str) -> bool {
        if !self.status.is_effective_candidate() {
            return false;
        }
        if self.serial_from.is_none() && self.serial_to.is_none() {
            return false;
        }
        let ge_from = self
            .serial_from
            .as_deref()
            .is_none_or(|from| compare_serial(serial, from) != Ordering::Less);
        let le_to = self
            .serial_to
            .as_deref()
            .is_none_or(|to| compare_serial(serial, to) != Ordering::Greater);
        ge_from && le_to
    }

    pub fn bom_total_cost(&self) -> Decimal {
        self.bom_lines
            .iter()
            .fold(Decimal::ZERO, |acc, l| acc + l.extended_cost())
    }
}

/// One step in a multi-hop supersession chain (`from -> to`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupersessionHop {
    pub from_part_id: PartId,
    pub from_rev: Revision,
    pub to_part_id: PartId,
    pub to_rev: Revision,
    pub effective_from: NaiveDate,
    pub interchangeability: Interchangeability,
}

/// Resolved supersession path from any historical `(part_id, rev)` to the terminal replacement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupersessionResolution {
    pub origin_part_id: PartId,
    pub origin_rev: Revision,
    pub current_part_id: PartId,
    pub current_rev: Revision,
    pub current_status: RevisionStatus,
    pub is_buyable: bool,
    pub hops: Vec<SupersessionHop>,
    pub required_adapter_kits: Vec<PartId>,
    pub overall_interchangeability: ChainInterchangeability,
}

impl SupersessionResolution {
    pub fn hop_count(&self) -> usize {
        self.hops.len()
    }

    pub fn is_drop_in(&self) -> bool {
        matches!(
            self.overall_interchangeability,
            ChainInterchangeability::DropIn
        )
    }

    pub fn requires_adapters(&self) -> bool {
        !self.required_adapter_kits.is_empty()
    }

    pub fn is_non_interchangeable(&self) -> bool {
        matches!(
            self.overall_interchangeability,
            ChainInterchangeability::NonInterchangeable
        )
    }
}

/// Natural alphanumeric comparator for industrial serial numbers
/// (e.g., `"SN-99" < "SN-100"` and `"CRN-2014-0042" < "CRN-2014-0100"`).
pub fn compare_serial(a: &str, b: &str) -> Ordering {
    let mut ai = a.as_bytes();
    let mut bi = b.as_bytes();
    while !ai.is_empty() && !bi.is_empty() {
        let a_digit = ai[0].is_ascii_digit();
        let b_digit = bi[0].is_ascii_digit();
        if a_digit && b_digit {
            let a_len = ai.iter().take_while(|c| c.is_ascii_digit()).count();
            let b_len = bi.iter().take_while(|c| c.is_ascii_digit()).count();
            let a_num = &ai[..a_len];
            let b_num = &bi[..b_len];
            let a_trim = trim_leading_zeros(a_num);
            let b_trim = trim_leading_zeros(b_num);
            let ord = a_trim.len().cmp(&b_trim.len()).then_with(|| a_trim.cmp(b_trim));
            if ord != Ordering::Equal {
                return ord;
            }
            ai = &ai[a_len..];
            bi = &bi[b_len..];
        } else {
            let ord = ai[0].cmp(&bi[0]);
            if ord != Ordering::Equal {
                return ord;
            }
            ai = &ai[1..];
            bi = &bi[1..];
        }
    }
    ai.len().cmp(&bi.len())
}

fn trim_leading_zeros(bytes: &[u8]) -> &[u8] {
    let first_non_zero = bytes.iter().position(|&b| b != b'0').unwrap_or(bytes.len());
    &bytes[first_non_zero..]
}

/// Derives the immediate predecessor serial string strictly preceding `serial` in natural
/// [`compare_serial`] order (e.g., `"SN-100"` -> `"SN-099"`, `"CRN-2026-0100"` -> `"CRN-2026-0099"`).
fn prev_serial(serial: &str) -> Option<String> {
    if serial.is_empty() {
        return None;
    }
    let bytes = serial.as_bytes();
    let digits_start = bytes
        .iter()
        .rposition(|b| !b.is_ascii_digit())
        .map_or(0, |idx| idx + 1);
    if digits_start < bytes.len() {
        let mut digits = bytes[digits_start..].to_vec();
        let mut borrow = true;
        for b in digits.iter_mut().rev() {
            if !borrow {
                break;
            }
            if *b > b'0' {
                *b -= 1;
                borrow = false;
            } else {
                *b = b'9';
            }
        }
        if !borrow {
            let mut out = String::with_capacity(serial.len());
            out.push_str(&serial[..digits_start]);
            out.push_str(std::str::from_utf8(&digits).ok()?);
            return Some(out);
        }
        return None;
    }
    let last = *bytes.last()?;
    if (last > b'A' && last <= b'Z') || (last > b'a' && last <= b'z') {
        let mut out = String::with_capacity(serial.len());
        out.push_str(&serial[..serial.len() - 1]);
        out.push((last - 1) as char);
        return Some(out);
    }
    None
}

/// Registry of versioned [`PartRevision`] records supporting date/serial effectivity and
/// multi-hop supersession chain resolution.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RevisionRegistry {
    revisions: BTreeMap<(PartId, Revision), PartRevision>,
}

impl RevisionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new [`PartRevision`]. Fails if `(part_id, rev)` already exists or fails validation.
    pub fn register(&mut self, revision: PartRevision) -> ErpResult<()> {
        revision.validate()?;
        let key = (revision.part_id.clone(), revision.rev.clone());
        if self.revisions.contains_key(&key) {
            return Err(ErpError::Validation(format!(
                "part '{}' rev '{}' is already registered",
                revision.part_id, revision.rev
            )));
        }
        self.check_bom_acyclic(&revision)?;
        self.check_supersession_acyclic(&revision, None)?;
        self.revisions.insert(key, revision);
        Ok(())
    }

    /// Inserts or updates a [`PartRevision`] after validation.
    pub fn upsert(&mut self, revision: PartRevision) -> ErpResult<()> {
        revision.validate()?;
        self.check_bom_acyclic(&revision)?;
        self.check_supersession_acyclic(&revision, None)?;
        self.revisions
            .insert((revision.part_id.clone(), revision.rev.clone()), revision);
        Ok(())
    }

    fn check_supersession_acyclic(
        &self,
        candidate: &PartRevision,
        extra_visited: Option<&(PartId, Revision)>,
    ) -> ErpResult<()> {
        let Some(first_rev) = &candidate.superseded_by else {
            return Ok(());
        };
        let candidate_key = (candidate.part_id.clone(), candidate.rev.clone());
        let mut visited: BTreeSet<(PartId, Revision)> = BTreeSet::new();
        visited.insert(candidate_key);
        if let Some(extra) = extra_visited {
            visited.insert(extra.clone());
        }

        let mut next_part = candidate
            .superseded_by_part
            .clone()
            .unwrap_or_else(|| candidate.part_id.clone());
        let mut next_rev = first_rev.clone();

        loop {
            let next_key = (next_part.clone(), next_rev.clone());
            if !visited.insert(next_key.clone()) {
                return Err(ErpError::Validation(format!(
                    "circular supersession chain detected at part '{}' rev '{}'",
                    next_part, next_rev
                )));
            }
            let Some(next_node) = self.revisions.get(&next_key) else {
                return Ok(());
            };
            let Some(following_rev) = &next_node.superseded_by else {
                return Ok(());
            };
            next_part = next_node
                .superseded_by_part
                .clone()
                .unwrap_or_else(|| next_node.part_id.clone());
            next_rev = following_rev.clone();
        }
    }

    fn check_bom_acyclic(&self, candidate: &PartRevision) -> ErpResult<()> {
        if candidate.bom_lines.is_empty() {
            return Ok(());
        }
        let target = &candidate.part_id;
        let candidate_key = (candidate.part_id.clone(), candidate.rev.clone());
        let mut visited: BTreeSet<(PartId, Option<Revision>)> = BTreeSet::new();
        let mut stack: Vec<(PartId, Option<Revision>, Vec<PartId>)> = Vec::new();

        for line in &candidate.bom_lines {
            if &line.component_part_id == target {
                return Err(ErpError::Validation(format!(
                    "BOM cycle detected: '{}' -> '{}'",
                    target, target
                )));
            }
            stack.push((
                line.component_part_id.clone(),
                line.component_rev.clone(),
                vec![target.clone(), line.component_part_id.clone()],
            ));
        }

        while let Some((part, rev_opt, path)) = stack.pop() {
            if !visited.insert((part.clone(), rev_opt.clone())) {
                continue;
            }
            let matching_revs: Vec<&PartRevision> = match rev_opt {
                Some(ref r) => self
                    .revisions
                    .get(&(part.clone(), r.clone()))
                    .into_iter()
                    .filter(|pr| (pr.part_id.clone(), pr.rev.clone()) != candidate_key)
                    .collect(),
                None => self
                    .revisions
                    .values()
                    .filter(|pr| {
                        pr.part_id == part
                            && matches!(pr.status, RevisionStatus::Released | RevisionStatus::Draft)
                            && (pr.part_id.clone(), pr.rev.clone()) != candidate_key
                    })
                    .collect(),
            };
            for pr in matching_revs {
                for line in &pr.bom_lines {
                    if &line.component_part_id == target {
                        let mut cycle_path = path.clone();
                        cycle_path.push(target.clone());
                        let formatted: Vec<&str> = cycle_path.iter().map(|p| p.as_str()).collect();
                        return Err(ErpError::Validation(format!(
                            "BOM cycle detected: {}",
                            formatted.join(" -> ")
                        )));
                    }
                    let next_key = (line.component_part_id.clone(), line.component_rev.clone());
                    if !visited.contains(&next_key) {
                        let mut next_path = path.clone();
                        next_path.push(line.component_part_id.clone());
                        stack.push((
                            line.component_part_id.clone(),
                            line.component_rev.clone(),
                            next_path,
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn get(&self, part_id: &PartId, rev: &Revision) -> Option<&PartRevision> {
        self.revisions.get(&(part_id.clone(), rev.clone()))
    }

    pub fn get_mut(&mut self, part_id: &PartId, rev: &Revision) -> Option<&mut PartRevision> {
        self.revisions.get_mut(&(part_id.clone(), rev.clone()))
    }

    /// Returns all revisions for `part_id`, ordered chronologically by `(effective_from, rev)`.
    pub fn revisions_for_part(&self, part_id: &PartId) -> Vec<&PartRevision> {
        let mut out: Vec<&PartRevision> = self
            .revisions
            .values()
            .filter(|r| &r.part_id == part_id)
            .collect();
        out.sort_by(|a, b| {
            a.effective_from
                .cmp(&b.effective_from)
                .then_with(|| compare_serial(a.rev.as_str(), b.rev.as_str()))
        });
        out
    }

    /// Returns the currently `Released` revision for `part_id` (most recent `effective_from` if multiple).
    pub fn current_released(&self, part_id: &PartId) -> Option<&PartRevision> {
        self.revisions
            .values()
            .filter(|r| &r.part_id == part_id && r.status == RevisionStatus::Released)
            .max_by(|a, b| {
                a.effective_from
                    .cmp(&b.effective_from)
                    .then_with(|| compare_serial(a.rev.as_str(), b.rev.as_str()))
            })
    }

    /// Resolves the effective revision of `part_id` on `date` (excluding `Draft` revisions).
    pub fn resolve_by_date(&self, part_id: &PartId, date: NaiveDate) -> Option<&PartRevision> {
        self.revisions
            .values()
            .filter(|r| &r.part_id == part_id && r.is_effective_on(date))
            .max_by(|a, b| {
                let a_rel = a.status == RevisionStatus::Released;
                let b_rel = b.status == RevisionStatus::Released;
                a_rel
                    .cmp(&b_rel)
                    .then_with(|| a.effective_from.cmp(&b.effective_from))
                    .then_with(|| compare_serial(a.rev.as_str(), b.rev.as_str()))
            })
    }

    /// Resolves the effective revision of `part_id` for a serialized unit `serial`
    /// (excluding `Draft` revisions).
    pub fn resolve_by_serial(&self, part_id: &PartId, serial: &str) -> Option<&PartRevision> {
        self.revisions
            .values()
            .filter(|r| &r.part_id == part_id && r.is_effective_for_serial(serial))
            .max_by(|a, b| {
                let a_rel = a.status == RevisionStatus::Released;
                let b_rel = b.status == RevisionStatus::Released;
                a_rel
                    .cmp(&b_rel)
                    .then_with(|| match (&a.serial_from, &b.serial_from) {
                        (Some(sa), Some(sb)) => compare_serial(sa, sb),
                        (Some(_), None) => Ordering::Greater,
                        (None, Some(_)) => Ordering::Less,
                        (None, None) => Ordering::Equal,
                    })
                    .then_with(|| a.effective_from.cmp(&b.effective_from))
            })
    }

    /// Atomically supersedes `from_rev` with `new_rev`, updating `from_rev`'s status, `effective_to`,
    /// `serial_to`, and `superseded_by` links, and registering `new_rev` as `Released`.
    ///
    /// Requires `from_rev` to exist and be [`RevisionStatus::Released`] whenever any `Released`
    /// revision exists for `new_rev.part_id` (and rejects superseding `Draft`, `Obsolete`, or
    /// already `Superseded` revisions). If no `Released` revision exists yet and `from_rev` is
    /// unregistered, `new_rev` is registered as `Released` and `None` is returned for the
    /// superseded revision.
    pub fn release_superseding_revision(
        &mut self,
        from_rev: &Revision,
        mut new_rev: PartRevision,
    ) -> ErpResult<(PartRevision, Option<PartRevision>)> {
        if from_rev == &new_rev.rev {
            return Err(ErpError::Validation(format!(
                "part '{}' rev '{}' cannot supersede itself",
                new_rev.part_id, new_rev.rev
            )));
        }
        new_rev.status = RevisionStatus::Released;
        match &new_rev.supersedes {
            None => new_rev.supersedes = Some(from_rev.clone()),
            Some(existing) if existing != from_rev => {
                return Err(ErpError::Validation(format!(
                    "part '{}' rev '{}' supersedes ('{existing}') does not match from_rev ('{from_rev}')",
                    new_rev.part_id, new_rev.rev
                )));
            }
            Some(_) => {}
        }
        new_rev.validate()?;
        self.check_bom_acyclic(&new_rev)?;

        let new_key = (new_rev.part_id.clone(), new_rev.rev.clone());
        if self.revisions.contains_key(&new_key) {
            return Err(ErpError::Validation(format!(
                "target revision '{}' rev '{}' already exists",
                new_rev.part_id, new_rev.rev
            )));
        }

        let old_key = (new_rev.part_id.clone(), from_rev.clone());
        self.check_supersession_acyclic(&new_rev, Some(&old_key))?;

        let staged_old = if let Some(old) = self.revisions.get(&old_key) {
            if old.status != RevisionStatus::Released {
                return Err(ErpError::Validation(format!(
                    "cannot supersede part '{}' rev '{}' in status {:?}; from_rev must be Released",
                    old.part_id, old.rev, old.status
                )));
            }
            if let Some(existing_sup) = &old.superseded_by {
                return Err(ErpError::Validation(format!(
                    "part '{}' rev '{}' is already superseded by '{existing_sup}'",
                    old.part_id, old.rev
                )));
            }
            if new_rev.effective_from < old.effective_from {
                return Err(ErpError::Validation(format!(
                    "new revision '{}' rev '{}' effective_from ({}) precedes superseded rev '{}' effective_from ({})",
                    new_rev.part_id, new_rev.rev, new_rev.effective_from, old.rev, old.effective_from
                )));
            }

            let mut updated = old.clone();
            updated.status = RevisionStatus::Superseded;
            updated.superseded_by = Some(new_rev.rev.clone());

            if updated
                .effective_to
                .is_none_or(|t| t >= new_rev.effective_from)
            {
                let day_before = new_rev
                    .effective_from
                    .pred_opt()
                    .unwrap_or(new_rev.effective_from);
                updated.effective_to = Some(day_before.max(updated.effective_from));
            }

            if let Some(new_sf) = &new_rev.serial_from {
                if let Some(old_sf) = &updated.serial_from
                    && compare_serial(new_sf, old_sf) != Ordering::Greater
                {
                    return Err(ErpError::Validation(format!(
                        "new revision '{}' rev '{}' serial_from ('{new_sf}') must follow superseded rev '{}' serial_from ('{old_sf}')",
                        new_rev.part_id, new_rev.rev, updated.rev
                    )));
                }
                if updated
                    .serial_to
                    .as_deref()
                    .is_none_or(|t| compare_serial(t, new_sf) != Ordering::Less)
                {
                    let pred = prev_serial(new_sf).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "cannot derive serial_to upper bound preceding '{}' for superseded part '{}' rev '{}'",
                            new_sf, updated.part_id, updated.rev
                        ))
                    })?;
                    if let Some(old_sf) = &updated.serial_from
                        && compare_serial(&pred, old_sf) == Ordering::Less
                    {
                        return Err(ErpError::Validation(format!(
                            "derived serial_to ('{pred}') precedes superseded rev '{}' serial_from ('{old_sf}')",
                            updated.rev
                        )));
                    }
                    updated.serial_to = Some(pred);
                }
            }

            updated.validate()?;
            Some(updated)
        } else {
            if let Some(existing_rel) = self.current_released(&new_rev.part_id) {
                return Err(ErpError::Validation(format!(
                    "cannot supersede unregistered from_rev '{}' for part '{}': active Released revision '{}' exists",
                    from_rev, new_rev.part_id, existing_rel.rev
                )));
            }
            None
        };

        let superseded = if let Some(updated) = staged_old {
            self.revisions.insert(old_key, updated.clone());
            Some(updated)
        } else {
            None
        };

        self.revisions.insert(new_key, new_rev.clone());
        Ok((new_rev, superseded))
    }

    /// Follows the full supersession chain from any historical `(part_id, from_rev)` to the
    /// current terminal replacement, reporting every hop, all required adapter kits in order,
    /// overall interchangeability, and whether the terminal revision is currently buyable (`Released`).
    pub fn resolve_supersession_chain(
        &self,
        part_id: &PartId,
        from_rev: &Revision,
    ) -> ErpResult<SupersessionResolution> {
        let start = self.get(part_id, from_rev).ok_or_else(|| {
            ErpError::NotFound(format!("part '{part_id}' rev '{from_rev}' not found"))
        })?;

        let mut visited: BTreeSet<(PartId, Revision)> = BTreeSet::new();
        visited.insert((start.part_id.clone(), start.rev.clone()));

        let mut current = start;
        let mut hops = Vec::new();
        let mut required_adapter_kits: Vec<PartId> = Vec::new();
        let mut seen_kits: BTreeSet<PartId> = BTreeSet::new();
        let mut non_interchangeable = false;

        while let Some(next_rev) = &current.superseded_by {
            let next_part = current
                .superseded_by_part
                .clone()
                .unwrap_or_else(|| current.part_id.clone());
            let next_key = (next_part.clone(), next_rev.clone());
            if !visited.insert(next_key.clone()) {
                return Err(ErpError::Validation(format!(
                    "circular supersession chain detected at part '{}' rev '{}'",
                    next_part, next_rev
                )));
            }
            let next = self.revisions.get(&next_key).ok_or_else(|| {
                ErpError::NotFound(format!(
                    "broken supersession chain: part '{}' rev '{}' references missing '{}' rev '{}'",
                    current.part_id, current.rev, next_part, next_rev
                ))
            })?;

            match &next.interchangeability {
                Interchangeability::DropIn => {}
                Interchangeability::AdapterRequired(kit) => {
                    if seen_kits.insert(kit.clone()) {
                        required_adapter_kits.push(kit.clone());
                    }
                }
                Interchangeability::NonInterchangeable => {
                    non_interchangeable = true;
                }
            }

            hops.push(SupersessionHop {
                from_part_id: current.part_id.clone(),
                from_rev: current.rev.clone(),
                to_part_id: next.part_id.clone(),
                to_rev: next.rev.clone(),
                effective_from: next.effective_from,
                interchangeability: next.interchangeability.clone(),
            });

            current = next;
        }

        let overall_interchangeability = if non_interchangeable {
            ChainInterchangeability::NonInterchangeable
        } else if !required_adapter_kits.is_empty() {
            ChainInterchangeability::AdapterRequired(required_adapter_kits.clone())
        } else {
            ChainInterchangeability::DropIn
        };

        Ok(SupersessionResolution {
            origin_part_id: start.part_id.clone(),
            origin_rev: start.rev.clone(),
            current_part_id: current.part_id.clone(),
            current_rev: current.rev.clone(),
            current_status: current.status,
            is_buyable: current.status.is_buyable(),
            hops,
            required_adapter_kits,
            overall_interchangeability,
        })
    }
}
