// The wipe's divider: a thin light line down the frame at view.wipe.x, over everything.

// Half the line's width, in pixels.
const HALF_PX: f32 = 1.25;

@vertex
fn vs_divider(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
  let corners = array<vec2<f32>, 6>(
    vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
  );
  let c = corners[i];
  let x = (view.wipe.x + c.x * HALF_PX) / view.screen.x * 2.0 - 1.0;
  return vec4<f32>(x, c.y, 0.0, 1.0);
}

@fragment
fn fs_divider() -> @location(0) vec4<f32> {
  return vec4<f32>(1.0, 1.0, 1.0, 0.9);
}
