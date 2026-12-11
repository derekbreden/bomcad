//! The GPU half: one device for the process (Metal on a Mac, Vulkan elsewhere), the pipelines on
//! it, each solid's arrays uploaded once into buffers of its own, and a frame drawn into a 4×
//! multisampled target that resolves into a texture read back as RGBA bytes or into a window's
//! drawable. The multisampled colour and depth live only in tile memory where the GPU allows it.

use crate::env::{self, Environment};
use crate::image::Image;
use crate::scene::VertexAux;
use crate::shadow::ShadowMap;
use anyhow::{Context, Result, anyhow};
use bytemuck::{Pod, Zeroable};
use std::sync::{Arc, Mutex};
use wgpu::util::DeviceExt;

/// 4× multisampling, as a browser's antialiased WebGL canvas draws.
pub const SAMPLES: u32 = 4;
/// What every frame is drawn in: sRGB-encoded by the shaders, stored as is.
pub const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
pub const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// The pick pass: the solid drawn there, and the world point, as bits.
const ID: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Uint;
pub const MAX_CLIPS: usize = 8;
/// One depth map for the overhead softbox, reused in queue order. Keep the second geometry
/// pass off large machines, where even the position-only draw can cost a frame.
const LIGHT_SIZE: u32 = 224;
const LIGHT_TRIANGLES: u32 = 250_000;
const LIGHT_SOLIDS: usize = 256;
/// Vertices drawn for each feature-edge segment (shaders/line.wgsl).
const LINE_VERTICES: u32 = 6;
/// The id a pick pass writes for a back face, over the solid's own.
const BACK_FACE: u32 = 0x8000_0000;

const SHADERS: [&str; 5] = [
    include_str!("shaders/common.wgsl"),
    include_str!("shaders/surface.wgsl"),
    include_str!("shaders/line.wgsl"),
    include_str!("shaders/shadow.wgsl"),
    include_str!("shaders/stage.wgsl"),
];

/// `shaders/common.wgsl`: group 0 (the frame) and the output transform, for a stage layer's own
/// shaders to start from.
pub const COMMON_WGSL: &str = include_str!("shaders/common.wgsl");

/// `shaders/surface.wgsl`: the studio lighting a solid's faces get (`standard`), for a stage
/// layer's shaders to light their own surfaces with. It follows `COMMON_WGSL`.
pub const SURFACE_WGSL: &str = include_str!("shaders/surface.wgsl");

pub mod flag {
    pub const UNLIT: u32 = 1;
    pub const FRONT_ONLY: u32 = 2;
    pub const BACK_ONLY: u32 = 4;
    pub const NO_FOG: u32 = 8;
    pub const VERTEX_COLOR: u32 = 16;
    pub const NO_TONE_MAP: u32 = 32;
    pub const TEXTURE: u32 = 64;
    /// Drawn moved by the frame's `moved` translation.
    pub const MOVED: u32 = 128;
    /// Drawn only left of the frame's `wipe` divider.
    pub const WIPE_BEFORE: u32 = 256;
    /// Drawn only right of the frame's `wipe` divider.
    pub const WIPE_AFTER: u32 = 512;
}

/// shaders/common.wgsl `View`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct ViewUniform {
    pub view_proj: [[f32; 4]; 4],
    pub view: [[f32; 4]; 4],
    pub proj: [[f32; 4]; 4],
    pub eye: [f32; 4],
    pub back: [f32; 4],
    pub screen: [f32; 4],
    pub fog: [f32; 4],
    pub fog_color: [f32; 4],
    pub shadow_center: [f32; 4],
    pub shadow_half: [f32; 4],
    /// World centre and reciprocal span of the overhead light's depth map. Zero disables it.
    pub light: [f32; 4],
    /// The backdrop's centre, middle and edge colours, sRGB-encoded.
    pub backdrop: [[f32; 4]; 3],
    pub clip: [[f32; 4]; MAX_CLIPS],
    pub counts: [u32; 4],
    /// The translation `flag::MOVED` draws move by, mm.
    pub moved: [f32; 4],
    /// Where the frame sits in the backdrop it continues: the offset of its top-left corner and
    /// the backdrop's size, in pixels.
    pub backdrop_frame: [f32; 4],
    /// x: a wipe's divider, in pixels from the frame's left edge.
    pub wipe: [f32; 4],
}

/// shaders/common.wgsl `Material`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Material {
    /// Linear RGB and opacity.
    pub color: [f32; 4],
    /// roughness, metalness, line width in pixels, back-face darkening
    pub params: [f32; 4],
    /// clearcoat and its roughness.
    pub coat: [f32; 4],
    pub flags: [u32; 4],
}

