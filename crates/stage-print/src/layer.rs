//! The print's layer on the stage: its lists on the GPU, its pipelines, and the draws of one
//! frame.

use crate::palette::{self, Coloring, Group};
use crate::plan::{Drawn, Plan};
use bomcad_print::Move;
use bomcad_render::gpu::{
    COLOR, COMMON_WGSL, DEPTH, Gpu, Layer, LayerKit, Phase, SAMPLES, SURFACE_WGSL,
};
use std::sync::Arc;

/// Vertices of a quad (the plate, a travel line), a strip.
const QUAD: u32 = 4;
/// A bead's tent (`toolpath.wgsl`): two sides along it and a point at each end, as triangles
/// over its eight points.
const TENT: [u16; 24] = [
    0, 2, 5, 0, 5, 4, 1, 4, 5, 1, 5, 3, 0, 4, 6, 4, 1, 6, 2, 7, 5, 5, 7, 3,
];
/// Bytes a fill writes into a mapped buffer at a time.
const CHUNK: usize = 1 << 20;

/// What a frame needs to know besides the lists: the moment's ranges and how to colour them.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub drawn: Drawn,
    pub coloring: Coloring,
    /// Bits of the hidden groups.
    pub hidden: u32,
}

/// The plate's fixed values, linear colours and ranges, laid out as `Params` in the shader.
pub struct Fixed {
    pub origin: [f32; 3],
    pub start: [f32; 3],
    /// Low x, low y, high x, high y of the bed, mm.
    pub bed: [f32; 4],
    pub heights: [f32; 2],
    pub speeds: [f32; 2],
    /// Linear colours of the filaments, by tool.
    pub tools: [[f32; 4]; 16],
}

/// A print's lists and pipelines on the GPU.
pub struct Uploaded {
    params: wgpu::Buffer,
    tent: wgpu::Buffer,
    group: wgpu::BindGroup,
    listed: wgpu::RenderPipeline,
    direct: wgpu::RenderPipeline,
    arc: wgpu::RenderPipeline,
    travel: wgpu::RenderPipeline,
    plate: wgpu::RenderPipeline,
    fixed: Vec<u8>,
    /// What the lists take on the GPU.
    pub bytes: u64,
}

/// `size` bytes filled by `fill(offset, bytes)` a piece at a time; where memory is shared, written
/// straight into the buffer the GPU reads.
fn filled(
    gpu: &Gpu,
    label: &str,
    size: usize,
    usage: wgpu::BufferUsages,
    fill: &dyn Fn(usize, &mut [u8]),
) -> wgpu::Buffer {
    let size = size.max(16).next_multiple_of(16);
    let direct = gpu
        .device
        .features()
        .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size as u64,
        usage: if direct {
            usage | wgpu::BufferUsages::MAP_WRITE
        } else {
            usage
        },
        mapped_at_creation: true,
    });
    if let Ok(mut mapped) = buffer.slice(..).get_mapped_range_mut() {
        let mut chunk = vec![0u8; CHUNK.min(size)];
        let mut at = 0;
        while at < size {
            let n = (size - at).min(CHUNK);
            chunk[..n].fill(0);
            fill(at, &mut chunk[..n]);
            mapped.slice(at..at + n).copy_from_slice(&chunk[..n]);
            at += n;
        }
    }
    buffer.unmap();
    buffer
}

/// A fill that writes records of `width` bytes, record `i` by `write(i, bytes)`, for `count`.
fn records(
    count: usize,
    width: usize,
    write: impl Fn(usize, &mut [u8]),
) -> impl Fn(usize, &mut [u8]) {
    move |at, out| {
        for (k, slot) in out.chunks_exact_mut(width).enumerate() {
            let i = at / width + k;
            if i < count {
                write(i, slot);
            }
        }
    }
}

fn words(values: &[u32], out: &mut [u8]) {
    for (v, o) in values.iter().zip(out.chunks_exact_mut(4)) {
        o.copy_from_slice(&v.to_le_bytes());
    }
}

