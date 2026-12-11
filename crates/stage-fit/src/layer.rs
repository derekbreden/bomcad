//! The fit's layer on the stage: the two parts in their colours with everything else faint, side
//! `a` moved apart, the section, the clearance map over the meeting surfaces, and the ring and tag
//! at the tightest point.

use crate::colors;
use bomcad_render::gpu::{self, Layer, LayerKit, Phase};
use bomcad_render::image::Image;
use bomcad_render::job::{Framing, Job, Moved, Section, Surface};
use bytemuck::{Pod, Zeroable};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use wgpu::util::DeviceExt;

/// How long side `a` takes to move between seated and apart.
pub(crate) const SLIDE: Duration = Duration::from_millis(300);
/// The ring around the tightest point, and its line, in points.
const RING_PT: f32 = 9.0;
const RING_LINE_PT: f32 = 2.0;

/// Side `a` moving from one place to another.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Slide {
    pub from: [f64; 3],
    pub to: [f64; 3],
    pub start: Instant,
}

impl Slide {
    pub fn still(at: [f64; 3]) -> Slide {
        Slide { from: at, to: at, start: Instant::now() - SLIDE }
    }

    /// Where side `a` is drawn now.
    pub fn at(&self) -> [f64; 3] {
        let t = (self.start.elapsed().as_secs_f64() / SLIDE.as_secs_f64()).clamp(0.0, 1.0);
        let t = t * t * (3.0 - 2.0 * t);
        std::array::from_fn(|k| self.from[k] + (self.to[k] - self.from[k]) * t)
    }

    pub fn moving(&self) -> bool {
        self.from != self.to && self.start.elapsed() < SLIDE
    }
}

/// A meeting patch as the GPU takes it.
pub(crate) struct Patch {
    pub positions: Vec<[f32; 3]>,
    pub clearance: Vec<f32>,
    pub indices: Vec<u32>,
}

/// Everything the layer draws, as the companion last set it.
pub(crate) struct Picture {
    pub map: bool,
    pub section: Option<Section>,
    pub slide: Slide,
    /// Side `a`'s patch, then side `b`'s; `None` until measured.
    pub patches: Option<Arc<[Patch; 2]>>,
    /// The clearances where the colours change, and the half-width of each step.
    pub stops: [f32; 4],
    /// The clearance past which the map stops, mm.
    pub limit: f32,
    /// The tightest point and its tag.
    pub mark: Option<([f64; 3], Arc<Image>)>,
    /// Pixels per point.
    pub scale: f32,
    /// Counts each new set of patches or tag, so the GPU copies follow.
    pub generation: u64,
}

/// The patches and tag on the device, for one generation of the picture.
struct Uploaded {
    generation: u64,
    patches: Vec<(wgpu::Buffer, wgpu::Buffer, wgpu::Buffer, u32)>,
    tag: Option<(wgpu::TextureView, [f32; 2])>,
}

struct Pipes {
    patch: wgpu::RenderPipeline,
    mark: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    blank: wgpu::TextureView,
}

/// `fit.wgsl`'s `Fit`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniform {
    moved: [f32; 4],
    stops: [f32; 4],
    colors: [[f32; 4]; 4],
    mark: [f32; 4],
    tag: [f32; 4],
    limit: [f32; 4],
}

pub(crate) struct FitLayer {
    a: Vec<String>,
    b: Vec<String>,
    picture: Mutex<Picture>,
    uploaded: Mutex<Option<Uploaded>>,
    pipes: OnceLock<Pipes>,
}

impl FitLayer {
    pub fn new(a: Vec<String>, b: Vec<String>, picture: Picture) -> FitLayer {
        FitLayer { a, b, picture: Mutex::new(picture), uploaded: Mutex::new(None), pipes: OnceLock::new() }
    }

