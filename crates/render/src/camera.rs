//! Where the camera stands, the planes it sees between and the fog it sees through, by the
//! same rules a three.js viewer of the scene uses.

use crate::job::{Framing, Job, Vec3};
use crate::scene::Aabb;
use glam::{DMat4, DVec2, DVec3, DVec4};

/// The perspective camera's vertical field of view.
pub const FOV_Y_DEG: f64 = 45.0;

#[derive(Clone, Debug)]
pub struct Camera {
    pub ortho: bool,
    pub eye: DVec3,
    pub target: DVec3,
    pub up: DVec3,
    /// Orthographic half-height, in mm.
    pub half: f64,
    pub width: u32,
    pub height: u32,
    pub near: f64,
    pub far: f64,
    /// Fog near and far, in view depth.
    pub fog: (f64, f64),
    view: DMat4,
    proj: DMat4,
}

/// three.js's `Matrix4.lookAt`, including its nudge when `up` lies along the view.
fn look_at(eye: DVec3, target: DVec3, up: DVec3) -> DMat4 {
    let mut z = eye - target;
    if z.length_squared() == 0.0 {
        z.z = 1.0;
    }
    z = z.normalize();
    let mut x = up.cross(z);
    if x.length_squared() == 0.0 {
        if up.z.abs() == 1.0 {
            z.x += 0.0001;
        } else {
            z.z += 0.0001;
        }
        z = z.normalize();
        x = up.cross(z);
    }
    x = x.normalize();
    let y = z.cross(x);
    // The camera's world matrix is [x y z eye]; the view matrix is its inverse.
    let world = DMat4::from_cols(x.extend(0.0), y.extend(0.0), z.extend(0.0), eye.extend(1.0));
    world.inverse()
}

/// A right-handed perspective projection onto wgpu's clip space, depth 0 at `near`, 1 at `far`.
fn perspective(fov_y: f64, aspect: f64, near: f64, far: f64) -> DMat4 {
    let f = 1.0 / (fov_y / 2.0).tan();
    let d = near - far;
    DMat4::from_cols(
        DVec4::new(f / aspect, 0.0, 0.0, 0.0),
        DVec4::new(0.0, f, 0.0, 0.0),
        DVec4::new(0.0, 0.0, far / d, -1.0),
        DVec4::new(0.0, 0.0, near * far / d, 0.0),
    )
}

/// The orthographic one, the same clip space.
fn orthographic(left: f64, right: f64, bottom: f64, top: f64, near: f64, far: f64) -> DMat4 {
    let d = near - far;
    DMat4::from_cols(
        DVec4::new(2.0 / (right - left), 0.0, 0.0, 0.0),
        DVec4::new(0.0, 2.0 / (top - bottom), 0.0, 0.0),
        DVec4::new(0.0, 0.0, 1.0 / d, 0.0),
        DVec4::new(-(right + left) / (right - left), -(top + bottom) / (top - bottom), near / d, 1.0),
    )
}

/// The near and far planes for a camera `distance` from a sphere of `radius`.
pub fn depth_range(distance: f64, radius: f64) -> (f64, f64) {
    let near = (distance - radius * 1.25).max(distance * 0.002).max(1e-4);
    (near, (distance + radius * 2.0).max(near * 1.01))
}

/// The fog of a model framed 2.5 of its largest sides away,
/// with the fade complete three radii past the model's back. A picture's fog is a function of
/// the model it shows, not of the camera that shows it.
///
/// A camera standing farther off than that (an orthographic look stands eight radii out) moves
/// the fade out by the difference, so the model is not drawn already faded.
pub fn fog_range(model: &Aabb, eye: DVec3) -> (f64, f64) {
    let distance = model.max_dim() * 2.5;
    let radius = model.radius();
    let beyond = if model.is_empty() { 0.0 } else { (eye.distance(DVec3::from(model.center())) - distance).max(0.0) };
    ((distance - radius).max(0.0) + beyond, distance + radius * 3.0 + beyond)
}

