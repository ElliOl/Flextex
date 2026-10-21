//! Photo -> tileable PBR maps. Port of the original flextex.py, split into cached stages:
//!   Photo   (on load)          : linear image, focus/illumination grids, thumbnail
//!   StageA  (crop settings)    : delit, seamless shading field, grain period, light axis
//!   StageB  (surface settings) : height field (+ non-shading residual for colour)
//!   Maps    (look settings)    : normal, AO, roughness, base colour at a given resolution

use crate::dsp::{self, Field, C};
use anyhow::{Context, Result};
use image::{DynamicImage, ImageDecoder, ImageReader};
use rayon::prelude::*;
use std::f32::consts::PI;
use std::path::Path;

pub const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

#[inline]
pub fn srgb_to_lin(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}
#[inline]
pub fn lin_to_srgb(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

// ------------------------------------------------------------------ settings

/// Everything the user can tweak. Grouped by the stage that consumes it (for caching).
#[derive(Clone, PartialEq, Debug)]
pub struct Params {
    // crop / tiling (stage A)
    pub crop_x: usize,
    pub crop_y: usize,
    pub crop: usize,
    /// crop rotation about its centre, degrees (image coords, y down: positive = clockwise on screen)
    pub crop_angle: f32,
    pub overlap: f32,
    // surface (stage B)
    pub sfs_mix: f32,
    pub sfs_reg: f32,
    pub iso: f32,
    pub denoise: f32,
    pub light_override: Option<f32>, // azimuth, degrees (image coords, y down) the light comes FROM
    pub flip_height: bool,
    // multi-light capture (stage A): per-photo [azimuth from, elevation] override, default elevation
    pub shot_lights: Vec<Option<[f32; 2]>>,
    pub ps_elev: f32,
    // look (maps)
    pub tone_from_height: f32,
    pub photo_color_var: f32,
    pub rough_peak: f32,
    pub rough_crevice: f32,
    pub ao: f32,
    pub ao_in_color: bool, // darken the base colour by the AO map instead of exporting it (left white)
    pub color: Option<[u8; 3]>, // known average colour (sRGB) to match; None = from photo
    pub wb: [f32; 3], // white balance gains on the photo's colour (linear), from the white-point picker
    pub grade: crate::grade::Grade, // colour adjustments on the base colour map
    // repeat: small seamless tile, or one large non-repeating texture synthesized from the photo
    pub repeat: RepeatMode,
    pub proc_hist: f32, // procedural: how strongly to restore the photo's height distribution (0..1)
    pub proc_structure: crate::synth::Structure, // procedural: material structure added (set by the type)
    pub proc_tune: crate::synth::ProcTune, // procedural: strengths of that structure
    pub coverage_mm: f32,
    pub synth_seed: u32,
    pub synth_rotate: bool,
    pub synth_source: f32, // source area for synthesis, in multiples of the tile crop
    // scale
    pub scale_mode: ScaleMode,
    pub grain_mm: f32,
    pub crop_mm: f32,
}

/// How the texture is laid out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RepeatMode {
    /// small tile from the crop, edges blended to repeat seamlessly
    Tile,
    /// one large texture quilted from patches of the photo (no repeats inside it)
    Patches,
    /// generated from the photo's statistics (spectrum + height distribution); periodic, no seams at all
    Procedural,
}