    pub fn picture(&self) -> MutexGuard<'_, Picture> {
        self.picture.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn pipes(&self, gpu: &gpu::Gpu) -> &Pipes {
        self.pipes.get_or_init(|| make_pipes(gpu))
    }

    /// The patches and tag of `picture` on the device.
    fn upload<'a>(&self, gpu: &gpu::Gpu, picture: &Picture, held: &'a mut Option<Uploaded>) -> &'a Uploaded {
        if held.as_ref().is_none_or(|u| u.generation != picture.generation) {
            let device = &gpu.device;
            let buffer = |label: &str, bytes: &[u8], usage: wgpu::BufferUsages| {
                let mut contents = bytes.to_vec();
                contents.resize(contents.len().max(16), 0);
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: &contents, usage })
            };
            let patches = picture
                .patches
                .iter()
                .flat_map(|p| p.iter())
                .map(|p| {
                    (
                        buffer("fit patch positions", bytemuck::cast_slice(&p.positions), wgpu::BufferUsages::VERTEX),
                        buffer("fit patch clearance", bytemuck::cast_slice(&p.clearance), wgpu::BufferUsages::VERTEX),
                        buffer("fit patch indices", bytemuck::cast_slice(&p.indices), wgpu::BufferUsages::INDEX),
                        p.indices.len() as u32,
                    )
                })
                .collect();
            let tag = picture.mark.as_ref().map(|(_, image)| {
                let view = device
                    .create_texture_with_data(
                        &gpu.queue,
                        &wgpu::TextureDescriptor {
                            label: Some("fit tag"),
                            size: wgpu::Extent3d { width: image.width, height: image.height, depth_or_array_layers: 1 },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        },
                        wgpu::util::TextureDataOrder::LayerMajor,
                        &image.rgba,
                    )
                    .create_view(&Default::default());
                (view, [image.width as f32, image.height as f32])
            });
            *held = Some(Uploaded { generation: picture.generation, patches, tag });
        }
        held.as_ref().expect("uploaded above")
    }
}

impl Layer for FitLayer {
    fn adjust(&self, job: &mut Job) {
        let picture = self.picture();
        job.only = self.a.iter().chain(&self.b).cloned().collect();
        job.context = None;
        for (names, color) in [(&self.a, colors::A), (&self.b, colors::B)] {
            let css = format!("#{color:06x}");
            job.materials.push(Surface { names: names.clone(), color: Some(css.clone()), cap: Some(css), ..Surface::default() });
        }
        let by = picture.slide.at();
        job.moved = (by != [0.0; 3]).then(|| Moved { names: self.a.clone(), by });
        job.section = picture.section.clone();
        if job.frame.is_none() {
            job.frame = Some(Framing::Look);
        }
    }

    fn animating(&self) -> bool {
        self.picture().slide.moving()
    }