/// The point to look at and the orthographic half-height that frame `points` seen from the
/// direction `cam` with `up` (the up a three.js camera has), so every point falls inside a
/// `width` × `height` frame with `margin` (1.04 leaves 2% clear at the tighter pair of edges).
/// Every point is projected, so a frame never crops; `None` with no points.
pub fn ortho_fit(points: impl IntoIterator<Item = [f64; 3]>, cam: [f64; 3], up: [f64; 3], width: u32, height: u32, margin: f64) -> Option<([f64; 3], f64)> {
    let axes = Axes::new(cam, up);
    let mut extent = Extent::EMPTY;
    for p in points {
        extent.add(axes.project(p));
    }
    axes.fit(&extent, width, height, margin)
}

/// The axes a frame seen from the direction `cam` with `up` lays points out on: across the
/// frame, up it, and into it.
#[derive(Clone, Copy, Debug)]
pub struct Axes {
    right: DVec3,
    up: DVec3,
    forward: DVec3,
}

/// How far points reach along each of a frame's `Axes`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extent {
    pub lo: DVec3,
    pub hi: DVec3,
}

impl Extent {
    pub const EMPTY: Extent = Extent { lo: DVec3::splat(f64::INFINITY), hi: DVec3::splat(f64::NEG_INFINITY) };

    pub fn add(&mut self, q: DVec3) {
        self.lo = self.lo.min(q);
        self.hi = self.hi.max(q);
    }

    pub fn union(&mut self, other: &Extent) {
        self.lo = self.lo.min(other.lo);
        self.hi = self.hi.max(other.hi);
    }
}

impl Axes {
    pub fn new(cam: [f64; 3], up: [f64; 3]) -> Axes {
        let forward = -DVec3::from(cam).normalize_or(DVec3::Z);
        let mut right = forward.cross(DVec3::from(up));
        if right.length_squared() < 1e-12 {
            right = forward.any_orthonormal_vector();
        }
        let right = right.normalize();
        Axes { right, up: right.cross(forward), forward }
    }

    /// `p` along the frame's axes.
    pub fn project(&self, p: [f64; 3]) -> DVec3 {
        let p = DVec3::from(p);
        DVec3::new(p.dot(self.right), p.dot(self.up), p.dot(self.forward))
    }

    /// `ortho_fit` of points that reach `extent` along these axes.
    pub fn fit(&self, extent: &Extent, width: u32, height: u32, margin: f64) -> Option<([f64; 3], f64)> {
        let Extent { lo, hi } = *extent;
        if !(lo.x <= hi.x) {
            return None;
        }
        let c = (lo + hi) / 2.0;
        let target = self.right * c.x + self.up * c.y + self.forward * c.z;
        let aspect = width.max(1) as f64 / height.max(1) as f64;
        let half = ((hi.y - lo.y) / 2.0).max((hi.x - lo.x) / 2.0 / aspect).max(1e-3);
        Some((target.to_array(), half * margin))
    }
}

fn corners(b: &Aabb) -> impl Iterator<Item = DVec3> {
    (0..8).map(|i| DVec3::from(std::array::from_fn::<f64, 3, _>(|k| if i >> k & 1 == 1 { b.max[k] } else { b.min[k] })))
}

impl Camera {
    /// Frame `subject` for `job`; the depth planes are fitted to `whole`, everything in the frame.
    pub fn frame(job: &Job, subject: &Aabb, whole: &Aabb, fog_box: &Aabb, width: u32, height: u32) -> Camera {
        let (cam, up) = job.cam_up();
        let center = DVec3::from(subject.center());
        let target = job.target.map(|t| DVec3::from(t.0)).unwrap_or(center);
        let dir = DVec3::from(cam).normalize_or(DVec3::Z);
        let ortho = job.is_ortho();
        let (radius, margin, zoom) = match job.framing() {
            Framing::Posed => (subject.max_dim() * 0.5, 1.1, 3.0),
            Framing::Look => (subject.max_dim().max(1.0) * 0.5, 1.15, 2.5),
        };
        let margin = job.margin.unwrap_or(margin);
        let zoom = job.zoom.unwrap_or(zoom);
        let half = job.span.unwrap_or(radius * margin);
        let distance = job.distance.unwrap_or(match (ortho, job.framing()) {
            (true, Framing::Look) => radius.max(half) * 8.0,
            _ => radius * zoom,
        });
        let eye = target + dir * distance;
        let (sphere, sphere_radius) = match &job.depth {
            Some(d) => (DVec3::from(d.center), d.radius),
            None => (DVec3::from(whole.center()), whole.radius()),
        };
        let (near, far) = depth_range(eye.distance(sphere), sphere_radius);
        let mut c = Camera {
            ortho,
            eye,
            target,
            up: DVec3::from(up),
            half,
            width,
            height,
            near,
            far,
            fog: fog_range(fog_box, eye),
            view: DMat4::IDENTITY,
            proj: DMat4::IDENTITY,
        };
        c.update();
        c
    }

