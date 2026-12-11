//! A fit on a stage: the two parts, their clearance colours, seated and apart.

use anyhow::{Result, bail};
use bomcad_render::viewport::Viewport;
use bomcad_service::{Companion, Service, StageSpec};
use std::sync::Arc;

/// Puts `spec`'s fit on `viewport` and returns what poses and colours it.
pub fn open(_viewport: &Arc<Viewport>, _service: &Service, _spec: &StageSpec, _keep_camera: bool) -> Result<Arc<dyn Companion>> {
    bail!("this build cannot show a fit yet")
}