/// Which of three.js's lists a draw falls in, in the order they are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pass {
    /// Depth-tested and depth-writing.
    Opaque,
    /// Blended over what is drawn, depth-tested, writing no depth.
    Blend,
    /// Blended over everything, through everything.
    Overlay,
    /// Transparent, depth-tested, and writing depth.
    BlendDepth,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    /// The stage's backdrop gradient, behind everything.
    Backdrop,
    /// One mesh's triangles, in the material at `slot`.
    Surface { mesh: usize, slot: u32 },
    /// A section's cap: one mesh's triangles drawn without the surfaces' depth unit back, so a
    /// solid's cut wins over the coplanar face of a solid it touches, as three.js draws its caps.
    Cap { mesh: usize, slot: u32 },
    /// A run of one mesh's triangles (one CAD face), over the mesh's own surface.
    Triangles { mesh: usize, slot: u32, first: u32, count: u32 },
    /// One mesh's feature edges.
    Lines { mesh: usize, slot: u32 },
    /// One of the frame's own paths (a picked edge).
    Path { path: usize, slot: u32 },
    Shadow,
}

/// Where in the frame a stage layer's draws go: after the model's draws of that phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Depth-tested and depth-writing, after the model's opaque surfaces and edges.
    Opaque,
    /// After the contact shadow and the model's transparent surfaces.
    Transparent,
    /// Last, after the selection.
    Overlay,
}

/// What a stage layer draws with: the frame's own bind group (group 0: the view, the
/// materials, the environment, the shadow) and the formats its pipelines must target.
pub struct LayerKit<'a> {
    pub gpu: &'a Gpu,
    pub frame: &'a wgpu::BindGroup,
    pub width: u32,
    pub height: u32,
}

/// A stage layer: a set of draws that shares the stage's camera, depth buffer and frame. The
/// model is one; a print's toolpaths and a fit's clearance patches are others.
pub trait Layer: Send + Sync {
    /// Records this layer's draws for `phase` into the stage's render pass. Group 0 is bound to
    /// the frame (`shaders/common.wgsl`); any other group is the layer's own to set.
    fn draw(&self, phase: Phase, pass: &mut wgpu::RenderPass<'_>, kit: &LayerKit);
    /// Whether the layer is still moving (a print playing), so the stage keeps drawing.
    fn animating(&self) -> bool {
        false
    }
    /// Changes what the stage draws of its model in each frame (a fit colours its two parts,
    /// moves one apart and cuts through them), without changing the View the stage writes back.
    fn adjust(&self, _job: &mut crate::job::Job) {}
    /// Whether the layer draws so much (a print's millions of beads) that the GPU may have to
    /// draw a frame in parts, which needs the frame's targets kept in memory, not only on chip.
    fn heavy(&self) -> bool {
        false
    }
}

pub struct Gpu {
    pub instance: wgpu::Instance,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter: String,
    layout: wgpu::BindGroupLayout,
    image_layout: wgpu::BindGroupLayout,
    solid_layout: wgpu::BindGroupLayout,
    full_layout: wgpu::PipelineLayout,
    sampler: wgpu::Sampler,
    image_sampler: wgpu::Sampler,
    env: Environment,
    surface: [wgpu::RenderPipeline; 4],
    cap: wgpu::RenderPipeline,
    line: [wgpu::RenderPipeline; 4],
    shadow: wgpu::RenderPipeline,
    light: wgpu::RenderPipeline,
    light_map: wgpu::TextureView,
    light_sampler: wgpu::Sampler,
    backdrop: wgpu::RenderPipeline,
    /// The pick pass, front faces only and both faces.
    id: [wgpu::RenderPipeline; 2],
    blank: wgpu::TextureView,
    white: wgpu::TextureView,
    /// Bound where a draw needs no solid of its own.
    no_solid: wgpu::BindGroup,
    /// The last frame size's targets, kept for the next picture of that size.
    targets: Mutex<Option<Targets>>,
    /// The last contact shadow uploaded, kept while frames keep using it.
    shadow_texture: Mutex<Option<(Arc<ShadowMap>, wgpu::TextureView)>>,
}

/// The multisampled colour and depth a frame is drawn into, resolved into `resolve` (and read
/// back through `readback`) or into a drawable.
pub struct Targets {
    width: u32,
    height: u32,
    msaa: wgpu::TextureView,
    depth: wgpu::TextureView,
    resolve: Option<Resolve>,
    stored: bool,
}

struct Resolve {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    readback: wgpu::Buffer,
    row: u32,
}

impl Targets {
    /// `readable`: a resolve texture and a readback buffer too, for a frame read back as bytes.
    pub fn new(gpu: &Gpu, width: u32, height: u32, readable: bool) -> Targets {
        Targets::with(gpu, width, height, readable, false)
    }

