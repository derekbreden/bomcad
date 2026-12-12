//! Historical Engineering Change Order (ECO) Part Supersession Map with multi-hop chain walking,
//! cycle detection, adapter-kit accumulation, and non-interchangeable boundary enforcement.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{ErpError, ErpResult, PartId};

/// Form/fit/function interchangeability of a historical ECO part supersession.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "kit_part", rename_all = "snake_case")]
pub enum Interchangeability {
    /// Direct form/fit/function drop-in replacement; installs with no retrofit hardware.
    DropIn,
    /// Replacement fits only when ordered and installed together with the specified adapter/retrofit kit.
    AdapterKitRequired(PartId),
    /// Cannot be substituted directly in the field without engineering review or major assembly upgrade.
    NonInterchangeable,
}

/// Single ECO-governed part supersession (`old_part -> new_part`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupersessionRule {
    pub old_part: PartId,
    pub new_part: PartId,
    pub effective_date: NaiveDate,
    pub interchangeability: Interchangeability,
    pub eco_id: String,
    pub notes: String,
}

impl SupersessionRule {
    pub fn new(
        old_part: impl Into<PartId>,
        new_part: impl Into<PartId>,
        effective_date: NaiveDate,
        interchangeability: Interchangeability,
        eco_id: impl Into<String>,
        notes: impl Into<String>,
    ) -> Self {
        Self {
            old_part: old_part.into(),
            new_part: new_part.into(),
            effective_date,
            interchangeability,
            eco_id: eco_id.into(),
            notes: notes.into(),
        }
    }

    pub fn validate(&self) -> ErpResult<()> {
        if self.old_part.as_str().trim().is_empty() || self.new_part.as_str().trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "supersession ECO '{}' old_part and new_part cannot be empty",
                self.eco_id
            )));
        }
        if self.old_part == self.new_part {
            return Err(ErpError::Validation(format!(
                "supersession ECO '{}' cannot map part '{}' to itself",
                self.eco_id, self.old_part
            )));
        }
        if self.eco_id.trim().is_empty() {
            return Err(ErpError::Validation(
                "supersession eco_id cannot be empty".into(),
            ));
        }
        if let Interchangeability::AdapterKitRequired(kit_part) = &self.interchangeability {
            if kit_part.as_str().trim().is_empty() {
                return Err(ErpError::Validation(format!(
                    "supersession ECO '{}' adapter kit part_id cannot be empty",
                    self.eco_id
                )));
            }
            if kit_part == &self.old_part || kit_part == &self.new_part {
                return Err(ErpError::Validation(format!(
                    "supersession ECO '{}' adapter kit '{}' cannot equal old_part '{}' or new_part '{}'",
                    self.eco_id, kit_part, self.old_part, self.new_part
                )));
            }
        }
        Ok(())
    }
}

/// Adapter/retrofit kit required across one or more hops in a resolved supersession chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequiredAdapterKit {
    /// Original kit part specified on the ECO rule.
    pub original_kit_part: PartId,
    /// Current resolved kit part (walking any subsequent ECO supersessions on the kit itself).
    pub resolved_kit_part: PartId,
    pub triggered_by_eco: String,
    pub from_part: PartId,
    pub to_part: PartId,
    pub notes: String,
}

/// Complete multi-hop ECO supersession resolution outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupersessionResolution {
    pub original_part: PartId,
    pub current_part: PartId,
    pub hops: Vec<SupersessionRule>,
    pub required_adapter_kits: Vec<RequiredAdapterKit>,
    pub overall_interchangeability: Interchangeability,
    /// True if a `NonInterchangeable` boundary was reached; engineering review required before shipping.
    pub requires_engineering_review: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by_rule: Option<SupersessionRule>,
    pub compatibility_notes: Vec<String>,
}

/// Registry of historical ECO supersession rules supporting 20+ year spare-parts chain resolution.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SupersessionMap {
    rules_by_old: BTreeMap<PartId, Vec<SupersessionRule>>,
}