impl Uploaded {
    /// Uploads a plate's moves and `plan`'s lists, and makes the pipelines. The moves are let go
    /// once uploaded, and the plan's listed beads taken, before the next list is made.
    pub fn new(gpu: &Gpu, moves: Vec<Move>, plan: &mut Plan, fixed: &Fixed) -> Uploaded {
        let storage = wgpu::BufferUsages::STORAGE;
        let move_buffer = filled(
            gpu,
            "toolpath moves",
            moves.len() * 16,
            storage,
            &records(moves.len(), 16, |i, o| {
                let m = &moves[i];
                o[0..4].copy_from_slice(&m.time.to_le_bytes());
                for (k, v) in [m.end[0], m.end[1], m.end[2], m.layer].iter().enumerate() {
                    o[4 + 2 * k..6 + 2 * k].copy_from_slice(&v.to_le_bytes());
                }
                o[12..16].copy_from_slice(&[m.width, m.height, m.kind, m.flags]);
            }),
        );
        drop(moves);
        let beads = std::mem::take(&mut plan.listed);
        let listed = filled(
            gpu,
            "toolpath listed",
            beads.len() * 4,
            storage,
            &records(beads.len(), 4, |i, o| words(&[beads[i]], o)),
        );
        drop(beads);
        let arcs = filled(
            gpu,
            "toolpath arcs",
            plan.arcs.len() * 16,
            storage,
            &records(plan.arcs.len(), 16, |i, o| words(&plan.arcs[i], o)),
        );
        let pieces = filled(
            gpu,
            "toolpath arc pieces",
            plan.pieces.len() * 8,
            storage,
            &records(plan.pieces.len(), 8, |i, o| words(&plan.pieces[i], o)),
        );
        let travels = filled(
            gpu,
            "toolpath travel",
            plan.travels.len() * 4,
            storage,
            &records(plan.travels.len(), 4, |i, o| words(&[plan.travels[i]], o)),
        );
        let fixed = fixed_bytes(fixed);
        let params = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("toolpath params"),
            size: fixed.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let entry = |binding, uniform: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: if uniform {
                    wgpu::BufferBindingType::Uniform
                } else {
                    wgpu::BufferBindingType::Storage { read_only: true }
                },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("toolpath"),
                entries: &[
                    entry(0, true),
                    entry(1, false),
                    entry(2, false),
                    entry(3, false),
                    entry(4, false),
                    entry(5, false),
                ],
            });
        let buffers = [&params, &move_buffer, &listed, &arcs, &pieces, &travels];
        let entries: Vec<wgpu::BindGroupEntry> = buffers
            .iter()
            .enumerate()
            .map(|(i, b)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: b.as_entire_binding(),
            })
            .collect();
        let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("toolpath"),
            layout: &layout,
            entries: &entries,
        });
        let bytes = buffers.iter().map(|b| b.size()).sum();

        let source = [COMMON_WGSL, SURFACE_WGSL, include_str!("toolpath.wgsl")].concat();
        let module = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("toolpath"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
        let pipeline_layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("toolpath"),
                bind_group_layouts: &[Some(gpu.frame_layout()), None, None, Some(&layout)],
                immediate_size: 0,
            });
        let make = |vs: &str, fs: &str, topology: wgpu::PrimitiveTopology| {
            gpu.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(vs),
                    layout: Some(&pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some(vs),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: wgpu::PrimitiveState {
                        topology,
                        cull_mode: None,
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: DEPTH,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::LessEqual),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: wgpu::MultisampleState {
                        count: SAMPLES,
                        mask: !0,
                        alpha_to_coverage_enabled: false,
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some(fs),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: COLOR,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
        };
        let (list, strip) = (
            wgpu::PrimitiveTopology::TriangleList,
            wgpu::PrimitiveTopology::TriangleStrip,
        );
        Uploaded {
            listed: make("vs_listed", "fs_bead", list),
            direct: make("vs_direct", "fs_bead", list),
            arc: make("vs_arc", "fs_bead", list),
            travel: make("vs_travel", "fs_travel", strip),
            plate: make("vs_plate", "fs_plate", strip),
            tent: filled(
                gpu,
                "bead tent",
                TENT.len() * 2,
                wgpu::BufferUsages::INDEX,
                &records(TENT.len(), 2, |i, o| {
                    o.copy_from_slice(&TENT[i].to_le_bytes())
                }),
            ),
            params,
            group,
            fixed,
            bytes,
        }
    }
}

