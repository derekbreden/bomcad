//! What the toolpath colours mean: the legend's groups, the colour of each, and the ramps for
//! height and speed.

use bomcad_print::Feature;

/// A legend entry: the features one switch shows and hides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Part,
    Support,
    Interface,
    Bridge,
    Skirt,
    Tower,
    Travel,
}

impl Group {
    pub const ALL: [Group; 7] = [
        Group::Part,
        Group::Support,
        Group::Interface,
        Group::Bridge,
        Group::Skirt,
        Group::Tower,
        Group::Travel,
    ];

    /// The group's name in a view's state and in commands.
    pub fn key(self) -> &'static str {
        match self {
            Group::Part => "part",
            Group::Support => "support",
            Group::Interface => "interface",
            Group::Bridge => "bridge",
            Group::Skirt => "skirt",
            Group::Tower => "tower",
            Group::Travel => "travel",
        }
    }

    /// The legend's words for it.
    pub fn title(self) -> &'static str {
        match self {
            Group::Part => "Model",
            Group::Support => "Support",
            Group::Interface => "Support interface",
            Group::Bridge => "Bridge and overhang",
            Group::Skirt => "Skirt and brim",
            Group::Tower => "Prime tower",
            Group::Travel => "Travel",
        }
    }

    pub fn parse(key: &str) -> Option<Group> {
        Group::ALL.into_iter().find(|g| g.key() == key)
    }

    pub fn of(feature: Feature) -> Group {
        match feature {
            Feature::OuterWall
            | Feature::InnerWall
            | Feature::Infill
            | Feature::SolidInfill
            | Feature::TopSurface
            | Feature::BottomSurface
            | Feature::Ironing => Group::Part,
            Feature::Bridge | Feature::Overhang => Group::Bridge,
            Feature::Support => Group::Support,
            Feature::SupportInterface => Group::Interface,
            Feature::SkirtBrim | Feature::Custom => Group::Skirt,
            Feature::PrimeTower => Group::Tower,
            Feature::Travel | Feature::Wipe => Group::Travel,
        }
    }

    /// The group's colour when colouring by type, sRGB.
    pub fn color(self) -> [u8; 3] {
        match self {
            Group::Part => [0xE6, 0xDF, 0xD0],
            Group::Support => [0x86, 0xAE, 0xDE],
            Group::Interface => [0x52, 0xBF, 0x9B],
            Group::Bridge => [0xE0, 0x7E, 0xB8],
            Group::Skirt => [0xC4, 0xA4, 0x6C],
            Group::Tower => [0xA3, 0x93, 0xDC],
            Group::Travel => [0x9A, 0xDB, 0xFF],
        }
    }

    pub fn bit(self) -> u32 {
        1 << self as u32
    }
}

/// How much lighter or darker each feature of a group is drawn than the group's colour, so the
/// walls, infill and surfaces of the part read apart in one colour. Indexed by `Feature`.
pub const SHADE: [f32; 16] = [
    1.0, 0.86, 0.74, 0.82, 1.06, 0.9, 1.0, 0.9, 1.0, 1.0, 1.0, 1.0, 1.06, 1.0, 1.0, 1.0,
];

/// What the toolpath colours mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coloring {
    Type,
    Height,
    Speed,
    Filament,
}

impl Coloring {
    pub const ALL: [Coloring; 4] = [
        Coloring::Type,
        Coloring::Height,
        Coloring::Speed,
        Coloring::Filament,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Coloring::Type => "type",
            Coloring::Height => "height",
            Coloring::Speed => "speed",
            Coloring::Filament => "filament",
        }
    }

    pub fn parse(key: &str) -> Option<Coloring> {
        Coloring::ALL.into_iter().find(|c| c.key() == key)
    }
}

/// Low to high: the ramp a height colours along, sRGB.
pub const HEIGHT_RAMP: [[u8; 3]; 4] = [
    [0x2F, 0x5D, 0x8C],
    [0x3B, 0xA0, 0xA6],
    [0x9C, 0xC9, 0x6B],
    [0xF2, 0xC1, 0x4E],
];

/// Slow to fast: the ramp a speed colours along, sRGB.
pub const SPEED_RAMP: [[u8; 3]; 4] = [
    [0x3D, 0x6F, 0xD9],
    [0x46, 0xB3, 0x9D],
    [0xF0, 0xB8, 0x4A],
    [0xE3, 0x5D, 0x4F],
];

/// The colour a filament is drawn in when its file states none, sRGB.
pub const NO_FILAMENT_COLOR: [u8; 3] = [0xC8, 0xC8, 0xC8];

/// The bed, its lines every 10 mm and every 50 mm, and its edge, sRGB.
pub const PLATE: [u8; 3] = [0x40, 0x4A, 0x50];
pub const PLATE_LINE: [u8; 3] = [0x52, 0x5E, 0x65];
pub const PLATE_LINE_MAJOR: [u8; 3] = [0x62, 0x6F, 0x77];
pub const PLATE_EDGE: [u8; 3] = [0x7A, 0x88, 0x90];

pub fn hex(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// `#RRGGBB` (or `RRGGBB`, with or without a trailing alpha) as sRGB bytes.
pub fn parse_hex(text: &str) -> Option<[u8; 3]> {
    let t = text.trim().trim_start_matches('#');
    if t.len() < 6 || !t.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&t[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// An sRGB byte colour as linear RGB, for the shaders.
pub fn linear(c: [u8; 3]) -> [f32; 4] {
    let f = |v: u8| {
        let s = v as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    [f(c[0]), f(c[1]), f(c[2]), 1.0]
}