impl SupersessionMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_rule(&mut self, rule: SupersessionRule) -> ErpResult<()> {
        rule.validate()?;
        let entry = self.rules_by_old.entry(rule.old_part.clone()).or_default();
        if let Some(existing) = entry.iter().find(|r| r.effective_date == rule.effective_date) {
            return Err(ErpError::Validation(format!(
                "ambiguous same-date supersession rule for '{}' on {}: ECO '{}' (-> '{}') conflicts with existing ECO '{}' (-> '{}')",
                rule.old_part,
                rule.effective_date,
                rule.eco_id,
                rule.new_part,
                existing.eco_id,
                existing.new_part
            )));
        }
        entry.push(rule);
        entry.sort_by(|a, b| a.effective_date.cmp(&b.effective_date).then(a.eco_id.cmp(&b.eco_id)));
        Ok(())
    }

    pub fn active_rule(&self, old_part: &PartId, as_of: Option<NaiveDate>) -> Option<&SupersessionRule> {
        self.select_next_rule(old_part, None, as_of).ok().flatten()
    }

    fn select_next_rule(
        &self,
        old_part: &PartId,
        min_date: Option<NaiveDate>,
        as_of: Option<NaiveDate>,
    ) -> ErpResult<Option<&SupersessionRule>> {
        let Some(list) = self.rules_by_old.get(old_part) else {
            return Ok(None);
        };
        let candidates: Vec<&SupersessionRule> = list
            .iter()
            .filter(|r| {
                min_date.is_none_or(|min_d| r.effective_date >= min_d)
                    && as_of.is_none_or(|max_d| r.effective_date <= max_d)
            })
            .collect();
        let Some(latest_date) = candidates.iter().map(|r| r.effective_date).max() else {
            return Ok(None);
        };
        let at_latest: Vec<&SupersessionRule> = candidates
            .into_iter()
            .filter(|r| r.effective_date == latest_date)
            .collect();
        if at_latest.len() > 1 {
            let branches: Vec<String> = at_latest
                .iter()
                .map(|r| format!("{} -> {}", r.eco_id, r.new_part))
                .collect();
            return Err(ErpError::Validation(format!(
                "ambiguous same-date supersession rules for '{}' on {}: [{}]",
                old_part,
                latest_date,
                branches.join(", ")
            )));
        }
        let chosen = at_latest[0];
        chosen.validate()?;
        Ok(Some(chosen))
    }

    /// Walks multi-hop ECO supersessions from `start_part` to its latest interchangeable replacement,
    /// enforcing chronological monotonicity (so recall rollbacks terminate cleanly), detecting
    /// true same-date cycles and ambiguous same-date branches, accumulating every required adapter
    /// kit (excluding consolidated kits matching the final part), and halting cleanly at any
    /// `NonInterchangeable` boundary.
    pub fn resolve_chain(
        &self,
        start_part: &PartId,
        as_of: Option<NaiveDate>,
    ) -> ErpResult<SupersessionResolution> {
        self.resolve_chain_inner(start_part, as_of, 0)
    }

    fn resolve_chain_inner(
        &self,
        start_part: &PartId,
        as_of: Option<NaiveDate>,
        depth: usize,
    ) -> ErpResult<SupersessionResolution> {
        if depth > 8 {
            return Err(ErpError::Validation(format!(
                "adapter kit supersession recursion limit exceeded at '{}'",
                start_part
            )));
        }

        let mut last_effective_date: Option<NaiveDate> = None;
        let mut same_date_visited: BTreeSet<PartId> = BTreeSet::new();
        let mut part_kit_checkpoint: BTreeMap<PartId, usize> = BTreeMap::new();
        part_kit_checkpoint.insert(start_part.clone(), 0);

        let mut current = start_part.clone();
        let mut hops: Vec<SupersessionRule> = Vec::new();
        let mut required_adapter_kits: Vec<RequiredAdapterKit> = Vec::new();
        let mut seen_kits: BTreeSet<PartId> = BTreeSet::new();
        let mut notes: Vec<String> = Vec::new();
        let mut requires_engineering_review = false;
        let mut blocked_by_rule: Option<SupersessionRule> = None;

        while let Some(rule) = self.select_next_rule(&current, last_effective_date, as_of)? {
            match last_effective_date {
                Some(prev_date) if rule.effective_date == prev_date => {
                    if !same_date_visited.insert(rule.new_part.clone()) {
                        return Err(ErpError::Validation(format!(
                            "supersession cycle detected involving '{}' -> '{}' (ECO {})",
                            rule.old_part, rule.new_part, rule.eco_id
                        )));
                    }
                }
                _ => {
                    same_date_visited.clear();
                    same_date_visited.insert(rule.old_part.clone());
                    same_date_visited.insert(rule.new_part.clone());
                    last_effective_date = Some(rule.effective_date);
                }
            }

            match &rule.interchangeability {
                Interchangeability::DropIn => {
                    notes.push(format!(
                        "[{} | {}] {} -> {} (Drop-In): {}",
                        rule.eco_id, rule.effective_date, rule.old_part, rule.new_part, rule.notes
                    ));
                    hops.push(rule.clone());
                    current = rule.new_part.clone();
                    if let Some(&saved_len) = part_kit_checkpoint.get(&current) {
                        if required_adapter_kits.len() > saved_len {
                            required_adapter_kits.truncate(saved_len);
                            seen_kits = required_adapter_kits
                                .iter()
                                .map(|k| k.resolved_kit_part.clone())
                                .collect();
                        }
                    } else {
                        part_kit_checkpoint.insert(current.clone(), required_adapter_kits.len());
                    }
                }
                Interchangeability::AdapterKitRequired(kit_part) => {
                    // Also walk any supersessions on the adapter kit itself!
                    let kit_res = self.resolve_chain_inner(kit_part, as_of, depth + 1)?;
                    let resolved_kit = kit_res.current_part.clone();
                    if kit_res.requires_engineering_review {
                        requires_engineering_review = true;
                        blocked_by_rule = kit_res.blocked_by_rule.or_else(|| Some(rule.clone()));
                        notes.push(format!(
                            "[{} | {}] {} -> {} (BLOCKED — adapter kit '{}' requires engineering review): {}",
                            rule.eco_id,
                            rule.effective_date,
                            rule.old_part,
                            rule.new_part,
                            kit_part,
                            rule.notes
                        ));
                        for kn in kit_res.compatibility_notes {
                            notes.push(format!("  (kit supersession) {kn}"));
                        }
                        hops.push(rule.clone());
                        break;
                    }
                    notes.push(format!(
                        "[{} | {}] {} -> {} (Adapter Kit Required: {}): {}",
                        rule.eco_id,
                        rule.effective_date,
                        rule.old_part,
                        rule.new_part,
                        resolved_kit,
                        rule.notes
                    ));
                    for kn in kit_res.compatibility_notes {
                        notes.push(format!("  (kit supersession) {kn}"));
                    }
                    if let Some(&saved_len) = part_kit_checkpoint.get(&rule.new_part) {
                        if required_adapter_kits.len() > saved_len {
                            required_adapter_kits.truncate(saved_len);
                            seen_kits = required_adapter_kits
                                .iter()
                                .map(|k| k.resolved_kit_part.clone())
                                .collect();
                        }
                    } else {
                        if seen_kits.insert(resolved_kit.clone()) {
                            required_adapter_kits.push(RequiredAdapterKit {
                                original_kit_part: kit_part.clone(),
                                resolved_kit_part: resolved_kit,
                                triggered_by_eco: rule.eco_id.clone(),
                                from_part: rule.old_part.clone(),
                                to_part: rule.new_part.clone(),
                                notes: rule.notes.clone(),
                            });
                        }
                        for sub_kit in kit_res.required_adapter_kits {
                            if seen_kits.insert(sub_kit.resolved_kit_part.clone()) {
                                required_adapter_kits.push(sub_kit);
                            }
                        }
                    }
                    hops.push(rule.clone());
                    current = rule.new_part.clone();
                    part_kit_checkpoint
                        .entry(current.clone())
                        .or_insert(required_adapter_kits.len());
                }
                Interchangeability::NonInterchangeable => {
                    requires_engineering_review = true;
                    notes.push(format!(
                        "[{} | {}] {} -> {} (NON-INTERCHANGEABLE — engineering review required): {}",
                        rule.eco_id, rule.effective_date, rule.old_part, rule.new_part, rule.notes
                    ));
                    blocked_by_rule = Some(rule.clone());
                    hops.push(rule.clone());
                    break;
                }
            }
        }

        // Exclude any adapter kit that consolidated into the final replacement part `current`
        // (e.g. PART-A -> PART-B with kit KIT-1, and KIT-1 -> PART-B) to prevent double-billing.
        let kits_before = required_adapter_kits.len();
        required_adapter_kits.retain(|k| k.resolved_kit_part != current);
        if required_adapter_kits.len() < kits_before {
            notes.push(format!(
                "Adapter kit consolidated into final replacement part '{}' (omitted separate kit line to prevent double-billing).",
                current
            ));
        }

        if hops.is_empty() {
            notes.push(format!(
                "Part '{}' is current (no ECO supersessions).",
                start_part
            ));
        }

        let overall_interchangeability = if requires_engineering_review {
            Interchangeability::NonInterchangeable
        } else if let Some(first_kit) = required_adapter_kits.first() {
            Interchangeability::AdapterKitRequired(first_kit.resolved_kit_part.clone())
        } else {
            Interchangeability::DropIn
        };

        Ok(SupersessionResolution {
            original_part: start_part.clone(),
            current_part: current,
            hops,
            required_adapter_kits,
            overall_interchangeability,
            requires_engineering_review,
            blocked_by_rule,
            compatibility_notes: notes,
        })
    }
}