impl Params {
    /// true when the texture is generated at `coverage_mm` instead of being the cropped tile
    pub fn synthesized(&self) -> bool {
        self.repeat != RepeatMode::Tile
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScaleMode {
    GrainSize,
    CropWidth,
}

impl Params {
    pub fn new() -> Self {
        Params {
            crop_x: 0, crop_y: 0, crop: 1280, crop_angle: 0.0, overlap: 0.18,
            sfs_mix: 0.8, sfs_reg: 0.25, iso: 0.5, denoise: 1.2, light_override: None, flip_height: false,
            shot_lights: vec![], ps_elev: 45.0,
            tone_from_height: 0.25, photo_color_var: 0.0, rough_peak: 0.52, rough_crevice: 0.72,
            ao: 0.6, ao_in_color: false, color: None, wb: [1.0; 3], grade: crate::grade::Grade::default(),
            repeat: RepeatMode::Tile, proc_hist: 1.0, proc_structure: crate::synth::Structure::Plain, proc_tune: Default::default(), coverage_mm: 300.0, synth_seed: 1, synth_rotate: true, synth_source: 2.0, scale_mode: ScaleMode::GrainSize, grain_mm: 1.3, crop_mm: 60.0,
        }
    }

    pub fn key_a(&self) -> (usize, usize, usize, u32, u64) {
        // light settings only matter for multi-light stacks, but folding them in is harmless
        let mut lk = (self.ps_elev.to_bits() as u64) ^ ((self.crop_angle.to_bits() as u64) << 32);
        for l in &self.shot_lights {
            let v = l.map(|[a, e]| ((a.to_bits() as u64) << 32) | e.to_bits() as u64).unwrap_or(u64::MAX);
            lk = lk.rotate_left(17) ^ v.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
        (self.crop_x, self.crop_y, self.crop, self.overlap.to_bits(), lk)
    }
    pub fn key_b(&self) -> [u32; 6] {
        [
            self.sfs_mix.to_bits(), self.sfs_reg.to_bits(), self.iso.to_bits(), self.denoise.to_bits(),
            self.light_override.map(|v| v.to_bits()).unwrap_or(u32::MAX), self.flip_height as u32,
        ]
    }
    pub fn overlap_px(&self) -> usize {
        ((self.crop as f32 * self.overlap) as usize).max(8)
    }
    pub fn full_crop(&self) -> usize {
        self.crop + self.overlap_px()
    }
}

// ------------------------------------------------------------------ photo

pub struct Photo {
    pub w: usize,
    pub h: usize,
    pub rgb: Vec<[f32; 3]>, // linear
    pub mean_rgb: [f32; 3],
    /// focus score per 32px block and mean illumination per block
    pub sharp_grid: Field,
    pub lum_grid: Field,
    pub thumb: image::RgbImage,
}

pub const GRID: usize = 32;

fn decode(path: &Path) -> Result<DynamicImage> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext == "heic" || ext == "heif" {
        return decode_heic(path);
    }
    let mut dec = ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    let orient = dec.orientation()?;
    let mut img = DynamicImage::from_decoder(dec)?;
    img.apply_orientation(orient);
    Ok(img)
}

#[cfg(target_os = "macos")]
fn decode_heic(path: &Path) -> Result<DynamicImage> {
    // macOS ships a HEIC decoder; convert through `sips` (keeps EXIF orientation in the JPEG).
    let tmp = std::env::temp_dir().join(format!("flextex_{}.jpg", std::process::id()));
    let st = std::process::Command::new("sips")
        .args(["-s", "format", "jpeg", "-s", "formatOptions", "best"])
        .arg(path).arg("--out").arg(&tmp)
        .output().context("running sips")?;
    anyhow::ensure!(st.status.success(), "sips could not convert the HEIC file");
    let img = decode(&tmp);
    let _ = std::fs::remove_file(&tmp);
    img
}

#[cfg(not(target_os = "macos"))]
fn decode_heic(_path: &Path) -> Result<DynamicImage> {
    anyhow::bail!("HEIC isn't supported on this platform yet. Export the photo as JPG or PNG (full quality) and open that.")
}

/// Decode to linear RGB (EXIF orientation applied).
pub fn load_linear(path: &Path) -> Result<(usize, usize, Vec<[f32; 3]>)> {
    let img = decode(path).with_context(|| format!("opening {}", path.display()))?.to_rgb32f();
    let (w, h) = (img.width() as usize, img.height() as usize);
    Ok((w, h, img.pixels().map(|p| [srgb_to_lin(p[0]), srgb_to_lin(p[1]), srgb_to_lin(p[2])]).collect()))
}

pub fn load_photo(path: &Path) -> Result<Photo> {
    let (w, h, rgb) = load_linear(path)?;
    Ok(photo_from_linear(w, h, rgb))
}

pub fn photo_from_linear(w: usize, h: usize, rgb: Vec<[f32; 3]>) -> Photo {
    let mut mean = [0f64; 3];
    for p in &rgb {
        for c in 0..3 {
            mean[c] += p[c] as f64;
        }
    }
    let n = rgb.len() as f64;
    let mean_rgb = [(mean[0] / n) as f32, (mean[1] / n) as f32, (mean[2] / n) as f32];

    let lum = Field::from_vec(w, h, rgb.par_iter().map(|p| (p[0] * LUMA[0] + p[1] * LUMA[1] + p[2] * LUMA[2]).max(1e-5)).collect());
    let low = dsp::blur_reflect(&lum, 40.0);
    let log = dsp::laplacian(&dsp::blur_reflect(&lum, 1.5));
    let sharp = log.zip(&low, |a, b| (a / b.max(1e-4)).powi(2));
    let sharp_grid = dsp::block_mean(&sharp, GRID);
    let lum_grid = dsp::block_mean(&low, GRID);

    let tmax = 1200usize;
    let thumb_scale = (tmax as f32 / w.max(h) as f32).min(1.0);
    let srgb8 = image::RgbImage::from_fn(w as u32, h as u32, |x, y| {
        let p = rgb[y as usize * w + x as usize];
        image::Rgb([(lin_to_srgb(p[0]) * 255.0) as u8, (lin_to_srgb(p[1]) * 255.0) as u8, (lin_to_srgb(p[2]) * 255.0) as u8])
    });
    let thumb = image::imageops::resize(
        &srgb8, (w as f32 * thumb_scale) as u32, (h as f32 * thumb_scale) as u32, image::imageops::FilterType::Triangle,
    );
    Photo { w, h, rgb, mean_rgb, sharp_grid, lum_grid, thumb }
}

/// Square window maximising focus, penalising uneven illumination. Returns top-left (x, y).
pub fn auto_crop(photo: &Photo, full: usize) -> (usize, usize) {
    let s = &photo.sharp_grid;
    let lo = &photo.lum_grid;
    let k = (full / GRID).max(1);
    if s.w < k || s.h < k {
        return (0, 0);
    }
    let mut best = (f32::MIN, 0, 0);
    for gy in 0..=(s.h - k) {
        for gx in 0..=(s.w - k) {
            let (mut sum, mut lmin, mut lmax) = (0f32, f32::MAX, 0f32);
            for y in gy..gy + k {
                for x in gx..gx + k {
                    sum += s.d[y * s.w + x];
                    let l = lo.d[y * lo.w + x];
                    lmin = lmin.min(l);
                    lmax = lmax.max(l);
                }
            }
            let score = sum * (lmin / lmax.max(1e-4)).clamp(0.0, 1.0).sqrt();
            if score > best.0 {
                best = (score, gx, gy);
            }
        }
    }
    let x = (best.1 * GRID).min(photo.w.saturating_sub(full));
    let y = (best.2 * GRID).min(photo.h.saturating_sub(full));
    (x, y)
}

/// +1/-1 along the light axis: which end the lamp is at, from where the photo is brightest.
fn light_side(photo: &Photo, phi: f32) -> (f32, f32) {
    let l = dsp::blur_reflect(&photo.lum_grid, 3.0);
    let (mut gx, mut gy) = (0f64, 0f64);
    for y in 1..l.h - 1 {
        for x in 1..l.w - 1 {
            gx += ((l.d[y * l.w + x + 1] - l.d[y * l.w + x - 1]) * 0.5) as f64;
            gy += ((l.d[(y + 1) * l.w + x] - l.d[(y - 1) * l.w + x]) * 0.5) as f64;
        }
    }
    let v = gx * phi.cos() as f64 + gy * phi.sin() as f64;
    let conf = v.abs() / (gx.hypot(gy) + 1e-12);
    (v.signum() as f32, conf as f32)
}

// ------------------------------------------------------------------ stage A

pub struct StageA {
    pub t: usize,
    /// zero-mean log shading/detail field, seamless, t x t
    pub g: Field,
    /// per-channel chroma ratio (rgb / luminance), lightly blurred, seamless
    pub chroma: [Field; 3],
    pub period: f32,
    pub phi: f32,       // light axis (radians, image coords)
    pub aniso: f32,
    pub side: f32,      // which end of the axis is lit (+1/-1, 0 = unknown)
    pub crop_px: usize, // source pixels incl. overlap
    /// multi-light capture: photometric-stereo solve for this crop (None = single photo)
    pub ps: Option<crate::photometric::Solve>,
    /// a woven / gridded texture: how far its lattice is turned from the crop's axes
    /// (degrees, -45..45, same sense as `crop_angle`) and how sure that is (0..1)
    pub grid: Option<(f32, f32)>,
}

/// Variance-preserving overlap blend: (t+ov)^2 zero-mean field -> t^2 periodic.
pub(crate) fn seamless(f: &Field, t: usize, ov: usize) -> Field {
    let w: Vec<f32> = (0..ov).map(|i| {
        let x = i as f32 / (ov - 1) as f32;
        x * x * (3.0 - 2.0 * x)
    }).collect();
    let blend = |a: f32, b: f32, wt: f32| (wt * a + (1.0 - wt) * b) / (wt * wt + (1.0 - wt) * (1.0 - wt)).sqrt();
    let n = f.w;
    // x axis
    let mut tmp = Field::new(t, n);
    tmp.d.par_chunks_mut(t).enumerate().for_each(|(y, row)| {
        for x in 0..t {
            let a = f.d[y * n + x];
            row[x] = if x < ov { blend(a, f.d[y * n + x + t], w[x]) } else { a };
        }
    });
    // y axis
    let mut out = Field::new(t, t);
    out.d.par_chunks_mut(t).enumerate().for_each(|(y, row)| {
        for x in 0..t {
            let a = tmp.d[y * t + x];
            row[x] = if y < ov { blend(a, tmp.d[(y + t) * t + x], w[y]) } else { a };
        }
    });
    out
}

pub(crate) fn grain_period(spec_pow: &[f32], n: usize) -> f32 {
    let nb = 120;
    let (lo, hi) = (0.005f32, 0.25f32);
    let mut sum = vec![0f64; nb];
    let mut cnt = vec![0u32; nb];
    for y in 0..n {
        let fy = dsp::freq(y, n);
        for x in 0..n {
            let r = dsp::freq(x, n).hypot(fy);
            if r >= lo && r < hi {
                let b = (((r - lo) / (hi - lo)) * nb as f32) as usize;
                sum[b.min(nb - 1)] += spec_pow[y * n + x] as f64;
                cnt[b.min(nb - 1)] += 1;
            }
        }
    }
    let mut best = (0f64, 0.05f32);
    for b in 0..nb {
        if cnt[b] == 0 {
            continue;
        }
        let c = lo + (b as f32 + 0.5) / nb as f32 * (hi - lo);
        let e = sum[b] / cnt[b] as f64 * (c as f64).powi(2);
        if e > best.0 {
            best = (e, c);
        }
    }
    1.0 / best.1
}

pub(crate) fn light_axis(spec_pow: &[f32], n: usize) -> (f32, f32) {
    let (mut zr, mut zi, mut tot) = (0f64, 0f64, 0f64);
    for y in 0..n {
        let fy = dsp::freq(y, n);
        for x in 0..n {
            let fx = dsp::freq(x, n);
            let r = fx.hypot(fy);
            if r > 0.01 && r < 0.2 {
                let p = spec_pow[y * n + x] as f64;
                let th = 2.0 * (fy.atan2(fx) as f64);
                zr += p * th.cos();
                zi += p * th.sin();
                tot += p;
            }
        }
    }
    ((0.5 * zi.atan2(zr)) as f32, ((zr.hypot(zi)) / tot.max(1e-30)) as f32)
}

/// Crop geometry for stage A: (tile t, overlap ov, full = t + ov, x0, y0). (x0, y0) is the
/// top-left of the square before it's turned by `crop_angle` about its centre; a turned square
/// is kept inside the photo.
pub fn crop_geom(w: usize, h: usize, p: &Params) -> (usize, usize, usize, usize, usize) {
    let a = p.crop_angle.to_radians();
    let k = a.cos().abs() + a.sin().abs(); // bounding box of the turned square, per unit side
    let short = w.min(h);
    let t = p.crop.min(short * 5 / 6).max(128);
    let ov = ((t as f32 * p.overlap) as usize).max(8);
    let full = (t + ov).min((short as f32 / k) as usize);
    let t = full - ov;
    if p.crop_angle == 0.0 {
        return (t, ov, full, p.crop_x.min(w - full), p.crop_y.min(h - full));
    }
    let (half, he) = (full as f32 / 2.0, full as f32 * k / 2.0);
    let cx = (p.crop_x as f32 + half).clamp(he, w as f32 - he);
    let cy = (p.crop_y as f32 + half).clamp(he, h as f32 - he);
    (t, ov, full, (cx - half).round().max(0.0) as usize, (cy - half).round().max(0.0) as usize)
}

/// The crop's pixels (linear rgb, full x full), turned by `crop_angle`: (t, ov, full, pixels).
pub fn crop_pixels(photo: &Photo, p: &Params) -> (usize, usize, usize, Vec<[f32; 3]>) {
    let (t, ov, full, x0, y0) = crop_geom(photo.w, photo.h, p);
    let mut src = vec![[0f32; 3]; full * full];
    if p.crop_angle == 0.0 {
        src.par_chunks_mut(full).enumerate().for_each(|(y, row)| {
            row.copy_from_slice(&photo.rgb[(y0 + y) * photo.w + x0..(y0 + y) * photo.w + x0 + full]);
        });
        return (t, ov, full, src);
    }
    let a = p.crop_angle.to_radians();
    let (c, s) = (a.cos(), a.sin());
    let half = full as f32 / 2.0;
    let (cx, cy) = (x0 as f32 + half, y0 as f32 + half);
    let (wmax, hmax) = (photo.w as f32 - 1.001, photo.h as f32 - 1.001);
    src.par_chunks_mut(full).enumerate().for_each(|(y, row)| {
        let v = y as f32 + 0.5 - half;
        for (x, out) in row.iter_mut().enumerate() {
            let u = x as f32 + 0.5 - half;
            // crop x runs along (cos, sin) in the photo, crop y along (-sin, cos); bilinear sample
            let px = (cx + c * u - s * v - 0.5).clamp(0.0, wmax);
            let py = (cy + s * u + c * v - 0.5).clamp(0.0, hmax);
            let (ix, iy) = (px as usize, py as usize);
            let (fx, fy) = (px - ix as f32, py - iy as f32);
            let at = |xx: usize, yy: usize| photo.rgb[yy * photo.w + xx];
            let (p00, p10, p01, p11) = (at(ix, iy), at(ix + 1, iy), at(ix, iy + 1), at(ix + 1, iy + 1));
            *out = [0, 1, 2].map(|k| (1.0 - fy) * ((1.0 - fx) * p00[k] + fx * p10[k]) + fy * ((1.0 - fx) * p01[k] + fx * p11[k]));
        }
    });
    (t, ov, full, src)
}

/// Per-channel chroma ratio (rgb / luminance) of a full x full crop, lightly blurred, made seamless (t x t).
pub(crate) fn chroma_fields(src: &[[f32; 3]], l: &Field, t: usize, ov: usize) -> [Field; 3] {
    let full = l.w;
    [0, 1, 2].map(|c| {
        let ch = Field::from_vec(full, full, src.iter().zip(&l.d).map(|(q, &lv)| q[c] / lv).collect());
        let ch = dsp::blur_reflect(&ch, 1.0);
        // remove large-scale colour cast from the lighting, keep local variation
        let low = dsp::blur_reflect(&ch, full as f32 / 10.0);
        let m = ch.mean();
        let mut det = ch.zip(&low, |a, b| a - b);
        det = seamless(&det, t, ov);
        det.map(|v| (m + v).max(0.0))
    })
}

pub fn stage_a(photo: &Photo, p: &Params) -> StageA {
    let (t, ov, full, src) = crop_pixels(photo, p);
    let l = Field::from_vec(full, full, src.iter().map(|q| (q[0] * LUMA[0] + q[1] * LUMA[1] + q[2] * LUMA[2]).max(1e-5)).collect());
    let illum = dsp::blur_reflect(&l, full as f32 / 10.0);
    let mut g = l.zip(&illum, |a, b| (a / b).ln());
    let gl = dsp::blur_reflect(&g, full as f32 / 10.0);
    g = g.zip(&gl, |a, b| a - b);
    let mut g = seamless(&g, t, ov);
    g.sub_mean();

    let chroma = chroma_fields(&src, &l, t, ov);

    let s = dsp::fft2(&dsp::blur_wrap(&g, 1.0));
    let pow: Vec<f32> = s.par_iter().map(|c| c.norm_sqr()).collect();
    let period = grain_period(&pow, t);
    let (phi, aniso) = light_axis(&pow, t);
    // phi is in the crop's frame; the photo's brightness gradient is in the photo's
    let (side, conf) = light_side(photo, phi + p.crop_angle.to_radians());
    let grid = crate::synth::grid_offset(&g);
    StageA { t, g, chroma, period, phi, aniso, side: if conf > 0.3 { side } else { 0.0 }, crop_px: full, ps: None, grid }
}

// ------------------------------------------------------------------ stage B

pub struct StageB {
    /// height, unit std, t x t
    pub h: Field,
    /// part of the photo's tone not explained by shading of `h` (true colour/tone variation)
    pub resid: Field,
    pub light_from_deg: f32,
    pub match_corr: f32,
    /// photometric stereo only: std of the integrated height in source pixels (absolute relief)
    pub h_std_px: Option<f32>,
}

pub(crate) fn skew(f: &Field) -> f32 {
    let m = f.mean() as f64;
    let (mut s2, mut s3) = (0f64, 0f64);
    for &v in &f.d {
        let d = v as f64 - m;
        s2 += d * d;
        s3 += d * d * d;
    }
    let n = f.d.len() as f64;
    ((s3 / n) / (s2 / n).powf(1.5).max(1e-24)) as f32
}

pub fn stage_b(a: &StageA, p: &Params) -> StageB {
    if let Some(ps) = &a.ps {
        return crate::photometric::stage_b(a, ps, p);
    }
    let n = a.t;
    // light: either detected axis + side, or user override (direction light comes FROM)
    let (phi, sign) = match p.light_override {
        Some(deg) => {
            // light from direction d  <=>  g = dh/dl with l = -d; the override is in photo coords
            let d = (deg - p.crop_angle).to_radians();
            (d + PI, 1.0)
        }
        None => (a.phi, if a.side != 0.0 { -a.side } else { 0.0 }),
    };
    let (cphi, sphi) = (phi.cos(), phi.sin());
    let mut g_spec = dsp::fft2(&a.g);
    let gs = g_spec.clone();
    dsp::apply_response(&mut g_spec, n, n, dsp::gauss_resp(p.denoise));
    let f0 = 1.0 / (a.period * 4.0);
    let band_lo2 = (0.5 * f0).powi(2);
    let reg = p.sfs_reg;
    let tp = 2.0 * PI;

    // shape from shading along l, high-passed
    let mut hs: Vec<C> = vec![C::new(0.0, 0.0); n * n];
    let mut hc: Vec<C> = vec![C::new(0.0, 0.0); n * n];
    let (s1, s2) = (p.denoise.max(0.6), a.period * 1.5);
    let k1 = dsp::gauss_resp(s1);
    let k2 = dsp::gauss_resp(s2);
    hs.par_chunks_mut(n).zip(hc.par_chunks_mut(n)).enumerate().for_each(|(y, (rs, rc))| {
        let fy = dsp::freq(y, n);
        for x in 0..n {
            let fx = dsp::freq(x, n);
            let r2 = fx * fx + fy * fy;
            let lw = cphi * fx + sphi * fy;
            let gv = g_spec[y * n + x];
            // G = 2*pi*i*(l.w) H  ->  H = G * conj(2*pi*i*lw) / ((2pi)^2 (lw^2 + reg r2))
            let den = tp * tp * (lw * lw + reg * r2) + 1e-12;
            let num = C::new(0.0, -tp * lw);
            let hp = 1.0 - (-(r2 / (f0 * f0))).exp();
            rs[x] = gv * num / den * hp;
            rc[x] = gs[y * n + x] * (k1(fx, fy) - k2(fx, fy));
        }
    });
    let in_band = |x: usize, y: usize| {
        let (fx, fy) = (dsp::freq(x, n), dsp::freq(y, n));
        let r2 = fx * fx + fy * fy;
        r2 > band_lo2 && r2 < 0.0625
    };
    let band_rms = |s: &[C]| {
        let (mut e, mut c) = (0f64, 0u64);
        for y in 0..n {
            for x in 0..n {
                if in_band(x, y) {
                    e += s[y * n + x].norm_sqr() as f64;
                    c += 1;
                }
            }
        }
        ((e / c.max(1) as f64).sqrt() as f32).max(1e-20)
    };
    let (ns, nc) = (band_rms(&hs), band_rms(&hc));
    hs.par_iter_mut().for_each(|v| *v /= ns);
    hc.par_iter_mut().for_each(|v| *v /= nc);

    let combine = |sg: f32| -> Vec<C> {
        let mut out = vec![C::new(0.0, 0.0); n * n];
        out.par_chunks_mut(n).enumerate().for_each(|(y, row)| {
            let fy = dsp::freq(y, n);
            for x in 0..n {
                let fx = dsp::freq(x, n);
                let r2 = fx * fx + fy * fy + 1e-12;
                let lw = cphi * fx + sphi * fy;
                let w = p.sfs_mix * lw * lw / r2;
                row[x] = hs[y * n + x] * (w * sg) + hc[y * n + x] * (1.0 - w);
            }
        });
        out
    };
    let sign = if sign != 0.0 {
        sign
    } else {
        // unknown side: embossed grain = plateaus with narrow grooves -> pick negative skew
        let a1 = skew(&dsp::ifft2_real(combine(1.0), n, n));
        let a2 = skew(&dsp::ifft2_real(combine(-1.0), n, n));
        if a1 <= a2 { 1.0 } else { -1.0 }
    };
    let mut hsp = combine(sign);

    // equalise angular power (leather/stone are isotropic; photo under-samples across the light)
    let nb = 36usize;
    let bin = |x: usize, y: usize| {
        let th = dsp::freq(y, n).atan2(dsp::freq(x, n)).rem_euclid(PI);
        ((th / PI * nb as f32) as usize).min(nb - 1)
    };
    let mut ang = vec![0f64; nb];
    let mut cnt = vec![0u64; nb];
    for y in 0..n {
        for x in 0..n {
            if in_band(x, y) {
                let b = bin(x, y);
                ang[b] += hsp[y * n + x].norm_sqr() as f64;
                cnt[b] += 1;
            }
        }
    }
    let ang: Vec<f32> = (0..nb).map(|b| (ang[b] / cnt[b].max(1) as f64) as f32).collect();
    let angf = dsp::Field::from_vec(nb, 1, ang.clone());
    let sm: Vec<f32> = (0..nb).map(|b| {
        // circular gaussian smoothing, sigma 1.5 bins
        let mut a = 0.0;
        let mut ws = 0.0;
        for k in -5i32..=5 {
            let w = (-(k * k) as f32 / (2.0 * 2.25)).exp();
            a += w * angf.d[((b as i32 + k).rem_euclid(nb as i32)) as usize];
            ws += w;
        }
        a / ws
    }).collect();
    let mean_a = sm.iter().sum::<f32>() / nb as f32;
    let gain: Vec<f32> = sm.iter().map(|&v| (mean_a / v.max(1e-20)).sqrt().clamp(0.5, 2.0).powf(p.iso)).collect();
    hsp.par_chunks_mut(n).enumerate().for_each(|(y, row)| {
        for x in 0..n {
            row[x] *= gain[bin(x, y)];
        }
    });
    let mut h = dsp::ifft2_real(hsp, n, n);
    h.sub_mean();
    h.normalize_std();
    if p.flip_height {
        h = h.map(|v| -v);
    }

    // shading model of the recovered surface under the photo's light, fitted to g
    let s = directional_derivative(&h, phi);
    let gs_dot: f64 = a.g.d.iter().zip(&s.d).map(|(&x, &y)| (x * y) as f64).sum();
    let ss: f64 = s.d.iter().map(|&y| (y * y) as f64).sum();
    let c = (gs_dot / ss.max(1e-20)) as f32;
    let resid = a.g.zip(&s, |gv, sv| gv - c * sv);
    let match_corr = (gs_dot / (ss.sqrt() * a.g.d.iter().map(|&x| (x * x) as f64).sum::<f64>().sqrt()).max(1e-20)).abs() as f32;

    // light comes from -l (if sign>0) in image coords
    let from = if sign > 0.0 { phi + PI } else { phi };
    StageB { h, resid, light_from_deg: (from.to_degrees() + p.crop_angle).rem_euclid(360.0), match_corr, h_std_px: None }
}

pub(crate) fn directional_derivative(h: &Field, phi: f32) -> Field {
    let (c, s) = (phi.cos(), phi.sin());
    let mut out = Field::new(h.w, h.h);
    out.d.par_chunks_mut(h.w).enumerate().for_each(|(y, row)| {
        let y = y as isize;
        for x in 0..h.w as isize {
            let dx = (h.at_wrap(x + 1, y) - h.at_wrap(x - 1, y)) * 0.5;
            let dy = (h.at_wrap(x, y + 1) - h.at_wrap(x, y - 1)) * 0.5;
            row[x as usize] = c * dx + s * dy;
        }
    });
    out
}

// ------------------------------------------------------------------ maps

pub struct Maps {
    pub n: usize,
    pub base: Vec<[f32; 3]>,   // linear
    pub normal: Vec<[f32; 3]>, // OpenGL (+Y up), unit
    pub rough: Vec<f32>,
    /// how much of a peak each pixel is (0 = crevice, 1 = peak), as the roughness balance weighs it;
    /// gives the coat its own balance without reprocessing
    pub peak: Vec<f32>,
    pub ao: Vec<f32>,
    pub height: Vec<f32>, // 0..1
    pub tile_mm: f32,
    pub base_color_lin: [f32; 3],
    pub rms_tilt_deg: f32,
    /// base colour luminance histogram before the colour adjustments (for the Levels UI)
    pub hist_in: Vec<f32>,
}

pub fn tile_mm(a: &StageA, p: &Params) -> f32 {
    match p.scale_mode {
        ScaleMode::GrainSize => a.t as f32 / a.period * p.grain_mm,
        ScaleMode::CropWidth => p.crop_mm * a.t as f32 / a.crop_px as f32,
    }
}

/// The intrinsic surface fields every map is derived from, at output resolution.
pub struct Fields {
    pub n: usize,
    pub h: Field,          // height, ~unit std
    pub resid: Field,      // tone variation not explained by shading
    pub chroma: [Field; 3],
    pub period: f32,       // grain period in output px
    pub px_scale: f32,     // output px per source px (scales blur widths)
    pub mm_per_px: f32,
}

/// Fields for the seamless tile, resampled to `res`.
pub fn tile_fields(a: &StageA, b: &StageB, p: &Params, res: usize) -> Fields {
    let scale = res as f32 / a.t as f32;
    Fields {
        n: res,
        h: dsp::fft_resize(&b.h, res),
        resid: dsp::fft_resize(&b.resid, res),
        chroma: [0, 1, 2].map(|c| dsp::fft_resize(&a.chroma[c], res)),
        period: a.period * scale,
        px_scale: scale,
        mm_per_px: tile_mm(a, p) / res as f32,
    }
}

pub fn make_maps(photo: &Photo, a: &StageA, b: &StageB, p: &Params, depth_mm: f32, res: usize) -> Maps {
    maps_from_fields(photo, &tile_fields(a, b, p, res), p, depth_mm)
}

/// Normal, AO, roughness, height and base colour from surface fields (tile or synthesized).
pub fn maps_from_fields(photo: &Photo, f: &Fields, p: &Params, depth_mm: f32) -> Maps {
    let res = f.n;
    let scale = f.px_scale;
    let (h, resid, chroma, period) = (&f.h, &f.resid, &f.chroma, f.period);

    // normals from physical relief: height spans 6 sigma = depth_mm over a tile of tile_mm
    let nn = res * res;
    let mut grad = vec![(0f32, 0f32); nn];
    grad.par_chunks_mut(res).enumerate().for_each(|(y, row)| {
        let y = y as isize;
        for x in 0..res as isize {
            row[x as usize] = (
                (h.at_wrap(x + 1, y) - h.at_wrap(x - 1, y)) * 0.5,
                (h.at_wrap(x, y + 1) - h.at_wrap(x, y - 1)) * 0.5,
            );
        }
    });
    let rms = (grad.iter().map(|g| (g.0 * g.0 + g.1 * g.1) as f64).sum::<f64>() / nn as f64).sqrt() as f32;
    let tile = f.mm_per_px * res as f32;
    let k = (depth_mm / 6.0) / f.mm_per_px;
    let rms_tilt_deg = (rms * k).atan().to_degrees();
    let normal: Vec<[f32; 3]> = grad.par_iter().map(|&(dx, dy)| {
        let (x, y, z) = (-dx * k, dy * k, 1.0);
        let l = (x * x + y * y + z * z).sqrt();
        [x / l, y / l, z / l]
    }).collect();

    // cavity AO
    let mut occ = vec![0f32; nn];
    for (s, wt) in [(period * 0.25, 0.5f32), (period * 0.6, 0.35), (period * 1.5, 0.15)] {
        let bl = dsp::blur_wrap(h, s);
        occ.par_iter_mut().zip(&bl.d).zip(&h.d).for_each(|((o, &b), &hv)| *o += wt * (b - hv).max(0.0));
    }
    let occ_f = Field::from_vec(res, res, occ);
    let os = occ_f.std() * 3.0 + 1e-9;
    let mut ao: Vec<f32> = occ_f.d.par_iter().map(|&o| (1.0 - p.ao * o / os).clamp(0.0, 1.0)).collect();
    let height: Vec<f32> = h.d.par_iter().map(|&v| (0.5 + v / 6.0).clamp(0.0, 1.0)).collect();

    // base colour
    let target = match p.color {
        Some(c) => [0, 1, 2].map(|i| srgb_to_lin(c[i] as f32 / 255.0)),
        // white balance is a per-channel gain, so on the chroma-normalised variation it only moves the average
        None => [0, 1, 2].map(|c| photo.mean_rgb[c] * p.wb[c]),
    };
    let cm = [0, 1, 2].map(|c| chroma[c].mean().max(1e-6));
    let rstd = resid.std().max(1e-6);
    // crevice darkening lives in the AO map and `tone_from_height`, not baked in twice; with
    // `ao_in_color` the AO goes into the colour and the map is left white
    let mut base: Vec<[f32; 3]> = (0..nn).into_par_iter().map(|i| {
        let hv = h.d[i].clamp(-3.0, 3.0);
        let tone = (p.tone_from_height * 0.5 * hv).exp()
            * (p.photo_color_var * resid.d[i].clamp(-4.0 * rstd, 4.0 * rstd)).exp()
            * if p.ao_in_color { ao[i] } else { 1.0 };
        [0, 1, 2].map(|c| {
            let chroma_var = 1.0 + p.photo_color_var * (chroma[c].d[i] / cm[c] - 1.0);
            target[c] * tone * chroma_var.max(0.0)
        })
    }).collect();
    lock_mean(&mut base, target);
    if p.ao_in_color {
        ao.fill(1.0);
    }

    // user colour adjustments (levels, HSL, colorize, blur...) on top of the recovered colour
    let hist_in = crate::grade::histogram(&base);
    crate::grade::apply(&p.grade, &mut base, res);
    // a known colour is a constraint: the adjustments shape the variation, the average stays on it
    if p.color.is_some() && !p.grade.bypass {
        lock_mean(&mut base, target);
    }

    let hn = Field::from_vec(res, res, height.clone());
    let peak_w = |v: f32| (v * 1.6 - 0.3).clamp(0.0, 1.0);
    let r0 = hn.map(|v| p.rough_crevice + (p.rough_peak - p.rough_crevice) * peak_w(v));
    let rough = dsp::blur_wrap(&r0, 0.8 * scale).d;
    let peak = dsp::blur_wrap(&hn.map(peak_w), 0.8 * scale).d;

    Maps { n: res, base, normal, rough, peak, ao, height, tile_mm: tile, base_color_lin: target, rms_tilt_deg, hist_in }
}

/// Scale each channel so the map's average is exactly `target`.
fn lock_mean(base: &mut [[f32; 3]], target: [f32; 3]) {
    let nn = base.len().max(1) as f64;
    for c in 0..3 {
        let m = base.iter().map(|v| v[c] as f64).sum::<f64>() / nn;
        let f = target[c] / (m as f32).max(1e-9);
        base.par_iter_mut().for_each(|v| v[c] = (v[c] * f).clamp(0.0, 1.0));
    }
}

/// White balance gains that make a photo colour (linear) neutral at the same luminance.
pub fn wb_gains(sample: [f32; 3]) -> [f32; 3] {
    let l = sample[0] * LUMA[0] + sample[1] * LUMA[1] + sample[2] * LUMA[2];
    sample.map(|v| (l / v.max(1e-5)).clamp(0.25, 4.0))
}
