//! The rules file: clearances, interferences and trial moves that must hold.
use crate::{Problem, toml_lines};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const FILE: &str = "bomcad.rules.toml";

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RulesFile {
    /// The scene the rules measure, as a `[scenes]` alias or a path from the rules file's folder.
    pub scene: Option<String>,
    #[serde(default, rename = "rule")]
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub name: String,
    /// Two selectors whose solid clearance is held to `min` (and `max`, when given).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<[String; 2]>,
    /// Two selectors whose intersection volume is held to `max`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap: Option<[String; 2]>,
    /// One solid moved by `by` and held to `max` intersection volume against `against`.
    #[serde(default, rename = "move", skip_serializing_if = "Option::is_none")]
    pub moved: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub against: Option<String>,
    /// Positions tested along `by`, evenly spaced and ending at the full move. 1 tests the end only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// Pairs meant to touch or interpenetrate, skipped by an overlap rule.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<[String; 2]>,
}

impl Rule {
    pub fn validate(&self) -> Result<()> {
        let kinds = [self.gap.is_some(), self.overlap.is_some(), self.moved.is_some()].iter().filter(|k| **k).count();
        ensure!(kinds == 1, "a rule needs exactly one of gap, overlap or move");
        for limit in [self.min, self.max].into_iter().flatten() {
            ensure!(limit.is_finite() && limit >= 0.0, "limits are finite nonnegative numbers");
        }
        if self.gap.is_some() {
            ensure!(self.min.is_some() || self.max.is_some(), "a gap rule needs min or max (mm)");
            ensure!(
                self.by.is_none() && self.against.is_none() && self.steps.is_none() && self.allow.is_empty(),
                "a gap rule takes only gap, min and max"
            );
        }
        if self.overlap.is_some() {
            ensure!(self.max.is_some(), "an overlap rule needs max (mm³)");
            ensure!(
                self.min.is_none() && self.by.is_none() && self.against.is_none() && self.steps.is_none(),
                "an overlap rule takes only overlap, max and allow"
            );
        }
        if self.moved.is_some() {
            let by = self.by.ok_or_else(|| anyhow::anyhow!("a move rule needs by = [x, y, z] (mm)"))?;
            ensure!(by.iter().all(|v| v.is_finite()), "by must be finite");
            ensure!(self.max.is_some(), "a move rule needs max (mm³)");
            ensure!(self.min.is_none() && self.allow.is_empty(), "a move rule takes only move, by, against, steps and max");
            ensure!(self.steps.is_none_or(|s| (1..=1000).contains(&s)), "steps is between 1 and 1000");
        }
        Ok(())
    }

    pub fn kind(&self) -> &'static str {
        if self.gap.is_some() {
            "gap"
        } else if self.overlap.is_some() {
            "overlap"
        } else {
            "move"
        }
    }
}

/// Reads a rules file's text. `file` is how problems name it. A rule that fails its checks is
/// left out and reported; a file that is not a rules file at all is `None`.
pub fn read(text: &str, file: &str) -> (Option<RulesFile>, Vec<Problem>) {
    let mut problems = Vec::new();
    let parsed: RulesFile = match toml::from_str(text) {
        Ok(parsed) => parsed,
        Err(e) => {
            let line = e.span().map(|s| toml_lines::line_at(text, s.start));
            let message = e.message().to_owned();
            let key = message.split('`').nth(1).filter(|_| message.starts_with("unknown field")).map(str::to_owned);
            problems.push(Problem { file: file.into(), line, key, message: format!("not a rules file: {message}") });
            return (None, problems);
        }
    };
    if parsed.rules.is_empty() {
        problems.push(Problem { file: file.into(), line: None, key: None, message: "the rules file holds no [[rule]]".into() });
    }
    let mut kept = Vec::new();
    for (entry, rule) in parsed.rules.into_iter().enumerate() {
        if let Err(e) = rule.validate() {
            let line = toml_lines::line_of(text, &toml_lines::Place { table: "rule", entry, key: None });
            problems.push(Problem { file: file.into(), line, key: Some("rule".into()), message: format!("rule {:?}: {e}", rule.name) });
        } else if kept.iter().any(|r: &Rule| r.name == rule.name) {
            let line = toml_lines::line_of(text, &toml_lines::Place { table: "rule", entry, key: Some("name") });
            problems.push(Problem { file: file.into(), line, key: Some("rule.name".into()), message: format!("rule {:?} is named twice", rule.name) });
        } else {
            kept.push(rule);
        }
    }
    (Some(RulesFile { scene: parsed.scene, rules: kept }), problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_must_say_what_it_measures() {
        let problems = |text: &str| read(text, FILE).1;
        assert!(problems("[[rule]]\nname = \"x\"\ngap = [\"a\", \"b\"]\nmin = 3.0\n").is_empty());
        let p = problems("[[rule]]\nname = \"ok\"\ngap = [\"a\", \"b\"]\nmin = 1.0\n\n[[rule]]\nname = \"x\"\ngap = [\"a\", \"b\"]\n");
        assert_eq!((p[0].line, p[0].message.as_str()), (Some(6), "rule \"x\": a gap rule needs min or max (mm)"));
        assert!(!problems("[[rule]]\nname = \"x\"\nmove = \"a\"\nmax = 0.0\n").is_empty());
        assert!(problems("[[rule]]\nname = \"x\"\noverlap = [\"*\", \"*\"]\nmax = 0.5\nallow = [[\"a*\", \"b*\"]]\n").is_empty());
        let p = problems("[[rule]]\nname = \"x\"\noverlap = [\"*\", \"*\"]\nmax = 0.5\nmystery = 1\n");
        assert_eq!((p[0].line, p[0].key.as_deref()), (Some(5), Some("mystery")));
        let (file, p) = read("", FILE);
        assert_eq!(file.unwrap().rules, vec![]);
        assert_eq!(p[0].message, "the rules file holds no [[rule]]");
    }
}
