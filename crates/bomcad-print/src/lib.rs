//! BOMCAD 3D-print toolpath playback decoder, G-code / `.gcode.3mf` parser,
//! project plate discovery, and built-in sample plate generator.

pub mod catalog;
pub mod gcode;
pub mod replay;
pub mod sample;
pub mod types;

pub use catalog::{discover_plates, load_playback_for_id, parse_filament_grams};
pub use gcode::{
    FilamentUsage, Gcode3mfMetadata, GcodeHeaderMeta, parse_gcode_3mf_file,
    parse_gcode_3mf_reader, parse_gcode_file, parse_gcode_str, peek_gcode_3mf_metadata,
    peek_gcode_header,
};
pub use replay::{
    ReplayHeader, compute_bounds, decode_replay_bytes, decode_replay_file, decode_replay_json,
    interpolate_track, peek_replay_header, road_kind_from_feature,
};
pub use sample::{
    BRACKET_MATERIAL_ID, BRACKET_PLATE_ID, GASKET_MATERIAL_ID, GASKET_PLATE_ID, sample_plates,
    sample_playback,
};
pub use types::{
    PlatePartRef, PlateSummary, PrintPlayback, PrintRoad, RelatedPrintRef, RoadKind, TrackSample,
};