    /// `new`, with the multisampled colour and depth kept in memory when `stored`, so a frame too
    /// heavy to draw in one go on chip can be drawn in parts (`Layer::heavy`).
    pub fn with(gpu: &Gpu, width: u32, height: u32, readable: bool, stored: bool) -> Targets {
        let device = &gpu.device;
        let extent = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
        let target = |format, samples, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("frame"),
                size: extent,
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let transient = if stored {
            wgpu::TextureUsages::RENDER_ATTACHMENT
        } else {
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TRANSIENT_ATTACHMENT
        };
        let msaa = target(COLOR, SAMPLES, transient);
        let depth = target(DEPTH, SAMPLES, transient);
        let resolve = readable.then(|| {
            let texture = target(COLOR, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
            let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("readback"),
                size: row as u64 * height as u64,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            Resolve { view: texture.create_view(&Default::default()), texture, readback, row }
        });
        Targets {
            width,
            height,
            msaa: msaa.create_view(&Default::default()),
            depth: depth.create_view(&Default::default()),
            resolve,
            stored,
        }
    }

    /// Whether the multisampled colour and depth are kept in memory.
    pub fn is_stored(&self) -> bool {
        self.stored
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// One solid's arrays on the device: positions, packed normals, indices (16-bit where the solid
/// has few enough vertices), feature-edge segments, and per-vertex colours and UVs when it has
/// them. Nothing of it is kept on the CPU.
pub struct SolidBuffers {
    positions: wgpu::Buffer,
    normals: wgpu::Buffer,
    indices: wgpu::Buffer,
    format: wgpu::IndexFormat,
    triangles: u32,
    segments: u32,
    group: wgpu::BindGroup,
    pub bytes: u64,
}

impl SolidBuffers {
    pub fn triangles(&self) -> u32 {
        self.triangles
    }

    pub fn segments(&self) -> u32 {
        self.segments
    }
}

/// A solid's arrays as read, before upload.
pub struct SolidArrays<'a> {
    pub positions: &'a [[f32; 3]],
    /// One per position; a zero normal takes its first triangle's.
    pub normals: &'a [[f32; 3]],
    /// Three per triangle, into `positions`.
    pub indices: &'a [u32],
    pub segments: &'a [[[f32; 3]; 2]],
    pub aux: Option<&'a [VertexAux]>,
}

/// A unit normal folded onto the octahedron and stored in two signed 16-bit numbers.
pub fn oct(n: [f32; 3]) -> [i16; 2] {
    let l1 = n[0].abs() + n[1].abs() + n[2].abs();
    if l1 <= 0.0 || !l1.is_finite() {
        return [0, 0];
    }
    let (mut x, mut y) = (n[0] / l1, n[1] / l1);
    if n[2] < 0.0 {
        let sign = |v: f32| if v >= 0.0 { 1.0 } else { -1.0 };
        (x, y) = ((1.0 - y.abs()) * sign(x), (1.0 - x.abs()) * sign(y));
    }
    [x, y].map(|v| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16)
}

/// The normal `oct` stored, as the surface shader reads it back.
pub fn unoct(e: [i16; 2]) -> [f32; 3] {
    let (x, y) = (e[0] as f32 / 32767.0, e[1] as f32 / 32767.0);
    let mut n = [x, y, 1.0 - x.abs() - y.abs()];
    let t = (-n[2]).max(0.0);
    n[0] += if n[0] >= 0.0 { -t } else { t };
    n[1] += if n[1] >= 0.0 { -t } else { t };
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    n.map(|v| v / l)
}

/// The normals a solid lacks (zero, or missing past its last), each the first non-degenerate
/// triangle's around that vertex; `None` when it lacks none.
fn normal_fixes(a: &SolidArrays) -> Option<std::collections::HashMap<u32, [f32; 3]>> {
    let zero = |n: &[f32; 3]| n[0] * n[0] + n[1] * n[1] + n[2] * n[2] <= 1e-24;
    if !a.normals.iter().any(zero) && a.normals.len() >= a.positions.len() {
        return None;
    }
    let mut fixes = std::collections::HashMap::new();
    for t in a.indices.chunks_exact(3) {
        let [p, q, r] = [0, 1, 2].map(|k| a.positions[t[k] as usize]);
        let u = [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
        let v = [r[0] - p[0], r[1] - p[1], r[2] - p[2]];
        let f = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        if zero(&f) {
            continue;
        }
        for &i in t {
            if a.normals.get(i as usize).is_none_or(zero) {
                fixes.entry(i).or_insert(f);
            }
        }
    }
    Some(fixes)
}

/// A buffer filler for `bytes`: bytes `at..` of them, and zeros past their end.
fn copy(bytes: &[u8]) -> impl Fn(usize, &mut [u8]) + '_ {
    move |at, out| {
        let end = (at + out.len()).min(bytes.len()).max(at);
        out[..end - at].copy_from_slice(&bytes[at.min(bytes.len())..end]);
        out[end - at..].fill(0);
    }
}

/// How much of a buffer is written at a time when it is filled in place.
const FILL_CHUNK: usize = 1 << 16;

fn blend_over() -> wgpu::BlendState {
    // three.js NormalBlending with straight alpha.
    wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
    }
}

/// One frame: its view, its materials, and its draws in order.
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    pub view: ViewUniform,
    /// The clear colour, as stored: sRGB-encoded, and alpha.
    pub clear: [f64; 4],
    pub materials: &'a [Material],
    pub textures: &'a [Image],
    /// In draw order.
    pub draws: &'a [(Pass, Draw)],
    pub shadow: Option<&'a Arc<ShadowMap>>,
    /// Each mesh's buffers, or none while it is still loading.
    pub solids: &'a [Option<&'a SolidBuffers>],
    /// Polylines the frame draws of its own (a picked edge), as segment-only solids.
    pub paths: &'a [&'a SolidBuffers],
    pub layers: &'a [&'a dyn Layer],
}

