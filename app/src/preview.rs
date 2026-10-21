//! Tiny analytic ray tracer for the material preview: a sphere or a turned, hovering cube above a
//! choice of floors, lit by a selectable light rig (several area lights + sky), with a ruler for
//! scale. Approximates the OpenPBR layers (base / metal / specular / coat / transmission /
//! subsurface / sheen / emission) closely enough to judge settings; final rendering is KeyShot's job.

use crate::material::Props;
use crate::pipeline::{lin_to_srgb, srgb_to_lin, Maps};
use rayon::prelude::*;
use std::f32::consts::PI;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Shape {
    Sphere,
    Cube,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Lighting {
    Studio,
    ThreePoint,
    Overcast,
    Sun,
    Rim,
    DarkStrips,
}

impl Lighting {
    pub const ALL: [Lighting; 6] =
        [Lighting::Studio, Lighting::ThreePoint, Lighting::Overcast, Lighting::Sun, Lighting::Rim, Lighting::DarkStrips];
    pub fn label(self) -> &'static str {
        match self {
            Lighting::Studio => "Studio softbox",
            Lighting::ThreePoint => "Three-point",
            Lighting::Overcast => "Overcast / soft",
            Lighting::Sun => "Sun + sky",
            Lighting::Rim => "Rim / backlit",
            Lighting::DarkStrips => "Dark studio, strip lights",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Floor {
    Checker,
    WhitePaper,
    GlossyWhite,
    Satin,
    BlackGloss,
    Mirror,
}

impl Floor {
    pub const ALL: [Floor; 6] =
        [Floor::Checker, Floor::WhitePaper, Floor::GlossyWhite, Floor::Satin, Floor::BlackGloss, Floor::Mirror];
    pub fn label(self) -> &'static str {
        match self {
            Floor::Checker => "Gray checker",
            Floor::WhitePaper => "White paper (cyc)",
            Floor::GlossyWhite => "Glossy white",
            Floor::Satin => "Satin gray",
            Floor::BlackGloss => "Black gloss (acrylic)",
            Floor::Mirror => "Mirror",
        }
    }
    /// (albedo a, albedo b for checker, roughness, F0, metallic-like mirror)
    fn props(self) -> (f32, f32, f32, f32, bool) {
        match self {
            Floor::Checker => (0.30, 0.17, 0.8, 0.04, false),
            Floor::WhitePaper => (0.82, 0.82, 0.95, 0.03, false),
            Floor::GlossyWhite => (0.78, 0.78, 0.04, 0.045, false),
            Floor::Satin => (0.32, 0.32, 0.35, 0.04, false),
            Floor::BlackGloss => (0.025, 0.025, 0.02, 0.05, false),
            Floor::Mirror => (0.0, 0.0, 0.0, 0.92, true),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct View {
    pub shape: Shape,
    pub light: [f32; 2], // key light drag position, -2..2 (beyond 1 wraps behind the object)
    pub object_mm: f32,  // sphere diameter / cube edge
    pub exposure: f32,
    pub size: usize,
    pub lighting: Lighting,
    pub light_intensity: f32,
    pub env_intensity: f32,
    pub floor: Floor,
    pub ruler: bool,
}

impl Default for View {
    fn default() -> Self {
        View {
            shape: Shape::Sphere, light: [0.45, 0.55], object_mm: 80.0, exposure: 0.8, size: 560,
            lighting: Lighting::ThreePoint, light_intensity: 1.0, env_intensity: 1.0, floor: Floor::WhitePaper, ruler: true,
        }
    }
}

// ------------------------------------------------------------------ math

#[derive(Clone, Copy, Debug)]
pub struct V3(pub f32, pub f32, pub f32);
impl V3 {
    fn dot(self, o: V3) -> f32 { self.0 * o.0 + self.1 * o.1 + self.2 * o.2 }
    fn len(self) -> f32 { self.dot(self).sqrt() }
    fn norm(self) -> V3 { self * (1.0 / self.len().max(1e-12)) }
    fn cross(self, o: V3) -> V3 { V3(self.1 * o.2 - self.2 * o.1, self.2 * o.0 - self.0 * o.2, self.0 * o.1 - self.1 * o.0) }
    fn get(self, i: usize) -> f32 { [self.0, self.1, self.2][i] }
}
impl std::ops::Add for V3 { type Output = V3; fn add(self, o: V3) -> V3 { V3(self.0 + o.0, self.1 + o.1, self.2 + o.2) } }
impl std::ops::Sub for V3 { type Output = V3; fn sub(self, o: V3) -> V3 { V3(self.0 - o.0, self.1 - o.1, self.2 - o.2) } }
impl std::ops::Mul<f32> for V3 { type Output = V3; fn mul(self, k: f32) -> V3 { V3(self.0 * k, self.1 * k, self.2 * k) } }
impl std::ops::Neg for V3 { type Output = V3; fn neg(self) -> V3 { V3(-self.0, -self.1, -self.2) } }

type Rgb = [f32; 3];
fn add(a: Rgb, b: Rgb) -> Rgb { [a[0] + b[0], a[1] + b[1], a[2] + b[2]] }
fn mul(a: Rgb, b: Rgb) -> Rgb { [a[0] * b[0], a[1] * b[1], a[2] * b[2]] }
fn sc(a: Rgb, k: f32) -> Rgb { [a[0] * k, a[1] * k, a[2] * k] }
fn lerp(a: Rgb, b: Rgb, t: f32) -> Rgb { add(sc(a, 1.0 - t), sc(b, t)) }
fn sub1(a: Rgb) -> Rgb { [1.0 - a[0], 1.0 - a[1], 1.0 - a[2]] }

fn reflect(d: V3, n: V3) -> V3 { d - n * (2.0 * d.dot(n)) }
fn refract(d: V3, n: V3, eta: f32) -> Option<V3> {
    let c = -n.dot(d);
    let k = 1.0 - eta * eta * (1.0 - c * c);
    if k < 0.0 { None } else { Some(d * eta + n * (eta * c - k.sqrt())) }
}
fn schlick(f0: f32, c: f32) -> f32 { f0 + (1.0 - f0) * (1.0 - c.clamp(0.0, 1.0)).powi(5) }

/// 3x3 rotation, columns = local axes in world space.
#[derive(Clone, Copy)]
struct Rot([V3; 3]);
impl Rot {
    fn yaw_pitch(yaw: f32, pitch: f32) -> Rot {
        let (cy, sy, cp, sp) = (yaw.cos(), yaw.sin(), pitch.cos(), pitch.sin());
        // R = Ry(yaw) * Rx(pitch)
        let x = V3(cy, 0.0, -sy);
        let y = V3(sy * sp, cp, cy * sp);
        let z = V3(sy * cp, -sp, cy * cp);
        Rot([x, y, z])
    }
    fn to_world(&self, v: V3) -> V3 { self.0[0] * v.0 + self.0[1] * v.1 + self.0[2] * v.2 }
    fn to_local(&self, v: V3) -> V3 { V3(self.0[0].dot(v), self.0[1].dot(v), self.0[2].dot(v)) }
}

// ------------------------------------------------------------------ scene layout

const FLOOR_Y: f32 = -1.0;
const CUBE_H: f32 = 0.75; // half edge, scene units

pub struct Layout {
    shape: Shape,
    center: V3,
    rot: Rot,
    pub mm_per_unit: f32,
    cam_pos: V3,
    fwd: V3,
    right: V3,
    up: V3,
    fov: f32,
    ruler: Option<Ruler>,
}

#[derive(Clone, Copy)]
struct Ruler {
    x0: f32,
    x1: f32,
    z0: f32, // edge facing the object
    z1: f32,
    top: f32,
    len_mm: f32,
    minor_mm: f32,
}

fn nice_floor(x: f32) -> f32 {
    let e = 10f32.powf(x.log10().floor());
    for m in [5.0, 2.5, 2.0, 1.0] {
        if m * e <= x {
            return m * e;
        }
    }
    e
}

pub fn layout(view: &View) -> Layout {
    let (center, rot, mm_per_unit) = match view.shape {
        Shape::Sphere => (V3(0.0, 0.0, 0.0), Rot::yaw_pitch(0.0, 0.0), view.object_mm / 2.0),
        Shape::Cube => {
            let r = Rot::yaw_pitch(35f32.to_radians(), 24f32.to_radians());
            // lowest corner of the turned cube, then hover a little above the floor
            let reach = CUBE_H * (r.0[0].1.abs() + r.0[1].1.abs() + r.0[2].1.abs());
            (V3(0.0, FLOOR_Y + reach + 0.38, 0.0), r, view.object_mm / (2.0 * CUBE_H))
        }
    };
    // aimed a little above the object so it sits low in the frame, clear of the tool menus
    let target = V3(0.0, center.1 * 0.6 - 0.08, 0.45);
    let cam_pos = target + V3(0.0, 1.35, 5.0);
    let fwd = (target - cam_pos).norm();
    let right = fwd.cross(V3(0.0, 1.0, 0.0)).norm();
    let up = right.cross(fwd);
    let ruler = if view.ruler {
        let len_mm = nice_floor(view.object_mm * 1.15);
        let len = len_mm / mm_per_unit;
        let w = (len * 0.11).clamp(0.16, 0.3);
        let minor_mm = if len_mm / nice_floor(len_mm / 10.0) <= 12.0 { nice_floor(len_mm / 10.0) } else { len_mm / 10.0 };
        let z0 = 1.45;
        Some(Ruler { x0: -len / 2.0, x1: len / 2.0, z0, z1: z0 + w, top: FLOOR_Y + 0.025, len_mm, minor_mm })
    } else {
        None
    };
    Layout { shape: view.shape, center, rot, mm_per_unit, cam_pos, fwd, right, up, fov: 0.36, ruler }
}

impl Layout {
    fn ray(&self, sx: f32, sy: f32) -> V3 {
        (self.fwd + self.right * (sx * self.fov) + self.up * (sy * self.fov)).norm()
    }
    /// World point -> (x, y) in 0..1 screen space.
    fn project(&self, p: V3) -> Option<(f32, f32)> {
        let d = p - self.cam_pos;
        let z = d.dot(self.fwd);
        if z <= 0.0 {
            return None;
        }
        let x = d.dot(self.right) / z / self.fov;
        let y = d.dot(self.up) / z / self.fov;
        Some(((x + 1.0) * 0.5, (1.0 - y) * 0.5))
    }
}

/// The ruler as flat 2D marks over the image (screen space 0..1): a base line along its front
/// edge on the floor and ticks running back from it (long at 0, half and end), plus the labels.
pub fn ruler_overlay(view: &View) -> (Vec<[(f32, f32); 2]>, Vec<((f32, f32), String)>) {
    let l = layout(view);
    let Some(r) = l.ruler else { return (vec![], vec![]) };
    let at = |x: f32, z: f32| l.project(V3(x, FLOOR_Y, z));
    let mut lines = vec![];
    let w = r.z1 - r.z0;
    if let (Some(a), Some(b)) = (at(r.x0, r.z1), at(r.x1, r.z1)) {
        lines.push([a, b]);
    }
    let n = (r.len_mm / r.minor_mm).round().max(1.0) as usize;
    for i in 0..=n {
        let f = i as f32 / n as f32;
        let x = r.x0 + (r.x1 - r.x0) * f;
        let major = i == 0 || i == n || 2 * i == n;
        if let (Some(a), Some(b)) = (at(x, r.z1), at(x, r.z1 - w * if major { 0.75 } else { 0.4 })) {
            lines.push([a, b]);
        }
    }
    let unit = |mm: f32| if r.len_mm >= 100.0 { format!("{} cm", trim(mm / 10.0)) } else { format!("{} mm", trim(mm)) };
    let labels = [0.0, r.len_mm / 2.0, r.len_mm].into_iter().enumerate().filter_map(|(i, mm)| {
        let x = r.x0 + (r.x1 - r.x0) * mm / r.len_mm;
        at(x, r.z1 + 0.06).map(|p| (p, if i == 0 { "0".to_string() } else { unit(mm) }))
    }).collect();
    (lines, labels)
}

fn trim(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

// ------------------------------------------------------------------ lights

#[derive(Clone, Copy)]
struct Light {
    dir: V3,
    radius: f32, // angular radius, radians
    color: Rgb,
    intensity: f32, // irradiance at normal incidence
}

struct Rig {
    lights: Vec<Light>,
    sky_top: Rgb,
    sky_hor: Rgb,
}

fn dir_from(az: f32, el: f32) -> V3 {
    V3(el.cos() * az.sin(), el.sin(), el.cos() * az.cos())
}

fn rig(view: &View) -> Rig {
    let k = light_dir(view.light);
    let kd = V3(k[0], k[1], k[2]).norm();
    let az = kd.0.atan2(kd.2);
    let el = kd.1.clamp(-0.99, 0.99).asin();
    let li = view.light_intensity;
    let ei = view.env_intensity;
    let white = [1.0, 1.0, 1.0];
    let deg = |d: f32| d.to_radians();
    let l = |a: f32, e: f32, r: f32, c: Rgb, i: f32| Light { dir: dir_from(a, e), radius: r, color: c, intensity: i * li };
    let (lights, top, hor) = match view.lighting {
        Lighting::Studio => (vec![
            Light { dir: kd, radius: deg(14.0), color: white, intensity: 1.15 * li },
            l(az + deg(115.0), deg(15.0), deg(30.0), white, 0.28),
        ], [0.55, 0.58, 0.62], [0.32, 0.32, 0.33]),
        Lighting::ThreePoint => (vec![
            Light { dir: kd, radius: deg(10.0), color: [1.0, 0.97, 0.92], intensity: 1.05 * li },
            l(az - deg(95.0), deg(10.0), deg(25.0), [0.92, 0.96, 1.0], 0.35),
            l(az + deg(180.0), deg(35.0), deg(7.0), white, 1.4),
        ], [0.30, 0.31, 0.33], [0.20, 0.20, 0.21]),
        Lighting::Overcast => (vec![
            Light { dir: dir_from(az, el.max(deg(55.0))), radius: deg(45.0), color: white, intensity: 0.55 * li },
        ], [0.85, 0.87, 0.9], [0.55, 0.56, 0.57]),
        Lighting::Sun => (vec![
            Light { dir: kd, radius: deg(0.8), color: [1.0, 0.94, 0.84], intensity: 1.9 * li },
        ], [0.30, 0.42, 0.65], [0.55, 0.60, 0.66]),
        Lighting::Rim => (vec![
            Light { dir: kd, radius: deg(8.0), color: white, intensity: 0.55 * li },
            l(az + deg(150.0), deg(18.0), deg(6.0), white, 1.5),
            l(az - deg(150.0), deg(18.0), deg(6.0), white, 1.5),
        ], [0.16, 0.16, 0.17], [0.10, 0.10, 0.11]),
        Lighting::DarkStrips => {
            // two tall strips at the sides + a soft top light; strips built from small lights
            let mut v = vec![Light { dir: V3(0.0, 1.0, 0.25).norm(), radius: deg(18.0), color: white, intensity: 0.35 * li }];
            for side in [-1.0f32, 1.0] {
                for e in [5.0f32, 22.0, 39.0, 56.0] {
                    v.push(l(az + side * deg(75.0), deg(e), deg(5.0), white, 0.32));
                }
            }
            (v, [0.06, 0.06, 0.065], [0.04, 0.04, 0.045])
        }
    };
    Rig { lights, sky_top: sc(top, ei), sky_hor: sc(hor, ei) }
}

/// Key light direction from a drag position; beyond the unit circle wraps behind the object.
pub fn light_dir(drag: [f32; 2]) -> [f32; 3] {
    let (x, y) = (drag[0], drag[1]);
    let r = (x * x + y * y).sqrt().min(1.98);
    let (dx, dy) = if r > 1e-6 { (x / r, y / r) } else { (0.0, 0.0) };
    let (s, z) = if r <= 1.0 { (r, (1.0 - r * r).sqrt()) } else { (2.0 - r, -(1.0 - (2.0 - r).powi(2)).sqrt()) };
    [dx * s, dy * s, z]
}

// ------------------------------------------------------------------ textures

/// Box-filtered mip level. Normals are averaged without renormalising so their length can
/// widen roughness (Toksvig) - fine bumps seen from afar read as rougher, not as noise.
struct Level {
    n: usize,
    base: Vec<Rgb>,
    normal: Vec<[f32; 3]>,
    rough: Vec<f32>,
    ao: Vec<f32>,
    peak: Vec<f32>, // for the coat's own roughness balance
    height: Vec<f32>, // for parallax
}

fn build_mips(m: &Maps) -> Vec<Level> {
    let mut levels = vec![Level { n: m.n, base: m.base.clone(), normal: m.normal.clone(), rough: m.rough.clone(), ao: m.ao.clone(),
                                  peak: m.peak.clone(), height: m.height.clone() }];
    while levels.last().unwrap().n > 8 && levels.last().unwrap().n % 2 == 0 {
        let l = levels.last().unwrap();
        let (n, h) = (l.n, l.n / 2);
        let mut nl = Level { n: h, base: vec![[0.0; 3]; h * h], normal: vec![[0.0; 3]; h * h], rough: vec![0.0; h * h], ao: vec![0.0; h * h],
                           peak: vec![0.0; h * h], height: vec![0.0; h * h] };
        for y in 0..h {
            for x in 0..h {
                let o = y * h + x;
                for i in [2 * y * n + 2 * x, 2 * y * n + 2 * x + 1, (2 * y + 1) * n + 2 * x, (2 * y + 1) * n + 2 * x + 1] {
                    nl.base[o] = add(nl.base[o], sc(l.base[i], 0.25));
                    nl.normal[o] = add(nl.normal[o], sc(l.normal[i], 0.25));
                    nl.rough[o] += l.rough[i] * 0.25;
                    nl.ao[o] += l.ao[i] * 0.25;
                    nl.peak[o] += l.peak[i] * 0.25;
                    nl.height[o] += l.height[i] * 0.25;
                }
            }
        }
        levels.push(nl);
    }
    levels
}

struct Tex {
    mips: Vec<Level>,
    lod: f32,
}

impl Tex {
    fn sample(&self, u: f32, v: f32) -> (Rgb, V3, f32, f32) {
        let lod = self.lod.clamp(0.0, (self.mips.len() - 1) as f32);
        let l0 = lod.floor() as usize;
        let l1 = (l0 + 1).min(self.mips.len() - 1);
        let f = lod - l0 as f32;
        let (b0, n0, r0, a0) = sample_level(&self.mips[l0], u, v);
        let (b, n, r, a) = if f < 1e-3 || l0 == l1 {
            (b0, n0, r0, a0)
        } else {
            let (b1, n1, r1, a1) = sample_level(&self.mips[l1], u, v);
            (lerp(b0, b1, f), n0 * (1.0 - f) + n1 * f, r0 + (r1 - r0) * f, a0 + (a1 - a0) * f)
        };
        // Toksvig: shortened average normal -> wider lobe
        let len = n.len().clamp(1e-3, 1.0);
        let var = (1.0 - len) / len;
        (b, n.norm(), (r * r + var * 2.0).sqrt().min(1.0), a)
    }

    /// How much of a peak the texture is here (0 = crevice, 1 = peak), at the same mip as `sample`.
    fn peak(&self, u: f32, v: f32) -> f32 {
        self.scalar(u, v, |lv| &lv.peak)
    }

    fn height(&self, u: f32, v: f32) -> f32 {
        self.scalar(u, v, |lv| &lv.height)
    }

    fn scalar(&self, u: f32, v: f32, map: fn(&Level) -> &[f32]) -> f32 {
        let lod = self.lod.clamp(0.0, (self.mips.len() - 1) as f32);
        let l0 = lod.floor() as usize;
        let l1 = (l0 + 1).min(self.mips.len() - 1);
        let f = lod - l0 as f32;
        let at = |lv: &Level| taps(lv.n, u, v).iter().map(|&(i, w)| map(lv)[i] * w).sum::<f32>();
        let p0 = at(&self.mips[l0]);
        if f < 1e-3 || l0 == l1 { p0 } else { p0 + (at(&self.mips[l1]) - p0) * f }
    }

    /// Parallax occlusion: where a ray entering the top of the relief at (u, v) along `d` (tangent
    /// frame, d.2 < 0) first meets the height field. `depth` is the relief in tiles (height 0..1).
    /// Returns the texture coordinates there and how far down it is (0 = top, 1 = deepest crevice).
    fn parallax(&self, u: f32, v: f32, d: V3, depth: f32) -> (f32, f32, f32) {
        let z = (-d.2).max(0.25); // grazing views would smear the texture across the tile
        let (du, dv) = (d.0 / z * depth, -d.1 / z * depth); // texture v runs against the bitangent
        let steps = (10.0 + 30.0 * (1.0 - z)) as usize;
        let gap = |t: f32| t - (1.0 - self.height(u + du * t, v + dv * t)); // >= 0 once below the surface
        let (mut t0, mut g0) = (0.0, gap(0.0));
        if g0 >= 0.0 {
            return (u, v, 0.0);
        }
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let g = gap(t);
            if g >= 0.0 {
                let t = t0 + (t - t0) * -g0 / (g - g0);
                return (u + du * t, v + dv * t, t);
            }
            (t0, g0) = (t, g);
        }
        (u + du, v + dv, 1.0)
    }

    /// The relief's own shadow towards a light `l` (tangent frame) from a point `t` down: 1 = lit.
    fn relief_shadow(&self, u: f32, v: f32, t: f32, l: V3, depth: f32) -> f32 {
        if t <= 0.0 || l.2 <= 0.0 {
            return 1.0;
        }
        let z = l.2.max(0.1);
        let (du, dv) = (l.0 / z * depth, -l.1 / z * depth);
        let mut block = 0f32;
        for i in 1..=8 {
            let a = t * i as f32 / 8.0; // risen this far towards the top
            let s = 1.0 - self.height(u + du * a, v + dv * a); // surface depth there
            block = block.max((t - a - s) * 6.0 * (1.0 - i as f32 / 9.0));
        }
        1.0 - block.clamp(0.0, 1.0)
    }
}

/// The four bilinear taps (index, weight) at (u, v), wrapping around.
fn taps(n: usize, u: f32, v: f32) -> [(usize, f32); 4] {
    let x = u.rem_euclid(1.0) * n as f32 - 0.5;
    let y = v.rem_euclid(1.0) * n as f32 - 0.5;
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let ix = |k: f32| (k as isize).rem_euclid(n as isize) as usize;
    let at = |xx: usize, yy: usize| yy * n + xx;
    [(at(ix(x0), ix(y0)), (1.0 - fx) * (1.0 - fy)), (at(ix(x0 + 1.0), ix(y0)), fx * (1.0 - fy)),
     (at(ix(x0), ix(y0 + 1.0)), (1.0 - fx) * fy), (at(ix(x0 + 1.0), ix(y0 + 1.0)), fx * fy)]
}

fn sample_level(lv: &Level, u: f32, v: f32) -> (Rgb, V3, f32, f32) {
    let (mut b, mut nn, mut r, mut a) = ([0f32; 3], V3(0.0, 0.0, 0.0), 0f32, 0f32);
    for (i, w) in taps(lv.n, u, v) {
        b = add(b, sc(lv.base[i], w));
        let q = lv.normal[i];
        nn = nn + V3(q[0], q[1], q[2]) * w;
        r += lv.rough[i] * w;
        a += lv.ao[i] * w;
    }
    (b, nn, r, a)
}

// ------------------------------------------------------------------ geometry

struct Hit {
    t: f32,
    p: V3,
    n: V3, // geometric normal (world)
    tg: V3,
    bt: V3,
    u: f32, // texture coords in scene units
    v: f32,
}

fn hit_sphere(o: V3, d: V3) -> Option<f32> {
    let b = o.dot(d);
    let c = o.dot(o) - 1.0;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let s = disc.sqrt();
    let t = -b - s;
    if t > 1e-3 { Some(t) } else if -b + s > 1e-3 { Some(-b + s) } else { None }
}

/// Slab test against an axis-aligned box in local space. Returns (t_near, t_far, near axis, far axis).
fn slab(o: V3, d: V3, h: [f32; 3]) -> Option<(f32, f32, usize, usize)> {
    let (mut tn, mut tf, mut an, mut af) = (f32::MIN, f32::MAX, 0, 0);
    for i in 0..3 {
        let (oi, di) = (o.get(i), d.get(i));
        if di.abs() < 1e-9 {
            if oi.abs() > h[i] {
                return None;
            }
            continue;
        }
        let (mut t0, mut t1) = ((-h[i] - oi) / di, (h[i] - oi) / di);
        if t0 > t1 {
            std::mem::swap(&mut t0, &mut t1);
        }
        if t0 > tn { tn = t0; an = i; }
        if t1 < tf { tf = t1; af = i; }
        if tn > tf {
            return None;
        }
    }
    Some((tn, tf, an, af))
}

/// Tangent frame for cube face with outward local normal along `axis` with `sign`.
fn cube_face(axis: usize, sign: f32) -> (V3, V3, V3) {
    let n = match axis { 0 => V3(sign, 0.0, 0.0), 1 => V3(0.0, sign, 0.0), _ => V3(0.0, 0.0, sign) };
    let b = if axis == 1 { V3(0.0, 0.0, -sign) } else { V3(0.0, 1.0, 0.0) };
    (b.cross(n), b, n) // T x B = N (right-handed, OpenGL normal maps)
}

impl Layout {
    fn hit_object(&self, o: V3, d: V3, tile_units: f32) -> Option<Hit> {
        match self.shape {
            Shape::Sphere => {
                let t = hit_sphere(o - self.center, d)?;
                let p = o + d * t;
                let ng = (p - self.center).norm();
                let phi = ng.0.atan2(ng.2);
                let theta = ng.1.clamp(-1.0, 1.0).acos();
                let tg = V3(phi.cos(), 0.0, -phi.sin());
                let bt = V3(-theta.cos() * phi.sin(), theta.sin(), -theta.cos() * phi.cos()).norm();
                Some(Hit { t, p, n: ng, tg, bt, u: phi / tile_units, v: theta / tile_units })
            }
            Shape::Cube => {
                let ol = self.rot.to_local(o - self.center);
                let dl = self.rot.to_local(d);
                let (tn, _tf, ax, _) = slab(ol, dl, [CUBE_H; 3])?;
                if tn <= 1e-3 {
                    return None;
                }
                let pl = ol + dl * tn;
                let sign = pl.get(ax).signum();
                let (t, b, n) = cube_face(ax, sign);
                Some(Hit {
                    t: tn, p: o + d * tn, n: self.rot.to_world(n), tg: self.rot.to_world(t), bt: self.rot.to_world(b),
                    u: pl.dot(t) / tile_units, v: -pl.dot(b) / tile_units,
                })
            }
        }
    }

    /// From a point inside the object travelling along d: exit point and outward normal.
    fn exit(&self, p: V3, d: V3) -> (V3, V3) {
        match self.shape {
            Shape::Sphere => {
                let q = p - self.center;
                let t = -2.0 * q.dot(d);
                let e = p + d * t.max(0.0);
                (e, (e - self.center).norm())
            }
            Shape::Cube => {
                let ol = self.rot.to_local(p - self.center);
                let dl = self.rot.to_local(d);
                match slab(ol, dl, [CUBE_H; 3]) {
                    Some((_, tf, _, af)) => {
                        let e = ol + dl * tf;
                        let (_, _, n) = cube_face(af, e.get(af).signum());
                        (p + d * tf, self.rot.to_world(n))
                    }
                    None => (p, -d),
                }
            }
        }
    }

    fn occludes(&self, o: V3, d: V3) -> bool {
        match self.shape {
            Shape::Sphere => hit_sphere(o - self.center, d).is_some(),
            Shape::Cube => {
                let ol = self.rot.to_local(o - self.center);
                matches!(slab(ol, self.rot.to_local(d), [CUBE_H; 3]), Some((_, tf, _, _)) if tf > 1e-3)
            }
        }
    }

    fn hit_ruler(&self, o: V3, d: V3) -> Option<(f32, V3, bool)> {
        let r = self.ruler?;
        let c = V3((r.x0 + r.x1) * 0.5, (FLOOR_Y + r.top) * 0.5, (r.z0 + r.z1) * 0.5);
        let h = [(r.x1 - r.x0) * 0.5, (r.top - FLOOR_Y) * 0.5, (r.z1 - r.z0) * 0.5];
        let (tn, _, ax, _) = slab(o - c, d, h)?;
        if tn <= 1e-4 {
            return None;
        }
        let p = o + d * tn;
        Some((tn, p, ax == 1))
    }
}

// ------------------------------------------------------------------ shading

struct Scene<'a> {
    p: &'a Props,
    tex: Tex,
    rig: Rig,
    lay: Layout,
    emis: Rgb,
    tile_units: f32,
    shadow_samples: usize,
    floor: Floor,
    relief: f32, // parallax depth in tiles (0 = off)
}

impl<'a> Scene<'a> {
    fn sky(&self, d: V3) -> Rgb {
        let t = d.1.clamp(0.0, 1.0);
        lerp(self.rig.sky_hor, self.rig.sky_top, t.powf(0.7))
    }

    /// Fraction of a light reaching point p (soft shadows from its angular size).
    fn visibility(&self, p: V3, l: &Light) -> f32 {
        if self.shadow_samples <= 1 || l.radius < 0.02 {
            return if self.lay.occludes(p, l.dir) { 0.0 } else { 1.0 };
        }
        let a = if l.dir.1.abs() < 0.9 { V3(0.0, 1.0, 0.0) } else { V3(1.0, 0.0, 0.0) };
        let t = l.dir.cross(a).norm();
        let b = l.dir.cross(t);
        let r = l.radius.tan() * 0.7;
        let offs = [(0.0, 0.0), (1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0), (0.7, 0.7), (-0.7, -0.7), (0.7, -0.7)];
        let n = offs.len().min(self.shadow_samples * 2);
        let mut vis = 0.0;
        for &(x, y) in &offs[..n] {
            let d = (l.dir + t * (x * r) + b * (y * r)).norm();
            if !self.lay.occludes(p, d) {
                vis += 1.0;
            }
        }
        vis / n as f32
    }

    /// What a ray sees when it leaves the object (floor, ruler or sky). depth limits recursion.
    fn background(&self, o: V3, d: V3, blur: f32, depth: u32) -> Rgb {
        let ruler = self.lay.hit_ruler(o, d);
        let floor_t = if d.1 < -1e-5 { (FLOOR_Y - o.1) / d.1 } else { f32::MAX };
        if let Some((t, p, top)) = ruler {
            if t < floor_t {
                return self.shade_ruler(p, top, d);
            }
        }
        if floor_t < f32::MAX && floor_t > 0.0 {
            let p = o + d * floor_t;
            let c = self.shade_floor(p, d, depth);
            return lerp(c, self.sky(V3(0.0, 0.0, 1.0)), blur.clamp(0.0, 1.0) * 0.5);
        }
        self.sky(d)
    }

    fn direct_diffuse(&self, p: V3, n: V3) -> Rgb {
        let mut c = [0.0; 3];
        for l in &self.rig.lights {
            let nl = n.dot(l.dir);
            if nl > 0.0 {
                c = add(c, sc(l.color, l.intensity * nl * self.visibility(p + n * 1e-3, l)));
            }
        }
        c
    }

    fn shade_floor(&self, p: V3, d: V3, depth: u32) -> Rgb {
        let (a0, a1, rough, f0, mirror) = self.floor.props();
        let albedo = if self.floor == Floor::Checker {
            let k = 0.5;
            if (((p.0 / k).floor() + (p.2 / k).floor()) as i32) & 1 == 0 { a0 } else { a1 }
        } else {
            a0
        };
        let n = V3(0.0, 1.0, 0.0);
        let mut c = sc(add(self.direct_diffuse(p, n), sc(self.sky(V3(0.0, 1.0, 0.0)), 0.9)), albedo);
        // reflection of the scene in the floor
        let v = -d;
        let fr = if mirror { f0 } else { schlick(f0, v.1) };
        if fr > 0.01 && depth == 0 {
            let r = reflect(d, n);
            let refl = if rough < 0.5 {
                let mut seen = self.sky(r);
                if let Some(h) = self.lay.hit_object(p, r, self.tile_units) {
                    seen = self.shade(&h, r, 1);
                } else if let Some((_, rp, top)) = self.lay.hit_ruler(p + V3(0.0, 1e-3, 0.0), r) {
                    seen = self.shade_ruler(rp, top, r);
                }
                lerp(seen, self.sky(V3(0.0, 0.3, 1.0)), (rough * 2.0).min(1.0))
            } else {
                self.sky(r)
            };
            c = add(sc(c, 1.0 - fr), sc(refl, fr));
        }
        // highlights of the lights on the floor
        for l in &self.rig.lights {
            let h = (l.dir + v).norm();
            let ar = (rough + l.radius * 0.5).clamp(0.02, 1.0);
            let a2 = ar.powi(4);
            let dd = a2 / (PI * (h.1 * h.1 * (a2 - 1.0) + 1.0).powi(2));
            let s = dd * fr.max(0.02) * l.dir.1.max(0.0) / (4.0 * v.1.max(1e-3) * l.dir.1.max(1e-3));
            c = add(c, sc(l.color, s.min(50.0) * l.intensity * self.visibility(p, l) * 0.25));
        }
        // fade to the backdrop with distance
        let dist = (p.0 * p.0 + (p.2 - 0.5).powi(2)).sqrt();
        let fade = 1.0 - (-(dist * dist) / 90.0).exp();
        lerp(c, self.sky(V3(0.0, 0.05, 1.0)), fade)
    }

    fn shade_ruler(&self, p: V3, top: bool, d: V3) -> Rgb {
        let r = self.lay.ruler.unwrap();
        let n = if top { V3(0.0, 1.0, 0.0) } else { V3(0.0, 0.0, if d.2 < 0.0 { 1.0 } else { -1.0 }) };
        // tape-measure yellow reads on every floor; black ticks
        let body: Rgb = [0.78, 0.55, 0.06];
        let mut albedo = body;
        if top {
            // ticks along x, growing from the edge facing the object
            let mm = (p.0 - r.x0) / (r.x1 - r.x0) * r.len_mm;
            let w = r.z1 - r.z0;
            let across = (p.2 - r.z0) / w;
            let px_mm = r.len_mm / (r.x1 - r.x0) * 0.004; // ~line width
            let tick = |step: f32, len: f32| {
                let f = (mm / step).round() * step;
                (mm - f).abs() < px_mm.max(step * 0.03) && across < len
            };
            let inside = mm > -1e-3 && mm < r.len_mm + 1e-3;
            if inside && (tick(r.len_mm / 2.0, 0.62) || tick(r.minor_mm * 5.0, 0.45) || tick(r.minor_mm, 0.28)) {
                albedo = [0.03; 3];
            }
        }
        let c = mul(add(self.direct_diffuse(p, n), sc(self.sky(n), 0.8)), albedo);
        let v = -d;
        let mut spec = [0.0; 3];
        for l in &self.rig.lights {
            let h = (l.dir + v).norm();
            let a2 = (0.35f32 + l.radius * 0.5).powi(4);
            let nh = n.dot(h).max(0.0);
            let dd = a2 / (PI * (nh * nh * (a2 - 1.0) + 1.0).powi(2));
            spec = add(spec, sc(l.color, dd * 0.04 * l.intensity * 0.25 * n.dot(l.dir).max(0.0)));
        }
        add(c, spec)
    }

    fn shade(&self, hit: &Hit, view: V3, depth: u32) -> Rgb {
        let p = self.p;
        let ng = hit.n;
        let to_tan = |d: V3| V3(d.dot(hit.tg), d.dot(hit.bt), d.dot(ng));
        let (u, v, sink) = if self.relief > 0.0 { self.tex.parallax(hit.u, hit.v, to_tan(view), self.relief) } else { (hit.u, hit.v, 0.0) };
        let (base, nt, rough_t, ao) = self.tex.sample(u, v);
        let n = (hit.tg * nt.0 + hit.bt * nt.1 + ng * nt.2).norm();
        // the coat's normal: smooth over the relief (a thick coat) up to following it (a thin one)
        let cn = if p.coat_texture > 0.0 { (ng * (1.0 - p.coat_texture) + n * p.coat_texture).norm() } else { ng };
        // and its roughness: even, or rougher towards the peaks or the crevices
        let coat_rough = if p.coat_spread() != 0.0 { p.coat_rough_at(self.tex.peak(u, v)) } else { p.coat_roughness };
        let pos = hit.p;
        let vdir = -view;
        let nv = n.dot(vdir).max(1e-4);
        let rough = rough_t.clamp(0.03, 1.0);
        let metal = p.metalness;
        let f0d = ((p.ior - 1.0) / (p.ior + 1.0)).powi(2) * p.specular_weight;
        let f0 = lerp([f0d; 3], base, metal);

        // ---- direct lighting from every light in the rig
        let w = p.subsurface_weight * 0.6;
        let mut diff_l = [0.0; 3];
        let mut spec = [0.0; 3];
        let mut back = 0.0;
        let mut sheen_l = 0.0;
        let mut coat_l = 0.0;
        for l in &self.rig.lights {
            let ld = l.dir;
            let nl = n.dot(ld);
            let mut vis = self.visibility(pos + ng * 2e-3, l);
            if sink > 0.0 && vis > 0.0 {
                vis *= self.tex.relief_shadow(u, v, sink, to_tan(ld), self.relief);
            }
            let li = sc(l.color, l.intensity * vis);
            let wrap = ((nl + w) / (1.0 + w)).max(0.0);
            diff_l = add(diff_l, sc(li, wrap));
            if nl > 0.0 {
                let h = (ld + vdir).norm();
                let nh = n.dot(h).max(0.0);
                let ar = (rough + l.radius * 0.5).min(1.0); // area-light roughness widening
                let a2 = ar.powi(4);
                let dd = a2 / (PI * (nh * nh * (a2 - 1.0) + 1.0).powi(2));
                let k = (ar + 1.0).powi(2) / 8.0;
                let g = (nv / (nv * (1.0 - k) + k)) * (nl / (nl * (1.0 - k) + k));
                let fh = schlick(0.0, vdir.dot(h));
                let fs = add(f0, sc(sub1(f0), fh));
                spec = add(spec, mul(li, sc(fs, dd * g / (4.0 * nv * nl.max(1e-4)) * nl)));
                sheen_l += l.intensity * vis * (0.5 + 0.8 * nl);
                if p.coat_weight > 0.0 {
                    let cnl = cn.dot(ld).max(0.0);
                    let ch = cn.dot(h).max(0.0);
                    let ca2 = (coat_rough.clamp(0.02, 1.0) + l.radius * 0.5).min(1.0).powi(4);
                    let cd = ca2 / (PI * (ch * ch * (ca2 - 1.0) + 1.0).powi(2));
                    coat_l += cd * 0.04 * cnl * l.intensity * vis / (4.0 * cn.dot(vdir).max(1e-4) * cnl.max(1e-3));
                }
            }
            if p.subsurface_weight > 0.0 {
                back += l.intensity * vis.max(0.3)
                    * (vdir.dot(-ld).max(0.0).powf(3.0) * (1.0 - nv).powf(0.5) + (-nl).max(0.0) * 0.4);
            }
        }
        // ambient: sky from above, light bounced off the floor from below
        let floor_alb = self.floor.props().0;
        let bounce: f32 = self.rig.lights.iter().map(|l| l.intensity * l.dir.1.max(0.0)).sum::<f32>() * floor_alb * 0.5;
        let amb = lerp([bounce + self.rig.sky_hor[0] * 0.3; 3], self.sky(V3(0.0, 1.0, 0.0)), n.1 * 0.5 + 0.5);
        let amb = mul(amb, [1.0, 1.0, 1.0]);
        let mut diffuse = mul(base, add(diff_l, sc(amb, ao * 0.7)));
        if p.subsurface_weight > 0.0 {
            let tint = base.map(|c| c.sqrt());
            diffuse = add(diffuse, sc(tint, 0.5 * back * p.subsurface_weight * (p.subsurface_radius_mm / 4.0).min(1.5)));
        }

        // ---- environment reflection (floor, ruler, sky)
        let r = reflect(view, n);
        let fe = schlick(0.0, nv);
        let fenv = add(f0, sc(sub1(f0), fe * (1.0 - rough).powi(2)));
        let refl = if depth < 1 { self.background(pos + ng * 2e-3, r, rough, depth + 1) } else { self.sky(r) };
        let refl = lerp(refl, amb, (rough * 1.2).min(1.0) * 0.6);
        spec = add(spec, mul(fenv, sc(refl, 0.35 + 0.65 * ao)));

        // ---- transmission: refract through the object and look at what's behind
        let mut trans: Rgb = [0.0; 3];
        if p.transmission_weight > 0.0 {
            if let Some(d1) = refract(view, n, 1.0 / p.ior) {
                let (p2, n2) = self.lay.exit(pos - ng * 1e-3, d1);
                let len = (p2 - pos).len();
                let d2 = refract(d1, -n2, p.ior).unwrap_or_else(|| reflect(d1, -n2));
                let bg = if depth < 1 { self.background(p2 + n2 * 2e-3, d2, rough, depth + 1) } else { self.sky(d2) };
                trans = mul(bg, base.map(|c| c.max(1e-3).powf(len * 0.6)));
            }
        }

        // ---- sheen (fuzz): soft rim, tinted
        let sheen = if p.sheen_weight > 0.0 {
            let rim = (1.0 - nv).powf(2.0 + 4.0 * (1.0 - p.sheen_roughness));
            let tint = lerp([1.0; 3], base.map(|c| c.sqrt()), 0.5);
            sc(tint, p.sheen_weight * rim * (0.2 + 0.6 * sheen_l))
        } else {
            [0.0; 3]
        };

        let dielectric_f = schlick(f0d, nv);
        let body = lerp(sc(diffuse, 1.0 - dielectric_f), sc(trans, 1.0 - dielectric_f), p.transmission_weight);
        let mut c = add(add(sc(body, 1.0 - metal), spec), sheen);

        // ---- clear coat, on the smooth geometric normal or following the relief
        if p.coat_weight > 0.0 {
            let cnv = cn.dot(vdir).max(1e-4);
            let cf = schlick(0.04, cnv) * p.coat_weight;
            let cr = reflect(view, cn);
            let crefl = if depth < 1 { self.background(pos + ng * 2e-3, cr, coat_rough, depth + 1) } else { self.sky(cr) };
            c = add(sc(c, 1.0 - cf), add(sc(crefl, cf), [coat_l * p.coat_weight; 3]));
        }

        if p.emission_strength > 0.0 {
            let e = if p.emission_textured { mul(self.emis, base) } else { self.emis };
            c = add(c, e);
        }
        c
    }

    fn trace(&self, o: V3, d: V3) -> Rgb {
        let obj = self.lay.hit_object(o, d, self.tile_units);
        if let Some(h) = &obj {
            // ruler in front of the object?
            if let Some((rt, rp, top)) = self.lay.hit_ruler(o, d) {
                if rt < h.t {
                    return self.shade_ruler(rp, top, d);
                }
            }
            return self.shade(h, d, 0);
        }
        self.background(o, d, 0.0, 0)
    }
}

fn aces(x: f32) -> f32 {
    let (a, b, c, d, e) = (2.51, 0.03, 2.43, 0.59, 0.14);
    ((x * (a * x + b)) / (x * (c * x + d) + e)).clamp(0.0, 1.0)
}

/// Render RGBA8 pixels (size x size).
pub fn render(maps: &Maps, props: &Props, view: &View, spp: usize) -> Vec<u8> {
    let mut lay = layout(view);
    lay.ruler = None; // drawn flat over the image by the app (`ruler_overlay`), not in the scene
    let n = view.size;
    let tile_units = maps.tile_mm / lay.mm_per_unit;
    let spp_axis = if spp >= 4 { 2.0 } else { 1.0 };
    // texels per screen sample near the object's centre: (scene units per pixel) / (units per tile) * texels per tile
    let dist = (lay.center - lay.cam_pos).len();
    let units_per_px = 2.0 * lay.fov * dist / (n as f32 * spp_axis);
    let lod = (units_per_px / tile_units * maps.n as f32).max(1e-6).log2();
    let ec = props.emission_color.map(|c| srgb_to_lin(c as f32 / 255.0));
    let scene = Scene {
        p: props, tex: Tex { mips: build_mips(maps), lod }, rig: rig(view), lay,
        emis: sc(ec, props.emission_strength), tile_units, shadow_samples: if spp >= 4 { 4 } else { 1 }, floor: view.floor,
        relief: props.depth_mm / maps.tile_mm,
    };
    let mut px = vec![0u8; n * n * 4];
    px.par_chunks_mut(n * 4).enumerate().for_each(|(yy, row)| {
        const FULL: [(f32, f32); 4] = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)];
        const DRAFT: [(f32, f32); 1] = [(0.5, 0.5)];
        let samples: &[(f32, f32)] = if spp >= 4 { &FULL } else { &DRAFT };
        for xx in 0..n {
            let mut acc = [0f32; 3];
            for &(sx, sy) in samples {
                let u = (xx as f32 + sx) / n as f32 * 2.0 - 1.0;
                let v = 1.0 - (yy as f32 + sy) / n as f32 * 2.0;
                acc = add(acc, scene.trace(scene.lay.cam_pos, scene.lay.ray(u, v)));
            }
            for c in 0..3 {
                row[xx * 4 + c] = (lin_to_srgb(aces(acc[c] / samples.len() as f32 * view.exposure)) * 255.0 + 0.5) as u8;
            }
            row[xx * 4 + 3] = 255;
        }
    });
    px
}
