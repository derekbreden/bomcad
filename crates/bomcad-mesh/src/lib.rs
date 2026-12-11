//! `bomcad-mesh` — Pure-Rust CAD & 3D mesh loader, feature-edge extractor,
//! BVH spatial query engine, and built-in hardware sample assembly for BOMCAD.

pub mod edges;
pub mod formats;
pub mod sample;
pub mod spatial;
pub mod step_mesh;
pub mod step_npz;
pub mod types;

pub use edges::extract_feature_edges;
pub use formats::{
    load_scene, parse_3mf_bytes, parse_gltf_bytes, parse_obj_bytes, parse_step_ascii,
    parse_stl_bytes, sha256_bytes, sha256_file,
};
pub use sample::{
    build_sample_change_pair, build_sample_part_scene, build_sample_scene, sample_change_ids,
    sample_part_keys,
};
pub use spatial::{
    BvhOverlapInfo, BvhRayHit, SolidBvh, check_overlap, compute_fit, measure_gap, raycast_scene,
    section_scene, where_solid,
};
pub use step_mesh::{
    DEFAULT_SOLID_COLOR, FinishEntry, FinishTable, load_step_mesh, load_step_mesh_bytes,
    write_step_mesh_v3,
};
pub use step_npz::{load_step_npz, load_step_npz_bytes};
pub use types::*;
