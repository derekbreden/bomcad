//! The comparison's layer on the stage: which version of each solid is drawn where, the tints of
//! the difference, and the wipe's divider.

use bomcad_compare::{ADDED, KEPT, REMOVED, WAS, colors};
use bomcad_render::gpu::{self, Layer, LayerKit, Phase};
use bomcad_render::job::{Job, Side, Surface, Wipe};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// How faint what was removed is drawn.
const REMOVED_OPACITY: f32 = 0.4;

/// How the two versions are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The earlier version left of a divider, the current right.
    Wipe,
    /// The current version, what was added tinted and what was removed faint.
    Difference,
    /// One version at a time.
    Flip,
}

impl Mode {
    pub fn parse(text: &str) -> anyhow::Result<Mode> {
        match text {
            "wipe" => Ok(Mode::Wipe),
            "difference" => Ok(Mode::Difference),
            "flip" => Ok(Mode::Flip),
            other => anyhow::bail!("a comparison is wipe, difference or flip, not {other:?}"),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::Wipe => "wipe",
            Mode::Difference => "difference",
            Mode::Flip => "flip",
        }
    }
}

/// The solids of the compare scene, by what happened to them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Names {
    /// Changed solids, by their names in the current version.
    pub changed: Vec<String>,
    /// Of those, the ones open in either version: drawn coloured by distance.
    pub open: Vec<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

/// Everything the layer draws, as the companion last set it.
#[derive(Clone, Debug)]
pub struct Picture {
    pub mode: Mode,
    /// Where the divider stands, 0 (left) to 1.
    pub wipe: f64,
    /// Flip is showing the earlier version.
    pub flipped: bool,
    /// The comparison's solids; `None` while the stage shows the current version alone.
    pub names: Option<Names>,
}

pub struct CompareLayer {
    picture: Mutex<Picture>,
    pipeline: OnceLock<wgpu::RenderPipeline>,
}

fn css(hex: u32) -> String {
    format!("#{hex:06x}")
}

fn prefixed(prefix: &str, names: &[String]) -> Vec<String> {
    names.iter().map(|n| format!("{prefix}{n}")).collect()
}

impl CompareLayer {
    pub fn new(picture: Picture) -> CompareLayer {
        CompareLayer { picture: Mutex::new(picture), pipeline: OnceLock::new() }
    }

    pub fn picture(&self) -> MutexGuard<'_, Picture> {
        self.picture.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Layer for CompareLayer {
    fn adjust(&self, job: &mut Job) {
        let picture = self.picture().clone();
        let Some(names) = &picture.names else { return };
        let pieces = [format!("{KEPT}*"), format!("{ADDED}*"), format!("{REMOVED}*")];
        let after: Vec<String> = names.changed.iter().chain(&names.added).cloned().collect();
        match (picture.mode, picture.flipped) {
            (Mode::Wipe, _) => {
                job.wipe = Some(picture.wipe);
                job.hide.extend(pieces);
                job.materials.push(Surface { names: after, wipe: Some(Wipe::After), ..Surface::default() });
                job.materials.push(Surface { names: vec![format!("{WAS}*")], wipe: Some(Wipe::Before), ..Surface::default() });
            }
            (Mode::Flip, false) => {
                job.hide.push(format!("{WAS}*"));
                job.hide.extend(pieces);
            }
            (Mode::Flip, true) => {
                job.hide.extend(after);
                job.hide.extend(pieces);
            }
            (Mode::Difference, _) => {
                job.hide.extend(names.changed.iter().cloned());
                job.hide.extend(prefixed(WAS, &names.changed));
                let added = css(colors::ADDED);
                let removed = css(colors::REMOVED);
                // Where what was removed meets what was kept, its faces look into the kept solid: drawn
                // from the front alone, only the surface the earlier version stood out to shows.
                let faint = |names: Vec<String>| Surface {
                    names,
                    color: Some(removed.clone()),
                    opacity: REMOVED_OPACITY,
                    depth_write: Some(false),
                    side: Side::Front,
                    ..Surface::default()
                };
                job.materials.push(Surface { names: names.added.clone(), color: Some(added.clone()), cap: Some(added.clone()), ..Surface::default() });
                job.materials.push(Surface { names: vec![format!("{ADDED}*")], color: Some(added.clone()), cap: Some(added), ..Surface::default() });
                job.materials.push(faint(vec![format!("{REMOVED}*")]));
                job.materials.push(faint(prefixed(WAS, &names.removed)));
                if !names.open.is_empty() {
                    job.materials.push(Surface { names: prefixed(KEPT, &names.open), vertex_colors: true, ..Surface::default() });
                }
            }
        }
    }

    fn draw(&self, phase: Phase, pass: &mut wgpu::RenderPass<'_>, kit: &LayerKit) {
        let shown = {
            let picture = self.picture();
            picture.mode == Mode::Wipe && picture.names.is_some() && picture.wipe > 0.0 && picture.wipe < 1.0
        };
        if phase != Phase::Overlay || !shown {
            return;
        }
        let pipeline = self.pipeline.get_or_init(|| divider(kit.gpu));
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, kit.frame, &[]);
        pass.draw(0..6, 0..1);
    }
}

fn divider(gpu: &gpu::Gpu) -> wgpu::RenderPipeline {
    let device = &gpu.device;
    let source = format!("{}\n{}", gpu::COMMON_WGSL, include_str!("divider.wgsl"));
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("wipe divider"), source: wgpu::ShaderSource::Wgsl(source.into()) });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("wipe divider"),
        bind_group_layouts: &[Some(gpu.frame_layout())],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("wipe divider"),
        layout: Some(&layout),
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_divider"), compilation_options: Default::default(), buffers: &[] },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: gpu::DEPTH,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState { count: gpu::SAMPLES, mask: !0, alpha_to_coverage_enabled: false },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_divider"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format: gpu::COLOR, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    })
}