    fn draw(&self, phase: Phase, pass: &mut wgpu::RenderPass<'_>, kit: &LayerKit) {
        if phase == Phase::Transparent {
            return;
        }
        let picture = self.picture();
        let wants_patches = phase == Phase::Opaque && picture.map && picture.patches.is_some();
        let wants_mark = phase == Phase::Overlay && picture.mark.is_some();
        if !wants_patches && !wants_mark {
            return;
        }
        let pipes = self.pipes(kit.gpu);
        let mut held = self.uploaded.lock().unwrap_or_else(|e| e.into_inner());
        let uploaded = self.upload(kit.gpu, &picture, &mut held);
        let moved = picture.slide.at();
        let rgb = |hex: u32| {
            let c = bomcad_render::plan::hex_linear(hex);
            [c[0] as f32, c[1] as f32, c[2] as f32, 1.0]
        };
        let (point, tag) = match (&picture.mark, &uploaded.tag) {
            (Some((p, _)), Some((_, size))) => (*p, *size),
            _ => ([0.0; 3], [0.0; 2]),
        };
        let uniform = Uniform {
            moved: [moved[0] as f32, moved[1] as f32, moved[2] as f32, 0.0],
            stops: picture.stops,
            colors: [rgb(colors::CUTS), rgb(colors::TIGHT), rgb(colors::MEANT), rgb(colors::LOOSE)],
            mark: [point[0] as f32, point[1] as f32, point[2] as f32, RING_PT * picture.scale],
            tag: [tag[0], tag[1], RING_LINE_PT * picture.scale, if uploaded.tag.is_some() { 1.0 } else { 0.0 }],
            limit: [picture.limit, 0.0, 0.0, 0.0],
        };
        let device = &kit.gpu.device;
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("fit"),
            contents: bytemuck::bytes_of(&uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let tag_view = uploaded.tag.as_ref().map_or(&pipes.blank, |(view, _)| view);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fit"),
            layout: &pipes.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(tag_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&pipes.sampler) },
            ],
        });
        pass.set_bind_group(0, kit.frame, &[]);
        pass.set_bind_group(3, &group, &[]);
        if wants_patches {
            pass.set_pipeline(&pipes.patch);
            for (side, (positions, clearance, indices, count)) in uploaded.patches.iter().enumerate() {
                if *count == 0 {
                    continue;
                }
                pass.set_vertex_buffer(0, positions.slice(..));
                pass.set_vertex_buffer(1, clearance.slice(..));
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                let instance = u32::from(side == 0);
                pass.draw_indexed(0..*count, 0, instance..instance + 1);
            }
        }
        if wants_mark {
            pass.set_pipeline(&pipes.mark);
            pass.draw(0..12, 0..1);
        }
    }
}

fn make_pipes(gpu: &gpu::Gpu) -> Pipes {
    let device = &gpu.device;
    let source = format!("{}\n{}", gpu::COMMON_WGSL, include_str!("fit.wgsl"));
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("fit"), source: wgpu::ShaderSource::Wgsl(source.into()) });
    let vis = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("fit"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: vis,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size_of::<Uniform>() as u64),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: vis,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry { binding: 2, visibility: vis, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("fit"),
        bind_group_layouts: &[Some(gpu.frame_layout()), None, None, Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = |label: &str, vs: &str, fs: &str, buffers: &[Option<wgpu::VertexBufferLayout>], overlay: bool| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some(vs), compilation_options: Default::default(), buffers },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: gpu::DEPTH,
                depth_write_enabled: Some(!overlay),
                depth_compare: Some(if overlay { wgpu::CompareFunction::Always } else { wgpu::CompareFunction::LessEqual }),
                stencil: Default::default(),
                // The patch lies on its solid's own surface, which the stage draws a depth unit
                // back: drawn as far forward again, it wins over that surface from any angle.
                bias: if overlay { Default::default() } else { wgpu::DepthBiasState { constant: -1, slope_scale: -1.0, clamp: 0.0 } },
            }),
            multisample: wgpu::MultisampleState { count: gpu::SAMPLES, mask: !0, alpha_to_coverage_enabled: false },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: gpu::COLOR,
                    blend: overlay.then_some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    let position = [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 }];
    let clearance = [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32, offset: 0, shader_location: 1 }];
    let patch = pipeline(
        "fit patch",
        "vs_patch",
        "fs_patch",
        &[
            Some(wgpu::VertexBufferLayout { array_stride: 12, step_mode: wgpu::VertexStepMode::Vertex, attributes: &position }),
            Some(wgpu::VertexBufferLayout { array_stride: 4, step_mode: wgpu::VertexStepMode::Vertex, attributes: &clearance }),
        ],
        false,
    );
    let mark = pipeline("fit mark", "vs_mark", "fs_mark", &[], true);
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("fit tag"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let blank = device
        .create_texture_with_data(
            &gpu.queue,
            &wgpu::TextureDescriptor {
                label: Some("no tag"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[0; 4],
        )
        .create_view(&Default::default());
    Pipes { patch, mark, layout, sampler, blank }
}
