//! The scene every bomcad instrument reads.
//!
//! A scene is a list of named solids. A solid is one triangle mesh as flat arrays, in world
//! millimetres with +Z up, right-handed. A solid may also say which runs of triangles are one
//! CAD face, and what made each face.
//!
//! Loaders (`bomcad-io`) produce this from any file. Queries (`bomcad-query`) and the
//! renderer (`bomcad-render`) read it and nothing else, so the picture and the measurement
//! always describe the same triangles.
use serde_json::Value;

/// One named solid.
#[derive(Clone, Debug, Default)]
pub struct Solid {
    /// `body`, or `body/n` when one body holds several solids.
    pub name: String,
    /// Linear RGB, when the file states a colour.
    pub color: Option<[f64; 3]>,
    pub positions: Vec<[f32; 3]>,
    /// One per position. A loader computes area-weighted normals when the file states none.
    pub normals: Vec<[f32; 3]>,
    /// Per-vertex linear RGB, when the file carries it.
    pub colors: Option<Vec<[f32; 3]>>,
    pub uv: Option<Vec<[f32; 2]>>,
    /// Three per triangle.
    pub indices: Vec<u32>,
    /// Inclusive triangle ranges, one per CAD face, ascending and disjoint. Empty when the file
    /// states no faces.
    pub faces: Vec<[u32; 2]>,
    /// For each face, every record of what made it (`{"src", "op", "via"}`), when the producer
    /// wrote them. `None` when the file carries no such records.
    pub face_sources: Option<Vec<Vec<Value>>>,
    /// Named construction features as the producer wrote them (`{"id", "label", "source", ...}`).
    pub features: Vec<Value>,
}

impl Solid {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// The three corners of triangle `t`.
    pub fn triangle(&self, t: usize) -> [[f32; 3]; 3] {
        let i = &self.indices[t * 3..t * 3 + 3];
        [self.positions[i[0] as usize], self.positions[i[1] as usize], self.positions[i[2] as usize]]
    }

    /// The face holding triangle `t`, when the file states faces.
    pub fn face_of(&self, t: u32) -> Option<usize> {
        let i = self.faces.partition_point(|range| range[1] < t);
        self.faces.get(i).filter(|range| range[0] <= t).map(|_| i)
    }

    /// Every record of what made `face`.
    pub fn sources(&self, face: Option<usize>) -> Option<&[Value]> {
        self.face_sources.as_ref()?.get(face?).map(Vec::as_slice)
    }

    /// Lowest and highest corner, or `None` for an empty solid.
    pub fn bounds(&self) -> Option<[[f64; 3]; 2]> {
        let mut it = self.positions.iter();
        let first = it.next()?;
        let mut lo = first.map(f64::from);
        let mut hi = lo;
        for p in it {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k] as f64);
                hi[k] = hi[k].max(p[k] as f64);
            }
        }
        Some([lo, hi])
    }
}

/// The body a solid belongs to: `pump/2` belongs to `pump`.
pub fn body_name(name: &str) -> &str {
    match name.rsplit_once('/') {
        Some((body, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => body,
        _ => name,
    }
}

/// The kind of file a scene was read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// The flat-array scene file: a JSON header and little-endian arrays (`.mesh`, `.step.mesh`).
    Payload,
    Glb,
    Gltf,
    Stl,
    ThreeMf,
    Obj,
    Step,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Payload => "payload",
            Format::Glb => "glb",
            Format::Gltf => "gltf",
            Format::Stl => "stl",
            Format::ThreeMf => "3mf",
            Format::Obj => "obj",
            Format::Step => "step",
        }
    }
}

/// What one unit of length in the file was read as.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Units {
    Millimetre,
    Centimetre,
    Metre,
    Inch,
    Foot,
}

impl Units {
    /// Millimetres in one unit.
    pub fn to_mm(self) -> f64 {
        match self {
            Units::Millimetre => 1.0,
            Units::Centimetre => 10.0,
            Units::Metre => 1000.0,
            Units::Inch => 25.4,
            Units::Foot => 304.8,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Units::Millimetre => "mm",
            Units::Centimetre => "cm",
            Units::Metre => "m",
            Units::Inch => "in",
            Units::Foot => "ft",
        }
    }

    pub fn parse(text: &str) -> Option<Units> {
        Some(match text.trim().to_ascii_lowercase().as_str() {
            "mm" | "millimetre" | "millimeter" => Units::Millimetre,
            "cm" | "centimetre" | "centimeter" => Units::Centimetre,
            "m" | "metre" | "meter" => Units::Metre,
            "in" | "inch" => Units::Inch,
            "ft" | "foot" => Units::Foot,
            _ => return None,
        })
    }
}

/// The axis that points up in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Up {
    Y,
    Z,
}

/// A file read into world millimetres, +Z up.
#[derive(Clone, Debug)]
pub struct Scene {
    /// SHA-256 of the file's bytes, lowercase hex. Every reply names it, so a measurement can
    /// never be mistaken for one of another file.
    pub digest: String,
    pub format: Format,
    /// What the file's unit was read as before conversion to millimetres.
    pub units: Units,
    /// The axis that pointed up in the file before conversion to +Z.
    pub up: Up,
    pub solids: Vec<Solid>,
    /// Facts from the file's own header (`src`, generator, and the like), passed through to replies.
    pub meta: Value,
}

impl Scene {
    pub fn triangle_count(&self) -> usize {
        self.solids.iter().map(Solid::triangle_count).sum()
    }

    /// Lowest and highest corner of everything, or `None` for an empty scene.
    pub fn bounds(&self) -> Option<[[f64; 3]; 2]> {
        let mut all: Option<[[f64; 3]; 2]> = None;
        for [lo, hi] in self.solids.iter().filter_map(Solid::bounds) {
            all = Some(match all {
                None => [lo, hi],
                Some([a, b]) => [
                    [a[0].min(lo[0]), a[1].min(lo[1]), a[2].min(lo[2])],
                    [b[0].max(hi[0]), b[1].max(hi[1]), b[2].max(hi[2])],
                ],
            });
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bodies_drop_their_solid_number() {
        assert_eq!(body_name("pump/2"), "pump");
        assert_eq!(body_name("pump"), "pump");
        assert_eq!(body_name("in/out"), "in/out");
        assert_eq!(body_name("pump/"), "pump/");
    }

    #[test]
    fn a_triangle_names_its_face() {
        let solid = Solid { faces: vec![[0, 3], [4, 4], [7, 9]], ..Solid::default() };
        assert_eq!(solid.face_of(0), Some(0));
        assert_eq!(solid.face_of(4), Some(1));
        assert_eq!(solid.face_of(5), None);
        assert_eq!(solid.face_of(9), Some(2));
        assert_eq!(solid.face_of(10), None);
    }

    #[test]
    fn units_convert_to_millimetres() {
        assert_eq!(Units::parse("m").unwrap().to_mm(), 1000.0);
        assert_eq!(Units::parse("Inch").unwrap().to_mm(), 25.4);
        assert!(Units::parse("furlong").is_none());
    }
}
