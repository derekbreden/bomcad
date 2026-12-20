//! The boolean engine behind solid queries (intersection volume, containment).
//!
//! Defaults to the pure-Rust `manifold-rust` engine so native and WebAssembly builds work fully
//! offline without cloning C++ sources. Enable the `native-csg` feature for the C++ backend.

#[cfg(all(not(target_arch = "wasm32"), feature = "native-csg"))]
mod native;
#[cfg(all(not(target_arch = "wasm32"), feature = "native-csg"))]
pub use native::*;

#[cfg(not(all(not(target_arch = "wasm32"), feature = "native-csg")))]
mod wasm;
#[cfg(not(all(not(target_arch = "wasm32"), feature = "native-csg")))]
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
