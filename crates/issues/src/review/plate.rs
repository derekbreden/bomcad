use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::Value;

const EPS: f64 = 1e-8;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Circle {
    id: String,
    x: f64,
    y: f64,
    diameter: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Fixture {
    pins: Vec<Circle>,
    min_clearance: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Plate {
    units: String,
    name: String,
    revision: String,
    material: String,
    width: f64,
    height: f64,
    thickness: f64,
    min_wall: f64,
    holes: Vec<Circle>,
    fixture: Option<Fixture>,
}

fn dimension(n: f64, min: f64) -> bool {
    (min..=10_000.).contains(&n) && (n - (n * 1e6).round() / 1e6).abs() < 1e-10
}

fn label(s: &str, limit: usize) -> bool {
    !s.is_empty()
        && s.trim() == s
        && s.encode_utf16().count() <= limit
        && !s.chars().any(char::is_control)
}

impl Circle {
    fn distance(&self, other: &Self) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }

    fn pattern(items: &[Self]) -> bool {
        let mut seen = BTreeSet::new();
        (1..=48).contains(&items.len())
            && items.iter().all(|h| {
                label(&h.id, 6)
                    && h.id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                    && seen.insert(h.id.to_ascii_uppercase())
                    && dimension(h.x, -10_000.)
                    && dimension(h.y, -10_000.)
                    && dimension(h.diameter, 0.01)
            })
    }
}

impl Plate {
    fn fits(&self) -> bool {
        if self.units != "mm"
            || !label(&self.name, 60)
            || !label(&self.revision, 16)
            || !label(&self.material, 60)
            || ![self.width, self.height, self.thickness]
                .into_iter()
                .all(|n| dimension(n, 0.01))
            || !dimension(self.min_wall, 0.)
            || !Circle::pattern(&self.holes)
        {
            return false;
        }
        let wall = |distance: f64| distance > EPS && distance + EPS >= self.min_wall;
        for (i, h) in self.holes.iter().enumerate() {
            if !wall(h.x.min(self.width - h.x).min(h.y).min(self.height - h.y) - h.diameter / 2.)
                || self.holes[..i]
                    .iter()
                    .any(|b| !wall(h.distance(b) - (h.diameter + b.diameter) / 2.))
            {
                return false;
            }
        }
        let Some(f) = &self.fixture else { return true };
        let mut used = BTreeSet::new();
        dimension(f.min_clearance, 0.)
            && Circle::pattern(&f.pins)
            && f.pins.iter().all(|p| {
                self.holes.iter().any(|h| {
                    let gap = (h.diameter - p.diameter) / 2. - h.distance(p);
                    gap > EPS && gap + EPS >= f.min_clearance && used.insert(&h.id)
                })
            })
    }
}

pub(super) fn valid(study: &Value) -> bool {
    let evidence = &study["evidence"];
    let Some(raw) = evidence.get("plate") else {
        return true;
    };
    let Some(batch) = study["quantity"].as_u64() else {
        return false;
    };
    let Some(parts) = study["components"].as_array() else {
        return false;
    };
    let mut blanks = parts
        .iter()
        .filter(|c| c["part_id"] == evidence["proposedPart"]);
    let Some(item) = blanks.next() else {
        return false;
    };
    blanks.next().is_none()
        && item.get("qty_fixed").is_none()
        && item["unit"] == "ea"
        && item["qty_required"]
            .as_str()
            .and_then(|n| n.parse::<f64>().ok())
            == Some(batch as f64)
        && evidence["currentPart"] == evidence["proposedPart"]
        && evidence["layout"].is_null()
        && serde_json::from_value::<Plate>(raw.clone()).is_ok_and(|plate| plate.fits())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn verifies_the_plate_against_both_the_pin_pattern_and_the_reviewed_batch() {
        let study = json!({
            "quantity":12,
            "components":[{"part_id":"BLANK","unit":"ea","qty_required":"12"}],
            "evidence":{"currentPart":"BLANK","proposedPart":"BLANK",
              "plate":{"units":"mm","name":"Pump","revision":"B","material":"6061",
                "width":160,"height":100,"thickness":8,"minWall":5,
                "holes":[{"id":"H1","x":16,"y":16,"diameter":6.6},{"id":"H2","x":80,"y":50,"diameter":36}],
                "fixture":{"minClearance":0.15,"pins":[{"id":"P1","x":16.15,"y":16,"diameter":6}]}
            }}
        });
        assert!(valid(&study));
        for (path, value) in [
            ("/quantity", json!(13)),
            ("/components/0/unit", json!("kg")),
            ("/evidence/plate/holes/0/x", json!(15.9999)),
            ("/evidence/plate/holes/1/y", json!(22)),
            ("/evidence/plate/holes/1/x", json!(22.5)),
            ("/evidence/plate/holes/1/id", json!("h1")),
            ("/evidence/plate/units", json!("in")),
            ("/evidence/plate/fixture/minClearance", json!(0.16)),
            ("/evidence/plate/fixture/pins/0/diameter", json!(6.3)),
        ] {
            let mut altered = study.clone();
            *altered.pointer_mut(path).unwrap() = value;
            assert!(!valid(&altered), "accepted {path}");
        }
        let mut touching = study.clone();
        touching["evidence"]["plate"]["holes"][1] = json!({"id":"H2","x":40,"y":16,"diameter":36});
        assert!(!valid(&touching));
    }
}