    /// `frame`, standing back just far enough that every corner of `subject` falls inside the
    /// middle `fill` of the frame's width and height (0.8 leaves a tenth of the frame clear on each
    /// side), whatever the frame's shape. A job that sets its own distance or span keeps it.
    pub fn fit(job: &Job, subject: &Aabb, whole: &Aabb, fog_box: &Aabb, width: u32, height: u32, fill: f64) -> Camera {
        let first = Camera::frame(job, subject, whole, fog_box, width, height);
        if job.distance.is_some() || job.span.is_some() || subject.is_empty() || !(fill > 0.0) {
            return first;
        }
        let aspect = first.aspect().max(1e-6);
        let corners = corners(subject).map(|p| first.view.transform_vector3(p - first.target));
        let least = subject.max_dim().max(1e-3) * 1e-3;
        let mut job = job.clone();
        if first.ortho {
            let half = corners.fold(0.0_f64, |h, v| h.max(v.y.abs()).max(v.x.abs() / aspect));
            job.span = Some((half / fill).max(least));
        } else {
            let f = 1.0 / (FOV_Y_DEG.to_radians() / 2.0).tan();
            let distance = corners.fold(0.0_f64, |d, v| d.max(v.z + f * (v.x.abs() / aspect).max(v.y.abs()) / fill));
            job.distance = Some(distance.max(least));
        }
        Camera::frame(&job, subject, whole, fog_box, width, height)
    }

