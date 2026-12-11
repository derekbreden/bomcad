// The stage's backdrop, and the pick pass that says which solid lies under a pixel.

// One triangle over the whole frame, at the far plane.
@vertex
fn vs_backdrop(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
  var corners = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
  return vec4<f32>(corners[vi], 1.0, 1.0);
}

// A radial gradient from the top centre of the backdrop the frame sits in: the centre colour
// there, the middle colour halfway to the farthest corner, the edge colour at it. Dithered by a
// third of a step against banding.
@fragment
fn fs_backdrop(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
  let size = view.backdrop_frame.zw;
  let d = at.xy + view.backdrop_frame.xy - vec2<f32>(0.5 * size.x, 0.0);
  let r = clamp(length(d) / length(vec2<f32>(0.5 * size.x, size.y)), 0.0, 1.0);
  let inner = mix(view.backdrop[0].rgb, view.backdrop[1].rgb, r * 2.0);
  let outer = mix(view.backdrop[1].rgb, view.backdrop[2].rgb, r * 2.0 - 1.0);
  var c = select(outer, inner, r < 0.5);
  let p = floor(at.xy);
  let noise = fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
  c += (noise - 0.5) / 255.0 * 0.66;
  return vec4<f32>(c, 1.0);
}

struct IdOut {
  @builtin(position) clip: vec4<f32>,
  @location(0) world: vec3<f32>,
  @location(1) @interpolate(flat) id: u32,
}

@vertex
fn vs_id(@location(0) position: vec3<f32>, @builtin(instance_index) id: u32) -> IdOut {
  var o: IdOut;
  o.clip = view.view_proj * vec4<f32>(position, 1.0);
  o.world = position;
  o.id = id;
  return o;
}

// The solid's id (its index plus one, the top bit set for a back face) and the world point.
@fragment
fn fs_id(in: IdOut, @builtin(front_facing) front: bool) -> @location(0) vec4<u32> {
  if (clipped(in.world)) {
    discard;
  }
  let id = in.id | select(0x80000000u, 0u, front);
  return vec4<u32>(id, bitcast<u32>(in.world.x), bitcast<u32>(in.world.y), bitcast<u32>(in.world.z));
}
