//! A pair of prepared models stays in its common world frame for both comparison and gap queries.
use super::{guarded, hand_out, input, open, prepared, register, set_error};
use anyhow::{Result, bail, ensure};
use bomcad_compare::{FLOOR_MM, Options, compare};
use bomcad_io::{LoadOptions, decode, write_payload};
use bomcad_scene::{Format, Scene, Units};
use serde_json::json;

/// Model formats: 0 = flat payload, 1 = STL, 2 = GLB. Units: 0 = native, 1 = mm, 2 = inches, 3 = metres.
///
/// # Safety
/// `ptr` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bomcad_open_revision(
    ptr: *const u8,
    len: usize,
    format: u32,
    units: u32,
) -> u32 {
    register(|| {
        let bytes = unsafe { input(ptr, len)? };
        let format = match format {
            0 if units == 0 => return open(bytes),
            1 if units != 0 => Format::Stl,
            2 => Format::Glb,
            _ => bail!("check the file format and units"),
        };
        let units = match units {
            0 => None,
            1 => Some(Units::Millimetre),
            2 => Some(Units::Inch),
            3 => Some(Units::Metre),
            _ => bail!("choose millimetres, inches or metres"),
        };
        decode(bytes, format, &LoadOptions { units, up: None }, None)
    })
}

/// Use explicit, one-to-one pairs. A scene may contain repeated names, reserved prefixes or
/// a file digest shared with a differently scaled import. None of those determine correspondence.
fn revisions(mut earlier: Scene, mut later: Scene, pairs: &[[usize; 2]]) -> Result<Vec<u8>> {
    let mut paired = vec![None; earlier.solids.len()];
    let mut taken = vec![false; later.solids.len()];
    for &[a, b] in pairs {
        ensure!(
            a < paired.len() && b < taken.len(),
            "the selected solid is missing"
        );
        ensure!(
            paired[a].is_none() && !taken[b],
            "a solid can have only one partner"
        );
        paired[a] = Some(b);
        taken[b] = true;
    }
    earlier.digest.clear();
    later.digest.clear();
    for (i, solid) in earlier.solids.iter_mut().enumerate() {
        solid.name = paired[i].map_or_else(|| format!("a{i}"), |other| format!("b{other}"));
    }
    for (i, solid) in later.solids.iter_mut().enumerate() {
        solid.name = format!("b{i}");
    }
    for solid in earlier.solids.iter_mut().chain(&mut later.solids) {
        solid.color = None;
        solid.colors = None;
    }
    let mut comparison = compare(&earlier, &later, &Options::default())?;
    comparison.scene.meta = json!({ "comparison": comparison.summary, "floor_mm": FLOOR_MM });
    write_payload(&comparison.scene)
}

/// `pairs` is a JSON list of zero-based [earlier, later] indices. Returns a flat scene whose
/// header includes the comparison summary, or zero with a message in `bomcad_last_error`.
///
/// # Safety
/// `ptr` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bomcad_compare(
    earlier: u32,
    later: u32,
    ptr: *const u8,
    len: usize,
) -> u64 {
    let result = guarded(|| {
        let pairs: Vec<[usize; 2]> = serde_json::from_slice(unsafe { input(ptr, len)? })?;
        let a = prepared(earlier)?;
        let b = prepared(later)?;
        revisions((**a.scene()).clone(), (**b.scene()).clone(), &pairs)
    });
    match result {
        Ok(bytes) => hand_out(&bytes),
        Err(error) => {
            set_error(format!("{error:#}"));
            0
        }
    }
}