    /// A first view, framed on the projected bodies. In perspective the centre of a 3D box can
    /// sit well above the centre of the part's silhouette. Fit each side independently, leaving
    /// a little more room below the part for the tools.
    pub(crate) fn opening<'a>(bodies: impl Iterator<Item = &'a Aabb>, whole: &Aabb, width: u32, height: u32) -> Camera {
        let job = Job { cam: Some(Vec3([1.0, -1.2, 1.12])), ..Job::default() };
        Camera::fit_inside(job, bodies, whole, whole, [width, height], [0.1, 0.08, 0.1, 0.15])
    }

    /// Fit the projected bodies between the insets (fractions from left, top, right, bottom).
    /// The depth range still takes in the whole scene, including any build plate.
    pub(crate) fn fit_inside<'a>(
        mut job: Job, bodies: impl Iterator<Item = &'a Aabb>, subject: &Aabb, whole: &Aabb,
        [width, height]: [u32; 2], insets: [f64; 4],
    ) -> Camera {
        let basis = Camera::frame(&job, subject, whole, whole, width, height);
        let [left, top, right, bottom] = insets.map(|v| 1.0 - 2.0 * v.clamp(0.0, 0.4));
        let scale = if basis.ortho { 1.0 } else { (FOV_Y_DEG.to_radians() / 2.0).tan() };
        let lower = DVec2::new(left * basis.aspect(), bottom) * scale;
        let upper = DVec2::new(right * basis.aspect(), top) * scale;
        let mut low = DVec2::splat(f64::INFINITY);
        let mut high = -low;
        for point in bodies.filter(|b| !b.is_empty()).flat_map(corners) {
            let p = basis.view.transform_vector3(point - basis.target);
            // Project the four sides of the frustum back to the target plane. A point z
            // closer to the eye has z times the side's slope less room on that side.
            let z = if basis.ortho { 0.0 } else { p.z };
            low = low.min(p.truncate() - lower * z);
            high = high.max(p.truncate() + upper * z);
        }
        if !low.is_finite() { return basis; }
        let needed = ((high - low) / (lower + upper)).max_element().max(1e-3);
        let (size, offset) = if let Some(distance) = job.distance {
            // An orbit of the opening view keeps the original pivot and distance while
            // there is room. At an edge, move the least amount that keeps the part in view.
            let size = distance.max(needed);
            (size, DVec2::ZERO.max(high - upper * size).min(low + lower * size))
        } else {
            (needed, (high + low + (lower - upper) * needed) * 0.5)
        };
        let target = basis.target + basis.view.inverse().transform_vector3(offset.extend(0.0));
        job.target = Some(Vec3(target.to_array()));
        if basis.ortho {
            job.span = Some(size);
        } else {
            job.distance = Some(size);
        }
        Camera::frame(&job, subject, whole, whole, width, height)
    }

    pub fn update(&mut self) {
        self.view = look_at(self.eye, self.target, self.up);
        let aspect = self.aspect();
        self.proj = if self.ortho {
            let h = self.half;
            orthographic(-h * aspect, h * aspect, -h, h, self.near, self.far)
        } else {
            perspective(FOV_Y_DEG.to_radians(), aspect, self.near, self.far)
        };
    }

    pub fn aspect(&self) -> f64 {
        self.width as f64 / self.height as f64
    }

    pub fn view(&self) -> DMat4 {
        self.view
    }

    pub fn proj(&self) -> DMat4 {
        self.proj
    }

    pub fn view_proj(&self) -> DMat4 {
        self.proj * self.view
    }

    /// Unit vector from the scene toward the camera.
    pub fn back(&self) -> DVec3 {
        (self.eye - self.target).normalize_or(DVec3::Z)
    }

    /// World point to pixel (x right, y down) and NDC depth (0 at near, 1 at far).
    pub fn to_screen(&self, p: DVec3) -> (f64, f64, f64) {
        let c = self.view_proj() * DVec4::new(p.x, p.y, p.z, 1.0);
        let n = c.truncate() / c.w;
        (
            (n.x * 0.5 + 0.5) * self.width as f64,
            (-n.y * 0.5 + 0.5) * self.height as f64,
            n.z,
        )
    }

    /// NDC (x, y in -1..1, z in 0..1) back to world.
    pub fn unproject(&self, x: f64, y: f64, z: f64) -> DVec3 {
        let c = self.view_proj().inverse() * DVec4::new(x, y, z, 1.0);
        c.truncate() / c.w
    }

    /// The ray a click at pixel (x, y) casts: origin and unit direction.
    pub fn pixel_ray(&self, x: f64, y: f64) -> (DVec3, DVec3) {
        let nx = x / self.width as f64 * 2.0 - 1.0;
        let ny = -(y / self.height as f64) * 2.0 + 1.0;
        let a = self.unproject(nx, ny, 0.0);
        let b = self.unproject(nx, ny, 1.0);
        (a, (b - a).normalize())
    }

    /// NDC depth of the target, for reading the frame's world rectangle at the target plane.
    pub fn target_depth(&self) -> f64 {
        self.to_screen(self.target).2
    }

    /// Millimetres one pixel spans at the target plane.
    pub fn mm_per_px(&self) -> f64 {
        let z = self.target_depth();
        self.unproject(-1.0, -1.0, z).distance(self.unproject(1.0, -1.0, z)) / self.width as f64
    }

    /// The frame's up in the world: the camera's own Y axis.
    pub fn screen_up(&self) -> DVec3 {
        self.view.inverse().y_axis.truncate()
    }

    pub fn report(&self) -> serde_json::Value {
        let r = |v: DVec3| [v.x, v.y, v.z];
        let mut out = serde_json::json!({
            "projection": if self.ortho { "orthographic" } else { "perspective" },
            "position": r(self.eye),
            "target": r(self.target),
            "up": r(self.up),
            "screen_up": r(self.screen_up()),
            "near": self.near,
            "far": self.far,
            "aspect": self.aspect(),
            "width": self.width,
            "height": self.height,
            "view_proj": self.view_proj().to_cols_array(),
        });
        if self.ortho {
            out["half"] = self.half.into();
        } else {
            out["fov"] = FOV_Y_DEG.into();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_lands_mid_frame() {
        let mut job = Job::default();
        job.cam = Some(crate::job::Vec3([1.0, -1.0, 1.0]));
        let b = Aabb { min: [0.0; 3], max: [100.0, 50.0, 80.0] };
        let c = Camera::frame(&job, &b, &b, &b, 1600, 1200);
        let (x, y, z) = c.to_screen(DVec3::from(b.center()));
        assert!((x - 800.0).abs() < 1e-6 && (y - 600.0).abs() < 1e-6 && z > 0.0 && z < 1.0);
    }

    #[test]
    fn the_depth_planes_map_to_zero_and_one() {
        for p in [perspective(0.8, 1.5, 2.0, 50.0), orthographic(-3.0, 3.0, -2.0, 2.0, 2.0, 50.0)] {
            let near = p * DVec4::new(0.3, 0.2, -2.0, 1.0);
            let far = p * DVec4::new(0.3, 0.2, -50.0, 1.0);
            assert!((near.z / near.w).abs() < 1e-12 && (far.z / far.w - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn a_far_orthographic_camera_does_not_fade_its_model() {
        let job = Job { look: true, ortho: true, ..Job::default() };
        let b = Aabb { min: [0.0; 3], max: [10.0, 30.0, 12.0] };
        let c = Camera::frame(&job, &b, &b, &b, 1400, 1100);
        let to_center = c.eye.distance(DVec3::from(b.center()));
        assert!(to_center > b.max_dim() * 2.5, "the look stands farther off than the default framing");
        assert!(c.fog.0 >= to_center - b.radius() - 1e-9, "fog starts behind the model's front: {:?}", c.fog);
        // A posed perspective picture keeps the fog of the default framing.
        let posed = Camera::frame(&Job::default(), &b, &b, &b, 1600, 1200);
        assert_eq!(posed.fog, (b.max_dim() * 2.5 - b.radius(), b.max_dim() * 2.5 + b.radius() * 3.0));
    }

    #[test]
    fn a_fitted_box_fills_the_middle_of_any_frame() {
        let mut job = Job::default();
        job.cam = Some(crate::job::Vec3([1.0, -1.0, 1.0]));
        let b = Aabb { min: [0.0; 3], max: [300.0, 40.0, 60.0] };
        for (w, h) in [(1600, 1200), (600, 900), (2400, 500)] {
            for ortho in [false, true] {
                job.ortho = ortho;
                let c = Camera::fit(&job, &b, &b, &b, w, h, 0.8);
                let mut reach: f64 = 0.0;
                for p in corners(&b) {
                    let (x, y, _) = c.to_screen(p);
                    reach = reach.max((x / w as f64 * 2.0 - 1.0).abs()).max((y / h as f64 * 2.0 - 1.0).abs());
                }
                assert!((reach - 0.8).abs() < 1e-6, "{w}x{h} ortho {ortho}: the farthest corner reaches {reach}");
            }
        }
    }

    #[test]
    fn opening_frames_tall_and_wide_parts_clear_of_the_tools() {
        for size in [[25.0, 60.0, 325.0], [680.0, 15.0, 40.0], [100.0, 60.0, 50.5]] {
            let b = Aabb { min: [0.0; 3], max: size };
            for (w, h) in [(1600, 1200), (600, 900), (2400, 500)] {
                let c = Camera::opening([&b].into_iter(), &b, w, h);
                let mut bounds = Extent::EMPTY;
                for p in corners(&b) {
                    let (x, y, z) = c.to_screen(p);
                    bounds.add(DVec3::new(x / w as f64, y / h as f64, z));
                }
                assert!(bounds.lo.min_element() >= 0.0 && bounds.hi.max_element() <= 1.0, "{bounds:?}");
                assert!(bounds.lo.y > 0.079 && bounds.hi.y < 0.851, "{bounds:?}");
                let extent = bounds.hi - bounds.lo;
                assert!(extent.x > 0.799 || extent.y > 0.769, "{bounds:?}");
            }
        }
    }

    #[test]
    fn up_along_the_view_is_nudged() {
        let v = look_at(DVec3::new(0.0, 0.0, 10.0), DVec3::ZERO, DVec3::Z);
        assert!(v.is_finite());
    }
}