/// `Params` as the shader lays it out, without its `state` word, which each frame writes.
fn fixed_bytes(f: &Fixed) -> Vec<u8> {
    let mut v: Vec<f32> = Vec::new();
    v.extend(f.origin);
    v.push(0.0);
    v.extend(f.start);
    v.push(0.0);
    v.extend(f.bed);
    v.extend([f.heights[0], f.heights[1], f.speeds[0], f.speeds[1]]);
    let mut out: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
    out.extend([0u8; 16]);
    let mut tail: Vec<f32> = Vec::new();
    for g in 0..8 {
        tail.extend(
            Group::ALL
                .get(g)
                .map_or([0.0; 4], |g| palette::linear(g.color())),
        );
    }
    tail.extend(palette::SHADE);
    for t in f.tools {
        tail.extend(t);
    }
    for c in palette::HEIGHT_RAMP
        .iter()
        .chain(palette::SPEED_RAMP.iter())
    {
        tail.extend(palette::linear(*c));
    }
    for c in [
        palette::PLATE,
        palette::PLATE_LINE,
        palette::PLATE_LINE_MAJOR,
        palette::PLATE_EDGE,
    ] {
        tail.extend(palette::linear(c));
    }
    out.extend(tail.iter().flat_map(|x| x.to_le_bytes()));
    out
}

/// A frame of more beads than this may not fit the GPU's tile memory in one go
/// (`Layer::heavy`); the most any frame of a 9 million move print draws is about 2.5 million.
const HEAVY: usize = 2_600_000;

/// Where `state` sits in `Params`: after origin, start, bed and ranges.
const STATE_AT: usize = 64;

/// The print on a stage: draws what `look` says, from what `uploaded` holds.
pub struct PrintLayer {
    pub uploaded: Arc<Uploaded>,
    /// The frame's look, asked for each frame; and whether the print is playing.
    pub look: Box<dyn Fn() -> (Look, bool) + Send + Sync>,
}

impl Layer for PrintLayer {
    fn draw(&self, phase: Phase, pass: &mut wgpu::RenderPass<'_>, kit: &LayerKit) {
        if phase != Phase::Opaque {
            return;
        }
        let (look, _) = (self.look)();
        let up = &self.uploaded;
        let mut params = up.fixed.clone();
        let (partial, share) = look.drawn.partial.unwrap_or((u32::MAX, 1.0));
        let coloring = Coloring::ALL
            .iter()
            .position(|&c| c == look.coloring)
            .unwrap_or(0) as u32;
        for (k, w) in [partial, share.to_bits(), coloring, look.hidden]
            .iter()
            .enumerate()
        {
            params[STATE_AT + 4 * k..STATE_AT + 4 * k + 4].copy_from_slice(&w.to_le_bytes());
        }
        kit.gpu.queue.write_buffer(&up.params, 0, &params);
        pass.set_bind_group(0, kit.frame, &[]);
        pass.set_bind_group(3, &up.group, &[]);
        pass.set_pipeline(&up.plate);
        pass.draw(0..QUAD, 0..1);
        let tent = 0..TENT.len() as u32;
        pass.set_index_buffer(up.tent.slice(..), wgpu::IndexFormat::Uint16);
        if !look.drawn.listed.is_empty() {
            pass.set_pipeline(&up.listed);
            for range in &look.drawn.listed {
                pass.draw_indexed(tent.clone(), 0, range.clone());
            }
        }
        if !look.drawn.direct.is_empty() {
            pass.set_pipeline(&up.direct);
            pass.draw_indexed(tent.clone(), 0, look.drawn.direct.clone());
        }
        if look.drawn.pieces > 0 {
            pass.set_pipeline(&up.arc);
            pass.draw_indexed(tent, 0, 0..look.drawn.pieces);
        }
        if look.drawn.travels > 0 && look.hidden & Group::Travel.bit() == 0 {
            pass.set_pipeline(&up.travel);
            pass.draw(0..QUAD, 0..look.drawn.travels);
        }
    }

    fn animating(&self) -> bool {
        (self.look)().1
    }

    fn heavy(&self) -> bool {
        let (look, _) = (self.look)();
        let beads: usize = look.drawn.listed.iter().map(|r| r.len()).sum::<usize>()
            + look.drawn.direct.len()
            + look.drawn.pieces as usize;
        beads > HEAVY
    }
}
