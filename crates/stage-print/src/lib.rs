//! A sliced print on a stage: the plate, the toolpaths and their playback.

use anyhow::{Result, bail};
use bomcad_render::viewport::Viewport;
use bomcad_service::{Companion, Service, StageSpec};
use std::sync::Arc;

/// Puts `spec`'s print on `viewport` and returns what plays it.
pub fn open(_viewport: &Arc<Viewport>, _service: &Service, _spec: &StageSpec, _keep_camera: bool) -> Result<Arc<dyn Companion>> {
    bail!("this build cannot show a print yet")
}