/// One solid to test in a pick pass.
pub struct IdDraw {
    pub mesh: usize,
}

/// What a pick pass found under its pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IdHit {
    pub mesh: usize,
    /// The point on the surface the pixel's centre lies over, interpolated from its triangle.
    pub point: [f32; 3],
    /// The hit is a back face: the inside of a cut solid.
    pub back: bool,
}

impl Gpu {
    pub fn new() -> Result<Gpu> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = if cfg!(target_os = "macos") { wgpu::Backends::METAL } else { wgpu::Backends::VULKAN };
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .context("no GPU adapter")?;
        let name = adapter.get_info().name;
        // Where the CPU and GPU share memory, a solid's arrays are written straight into the
        // buffers the GPU reads, with no staging copy.
        let direct = adapter.get_info().device_type == wgpu::DeviceType::IntegratedGpu
            && adapter.features().contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("bomcad render"),
            required_features: if direct { wgpu::Features::MAPPABLE_PRIMARY_BUFFERS } else { wgpu::Features::empty() },
            required_limits: adapter.limits(),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .context("no GPU device")?;
        // A validation error is reported by the frame's own error scope; an uncaught one is a bug
        // in this crate, and is logged rather than taking the process down with it.
        device.on_uncaptured_error(Arc::new(|e| eprintln!("bomcad render: wgpu: {e}")));

