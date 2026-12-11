//! The boolean engine behind solid queries (intersection volume, containment).
//!
//! Native builds use the Manifold C++ engine through `manifold-csg`; WebAssembly builds use the
//! pure-Rust `manifold-rust` port. Both expose the same API.

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::*;

#[cfg(target_arch = "wasm32")]
mod wasm;
#[cfg(target_arch = "wasm32")]
pub use wasm::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_cubes_intersect_in_their_shared_volume() {
        let a = Manifold::cube(10.0, 10.0, 10.0, false);
        let b = a.translate(5.0, 0.0, 0.0);
        assert!((a.intersection(&b).volume() - 500.0).abs() < 1e-9);
        assert!((a.union(&b).volume() - 1500.0).abs() < 1e-9);
    }

    #[test]
    fn a_mesh_round_trips_through_the_engine() {
        let (vertices, stride, indices) = Manifold::cube(2.0, 3.0, 4.0, true).to_mesh_f32();
        let back = Manifold::from_mesh_f32(&vertices, stride, &indices).unwrap();
        assert!((back.volume() - 24.0).abs() < 1e-4);
    }
}