        let env = env::bake(&device, &queue);
        let source: String = SHADERS.concat();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("render"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let vis = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
        let storage = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: vis,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let texture = |binding, view_dimension| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: vis,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension,
                multisampled: false,
            },
            count: None,
        };
        let sampler_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: vis,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: vis,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<ViewUniform>() as u64),
                    },
                    count: None,
                },
                storage(1),
                texture(2, wgpu::TextureViewDimension::Cube),
                texture(3, wgpu::TextureViewDimension::CubeArray),
                sampler_entry(4),
                texture(5, wgpu::TextureViewDimension::D2),
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let image_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("surface image"),
            entries: &[texture(0, wgpu::TextureViewDimension::D2), sampler_entry(1)],
        });
        let solid_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("solid"),
            entries: &[storage(0), storage(1)],
        });
        let full_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("frame"),
            bind_group_layouts: &[Some(&layout), Some(&image_layout), Some(&solid_layout)],
            immediate_size: 0,
        });
        let id_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pick"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pos_attr = [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 }];
        let nrm_attr = [wgpu::VertexAttribute { format: wgpu::VertexFormat::Snorm16x2, offset: 0, shader_location: 1 }];
        let positions = wgpu::VertexBufferLayout { array_stride: 12, step_mode: wgpu::VertexStepMode::Vertex, attributes: &pos_attr };
        let surface_buffers = [
            Some(positions.clone()),
            Some(wgpu::VertexBufferLayout { array_stride: 4, step_mode: wgpu::VertexStepMode::Vertex, attributes: &nrm_attr }),
        ];
        let make = |label: &str,
                    vs: &str,
                    fs: &str,
                    buffers: &[Option<wgpu::VertexBufferLayout>],
                    pass: Pass,
                    bias: bool,
                    coverage: bool| {
            let (write, compare) = match pass {
                Pass::Opaque => (true, wgpu::CompareFunction::LessEqual),
                Pass::Blend => (false, wgpu::CompareFunction::LessEqual),
                Pass::Overlay => (false, wgpu::CompareFunction::Always),
                Pass::BlendDepth => (true, wgpu::CompareFunction::LessEqual),
            };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&full_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(write),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    // polygonOffset(1, 1): surfaces sit a depth unit back of their own edges.
                    bias: if bias {
                        wgpu::DepthBiasState { constant: 1, slope_scale: 1.0, clamp: 0.0 }
                    } else {
                        Default::default()
                    },
                }),
                multisample: wgpu::MultisampleState { count: SAMPLES, mask: !0, alpha_to_coverage_enabled: coverage },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR,
                        blend: (pass != Pass::Opaque).then(blend_over),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let passes = [Pass::Opaque, Pass::Blend, Pass::Overlay, Pass::BlendDepth];
        let surface =
            passes.map(|pass| make("surface", "vs_surface", "fs_surface", &surface_buffers, pass, pass != Pass::Overlay, false));
        let line = passes.map(|pass| make("line", "vs_line", "fs_line", &[], pass, false, pass != Pass::Overlay));
        let cap = make("cap", "vs_surface", "fs_surface", &surface_buffers, Pass::Opaque, false, false);
        let shadow = make("shadow", "vs_shadow", "fs_shadow", &[], Pass::Blend, false, false);
        let backdrop = make("backdrop", "vs_backdrop", "fs_backdrop", &[], Pass::Overlay, false, false);
        let light_map = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("studio light"),
            size: wgpu::Extent3d { width: LIGHT_SIZE, height: LIGHT_SIZE, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        }).create_view(&Default::default());
        let light_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("studio light"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let light = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("studio light"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_light"),
                compilation_options: Default::default(),
                buffers: &[Some(positions.clone())],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_light"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        });
        let id = [Some(wgpu::Face::Back), None].map(|cull| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("pick"),
                layout: Some(&id_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_id"),
                    compilation_options: Default::default(),
                    buffers: &[Some(positions.clone())],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_id"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: ID, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let image_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("surface image"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });
        let pixel = |label, format, data: &[u8]| {
            device
                .create_texture_with_data(
                    &queue,
                    &wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    },
                    wgpu::util::TextureDataOrder::LayerMajor,
                    data,
                )
                .create_view(&Default::default())
        };
        let white = pixel("no image", wgpu::TextureFormat::Rgba8UnormSrgb, &[255; 4]);
        let blank = pixel("no shadow", wgpu::TextureFormat::R8Unorm, &[0]);
        let empty = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("nothing"),
            contents: &[0u8; 32],
            usage: wgpu::BufferUsages::STORAGE,
        });
        let no_solid = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("no solid"),
            layout: &solid_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: empty.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: empty.as_entire_binding() },
            ],
        });
        Ok(Gpu {
            instance,
            device,
            queue,
            adapter: name,
            layout,
            image_layout,
            solid_layout,
            full_layout,
            sampler,
            image_sampler,
            env,
            surface,
            cap,
            line,
            shadow,
            light,
            light_map,
            light_sampler,
            backdrop,
            id,
            blank,
            white,
            no_solid,
            targets: Mutex::new(None),
            shadow_texture: Mutex::new(None),
        })
    }

    /// The pipeline layout every model draw uses: group 0 the frame, group 1 a surface image,
    /// group 2 a solid's segments and vertex data. A stage layer's pipelines may use it, or make
    /// their own with `frame_layout` as group 0.
    pub fn pipeline_layout(&self) -> &wgpu::PipelineLayout {
        &self.full_layout
    }

    /// Group 0's layout: the frame.
    pub fn frame_layout(&self) -> &wgpu::BindGroupLayout {
        &self.layout
    }

    /// One solid's arrays on the device. Where memory is shared the arrays are written straight
    /// into the buffers the GPU reads; nothing of them is allocated on the CPU on the way.
    pub fn upload(&self, a: &SolidArrays) -> SolidBuffers {
        let device = &self.device;
        let direct = device.features().contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS);
        // A buffer of `size` bytes (at least 32: an empty array still binds something), filled by
        // `fill(offset, bytes)` a piece at a time.
        let buffer = |label: &str, size: usize, usage: wgpu::BufferUsages, fill: &dyn Fn(usize, &mut [u8])| {
            let size = size.max(32).next_multiple_of(4);
            if !direct {
                let mut contents = vec![0u8; size];
                fill(0, &mut contents);
                return device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: &contents, usage });
            }
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: usage | wgpu::BufferUsages::MAP_WRITE,
                mapped_at_creation: true,
            });
            if let Ok(mut mapped) = buffer.slice(..).get_mapped_range_mut() {
                let mut chunk = vec![0u8; FILL_CHUNK.min(size)];
                let mut at = 0;
                while at < size {
                    let n = (size - at).min(FILL_CHUNK);
                    fill(at, &mut chunk[..n]);
                    mapped.slice(at..at + n).copy_from_slice(&chunk[..n]);
                    at += n;
                }
            }
            buffer.unmap();
            buffer
        };
        let positions = buffer("positions", a.positions.len() * 12, wgpu::BufferUsages::VERTEX, &copy(bytemuck::cast_slice(a.positions)));
        let fixes = normal_fixes(a);
        let normals = buffer("normals", a.positions.len() * 4, wgpu::BufferUsages::VERTEX, &|at, out| {
            for (k, o) in out.chunks_exact_mut(4).enumerate() {
                let v = at / 4 + k;
                let n = fixes.as_ref().and_then(|f| f.get(&(v as u32)).copied()).or(a.normals.get(v).copied()).unwrap_or([0.0; 3]);
                let [x, y] = oct(n);
                o[..2].copy_from_slice(&x.to_le_bytes());
                o[2..].copy_from_slice(&y.to_le_bytes());
            }
        });
        let short = a.positions.len() <= u16::MAX as usize + 1;
        let (indices, format) = if short {
            let fill = |at: usize, out: &mut [u8]| {
                for (k, o) in out.chunks_exact_mut(2).enumerate() {
                    o.copy_from_slice(&(a.indices.get(at / 2 + k).copied().unwrap_or(0) as u16).to_le_bytes());
                }
            };
            (buffer("indices", a.indices.len() * 2, wgpu::BufferUsages::INDEX, &fill), wgpu::IndexFormat::Uint16)
        } else {
            (buffer("indices", a.indices.len() * 4, wgpu::BufferUsages::INDEX, &copy(bytemuck::cast_slice(a.indices))), wgpu::IndexFormat::Uint32)
        };
        let segments = buffer("segments", a.segments.len() * 24, wgpu::BufferUsages::STORAGE, &copy(bytemuck::cast_slice(a.segments)));
        let aux = a.aux.map(|aux| buffer("vertex attributes", aux.len() * 32, wgpu::BufferUsages::STORAGE, &copy(bytemuck::cast_slice(aux))));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("solid"),
            layout: &self.solid_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: segments.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: aux.as_ref().unwrap_or(&segments).as_entire_binding(),
                },
            ],
        });
        let bytes = positions.size() + normals.size() + indices.size() + segments.size() + aux.as_ref().map_or(0, |b| b.size());
        SolidBuffers {
            positions,
            normals,
            indices,
            format,
            triangles: (a.indices.len() / 3) as u32,
            segments: a.segments.len() as u32,
            group,
            bytes,
        }
    }

    /// The contact shadow's texture, uploaded once while frames keep the same falloff.
    fn shadow_view(&self, map: &Arc<ShadowMap>) -> wgpu::TextureView {
        let mut kept = self.shadow_texture.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((m, view)) = kept.as_ref()
            && Arc::ptr_eq(m, map)
        {
            return view.clone();
        }
        let data: Vec<u8> = map.levels.concat();
        let view = self
            .device
            .create_texture_with_data(
                &self.queue,
                &wgpu::TextureDescriptor {
                    label: Some("shadow"),
                    size: wgpu::Extent3d { width: map.width, height: map.height, depth_or_array_layers: 1 },
                    mip_level_count: map.levels.len() as u32,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &data,
            )
            .create_view(&Default::default());
        *kept = Some((map.clone(), view.clone()));
        view
    }

    /// The depth seen by the overhead light. The same solids, cuts and motions as the stage,
    /// excluding shells, x-ray, marks and anything else drawn without opaque faces.
    fn cast(&self, encoder: &mut wgpu::CommandEncoder, frame: &Frame, view: &wgpu::Buffer, materials: &wgpu::Buffer) {
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("studio light"),
            layout: &self.light.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: view.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: materials.as_entire_binding() },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("studio light"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.light_map,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.light);
        pass.set_bind_group(0, &group, &[]);
        for (phase, draw) in frame.draws {
            let (Pass::Opaque, Draw::Surface { mesh, slot }) = (phase, draw) else { continue };
            let Some(Some(s)) = frame.solids.get(*mesh) else { continue };
            if s.triangles == 0 { continue; }
            pass.set_vertex_buffer(0, s.positions.slice(..));
            pass.set_index_buffer(s.indices.slice(..), s.format);
            pass.draw_indexed(0..s.triangles * 3, 0, *slot..*slot + 1);
        }
    }

    fn frame_group(&self, view: &ViewUniform, materials: &[Material], shadow: Option<&Arc<ShadowMap>>, light: Option<(&mut wgpu::CommandEncoder, &Frame)>) -> wgpu::BindGroup {
        let device = &self.device;
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("view"),
            contents: bytemuck::bytes_of(view),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let pad = [0u8; 64];
        let bytes: &[u8] = bytemuck::cast_slice(materials);
        let materials = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("materials"),
            contents: if bytes.is_empty() { &pad } else { bytes },
            usage: wgpu::BufferUsages::STORAGE,
        });
        if let Some((encoder, frame)) = light {
            self.cast(encoder, frame, &uniform, &materials);
        }
        let shadow = shadow.map(|m| self.shadow_view(m));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: materials.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.env.main) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&self.env.extra) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(shadow.as_ref().unwrap_or(&self.blank)),
                },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&self.light_map) },
                wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::Sampler(&self.light_sampler) },
            ],
        })
    }

    /// Records `frame` into `encoder`, drawn into `targets` and resolved into `resolve` (a
    /// drawable) or the targets' own resolve texture.
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, frame: &Frame, targets: &Targets, resolve: Option<&wgpu::TextureView>) {
        let device = &self.device;
        let mut view = frame.view;
        let cast = view.light[3] > 0.0 && view.counts[1] != 0 && frame.solids.len() <= LIGHT_SOLIDS
            && frame.solids.iter().flatten().map(|s| s.triangles as u64).sum::<u64>() <= LIGHT_TRIANGLES as u64;
        view.counts[1] = cast as u32;
        let group = self.frame_group(&view, frame.materials, frame.shadow, cast.then_some((&mut *encoder, frame)));
        let images: Vec<wgpu::TextureView> = frame
            .textures
            .iter()
            .map(|image| {
                let levels = image.mipmaps();
                let data: Vec<u8> = levels.iter().flat_map(|im| im.rgba.iter().copied()).collect();
                device
                    .create_texture_with_data(
                        &self.queue,
                        &wgpu::TextureDescriptor {
                            label: Some("surface image"),
                            size: wgpu::Extent3d { width: image.width, height: image.height, depth_or_array_layers: 1 },
                            mip_level_count: levels.len() as u32,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::Rgba8UnormSrgb,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        },
                        wgpu::util::TextureDataOrder::LayerMajor,
                        &data,
                    )
                    .create_view(&Default::default())
            })
            .collect();
        let image_groups: Vec<wgpu::BindGroup> = std::iter::once(&self.white)
            .chain(images.iter())
            .map(|view| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("surface image"),
                    layout: &self.image_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.image_sampler) },
                    ],
                })
            })
            .collect();
        let resolve_target = resolve.or(targets.resolve.as_ref().map(|r| &r.view));
        let [r, g, b, a] = frame.clear;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("frame"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &targets.msaa,
                depth_slice: None,
                resolve_target,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }), store: wgpu::StoreOp::Discard },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let kit = LayerKit { gpu: self, frame: &group, width: frame.width, height: frame.height };
        let reset = |pass: &mut wgpu::RenderPass| {
            pass.set_bind_group(0, &group, &[]);
            pass.set_bind_group(1, &image_groups[0], &[]);
            pass.set_bind_group(2, &self.no_solid, &[]);
        };
        reset(&mut pass);
        #[derive(PartialEq, Clone, Copy)]
        enum Bound {
            None,
            Surface(Pass),
            Cap,
            Line(Pass),
            Shadow,
            Backdrop,
        }
        let mut bound = Bound::None;
        // The solid whose bind group, and whose vertex and index buffers, are bound.
        let mut group_bound: Option<usize> = None;
        let mut geometry_bound: Option<usize> = None;
        let mut phase = 0;
        let phase_of = |pass: Pass, draw: &Draw| match (pass, draw) {
            (_, Draw::Backdrop) => 0,
            (Pass::Opaque, _) => 0,
            (Pass::Overlay, _) => 2,
            _ => 1,
        };
        let layers_through = |pass: &mut wgpu::RenderPass, upto: usize, phase: &mut usize| {
            while *phase < upto {
                let p = [Phase::Opaque, Phase::Transparent, Phase::Overlay][*phase];
                for layer in frame.layers {
                    layer.draw(p, pass, &kit);
                }
                *phase += 1;
                reset(pass);
            }
        };
        for (layer, draw) in frame.draws {
            let p = phase_of(*layer, draw);
            if p > phase {
                layers_through(&mut pass, p, &mut phase);
                bound = Bound::None;
                group_bound = None;
                geometry_bound = None;
            }
            let want = match draw {
                Draw::Backdrop => Bound::Backdrop,
                Draw::Surface { .. } | Draw::Triangles { .. } => Bound::Surface(*layer),
                Draw::Cap { .. } => Bound::Cap,
                Draw::Lines { .. } | Draw::Path { .. } => Bound::Line(*layer),
                Draw::Shadow => Bound::Shadow,
            };
            if want != bound {
                pass.set_pipeline(match want {
                    Bound::Surface(l) => &self.surface[l as usize],
                    Bound::Cap => &self.cap,
                    Bound::Line(l) => &self.line[l as usize],
                    Bound::Shadow => &self.shadow,
                    Bound::Backdrop => &self.backdrop,
                    Bound::None => unreachable!(),
                });
                bound = want;
            }
            match draw {
                Draw::Backdrop => pass.draw(0..3, 0..1),
                Draw::Surface { mesh, slot } | Draw::Cap { mesh, slot } | Draw::Triangles { mesh, slot, .. } => {
                    let Some(Some(s)) = frame.solids.get(*mesh) else { continue };
                    if s.triangles == 0 {
                        continue;
                    }
                    pass.set_bind_group(1, &image_groups[frame.materials[*slot as usize].flags[1] as usize], &[]);
                    if group_bound != Some(*mesh) {
                        pass.set_bind_group(2, &s.group, &[]);
                        group_bound = Some(*mesh);
                    }
                    if geometry_bound != Some(*mesh) {
                        pass.set_vertex_buffer(0, s.positions.slice(..));
                        pass.set_vertex_buffer(1, s.normals.slice(..));
                        pass.set_index_buffer(s.indices.slice(..), s.format);
                        geometry_bound = Some(*mesh);
                    }
                    let range = match draw {
                        Draw::Triangles { first, count, .. } => {
                            let first = (*first).min(s.triangles);
                            first * 3..(first + count).min(s.triangles) * 3
                        }
                        _ => 0..s.triangles * 3,
                    };
                    pass.draw_indexed(range, 0, *slot..*slot + 1);
                }
                Draw::Lines { mesh, slot } => {
                    let Some(Some(s)) = frame.solids.get(*mesh) else { continue };
                    if s.segments == 0 {
                        continue;
                    }
                    if group_bound != Some(*mesh) {
                        pass.set_bind_group(2, &s.group, &[]);
                        group_bound = Some(*mesh);
                    }
                    pass.draw(0..LINE_VERTICES * s.segments, *slot..*slot + 1);
                }
                Draw::Path { path, slot } => {
                    let Some(s) = frame.paths.get(*path) else { continue };
                    if s.segments > 0 {
                        pass.set_bind_group(2, &s.group, &[]);
                        group_bound = None;
                        pass.draw(0..LINE_VERTICES * s.segments, *slot..*slot + 1);
                    }
                }
                Draw::Shadow => {
                    if frame.shadow.is_some() {
                        pass.draw(0..6, 0..1);
                    }
                }
            }
        }
        layers_through(&mut pass, 3, &mut phase);
    }

    /// Draw `frame` and read it back: `width × height × 4` bytes, top row first, RGBA, colour as
    /// stored (sRGB-encoded, alpha straight from the blend).
    pub fn draw(&self, frame: &Frame) -> Result<Vec<u8>> {
        let (w, h) = (frame.width, frame.height);
        let mut kept = self.targets.lock().unwrap_or_else(|e| e.into_inner());
        if !kept.as_ref().is_some_and(|t| t.width == w && t.height == h) {
            *kept = None;
            *kept = Some(Targets::new(self, w, h, true));
        }
        self.draw_into(frame, kept.as_ref().expect("made above"))
    }

    /// Draw `frame` into readable `targets` and read it back, as `draw` does.
    pub fn draw_into(&self, frame: &Frame, targets: &Targets) -> Result<Vec<u8>> {
        let resolve = targets.resolve.as_ref().context("these targets are not readable")?;
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        self.encode(&mut encoder, frame, targets, None);
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &resolve.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &resolve.readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(resolve.row), rows_per_image: Some(targets.height) },
            },
            wgpu::Extent3d { width: targets.width, height: targets.height, depth_or_array_layers: 1 },
        );
        self.queue.submit([encoder.finish()]);
        if let Some(e) = pollster::block_on(scope.pop()) {
            return Err(anyhow!("the frame failed validation: {e}"));
        }
        let rows = self.read(&resolve.readback, resolve.row, targets.width * 4, targets.height)?;
        let mut out = rows;
        for px in out.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        Ok(out)
    }

    /// Draw `frame` into `targets`, resolved into `view` (a drawable), and submit.
    pub fn draw_to(&self, frame: &Frame, targets: &Targets, view: &wgpu::TextureView) {
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        self.encode(&mut encoder, frame, targets, Some(view));
        self.queue.submit([encoder.finish()]);
    }

    /// `height` rows of `width` bytes out of a mapped readback buffer whose rows are `row` apart.
    fn read(&self, buffer: &wgpu::Buffer, row: u32, width: u32, height: u32) -> Result<Vec<u8>> {
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| anyhow!("waiting on the frame: {e}"))?;
        rx.recv()?.map_err(|e| anyhow!("reading the frame back: {e}"))?;
        let mapped = slice.get_mapped_range().map_err(|e| anyhow!("reading the frame back: {e}"))?;
        let mut out = Vec::with_capacity((width * height) as usize);
        for y in 0..height as usize {
            let at = y * row as usize;
            out.extend_from_slice(&mapped[at..at + width as usize]);
        }
        drop(mapped);
        buffer.unmap();
        Ok(out)
    }

    /// The solid under one pixel: `view` is a projection cropped to that pixel, so the pass draws
    /// one pixel; `back` lets back faces (a cut solid's inside) be hit too.
    pub fn pick(&self, view: &ViewUniform, draws: &[IdDraw], solids: &[Option<&SolidBuffers>], back: bool) -> Result<Option<IdHit>> {
        let device = &self.device;
        let extent = wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 };
        let target = |format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("pick"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let ids = target(ID);
        let depth = target(DEPTH);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pick readback"),
            size: wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = self.frame_group(view, &[], None, None);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("pick") });
        {
            let ids_view = ids.create_view(&Default::default());
            let depth_view = depth.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pick"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &ids_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.id[usize::from(back)]);
            pass.set_bind_group(0, &group, &[]);
            for d in draws {
                let Some(Some(s)) = solids.get(d.mesh) else { continue };
                if s.triangles == 0 {
                    continue;
                }
                let id = d.mesh as u32 + 1;
                pass.set_vertex_buffer(0, s.positions.slice(..));
                pass.set_index_buffer(s.indices.slice(..), s.format);
                pass.draw_indexed(0..s.triangles * 3, 0, id..id + 1);
            }
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &ids, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT), rows_per_image: Some(1) },
            },
            extent,
        );
        self.queue.submit([encoder.finish()]);
        let bytes = self.read(&readback, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT, 16, 1)?;
        let word = |i: usize| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().expect("four bytes"));
        let id = word(0);
        if id & !BACK_FACE == 0 {
            return Ok(None);
        }
        Ok(Some(IdHit {
            mesh: (id & !BACK_FACE) as usize - 1,
            point: [f32::from_bits(word(1)), f32::from_bits(word(2)), f32::from_bits(word(3))],
            back: id & BACK_FACE != 0,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packed_normal_comes_back_within_a_ten_thousandth() {
        for n in [[0.0, 0.0, 1.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0], [0.6, -0.8, 0.0], [0.267, -0.535, -0.802]] {
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2] as f32).sqrt();
            let n = [n[0] / l, n[1] / l, n[2] / l];
            let back = unoct(oct(n));
            let dot = n[0] * back[0] + n[1] * back[1] + n[2] * back[2];
            assert!(dot > 1.0 - 1e-4, "{n:?} came back as {back:?}");
        }
    }
}
