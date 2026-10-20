//! Guess the material type from cheap image statistics (no ML), so the setup window can
//! pre-select it. Works on a downsampled square of the sharpest, most evenly lit part of the photo:
//!   - spectral orientation coherence of the fine detail (fibres, brushing) and of the coarse
//!     tone/colour (wood's growth-ring bands run along the fibres too),
//!   - colour: saturation, hue, and how much the colour itself varies with the texture,
//!   - spectral peaks (a woven lattice is periodic), highlight fraction (metal glints),
//!     and the shape of the tone distribution (stone flecks are heavy-tailed).
//! Raking light makes isotropic grains look directional in the shading, so direction is only
//! trusted when the colour field agrees.

use crate::dsp::{self, Field};
use crate::material::Kind;
use crate::pipeline::{self, Photo, LUMA};
use rayon::prelude::*;
use std::f32::consts::PI;

const D: usize = 512;

#[derive(Clone, Debug, Default)]
#[allow(dead_code)] // all of it is printed by `--detect`; only some of it drives the guess
pub struct Features {
    /// orientation coherence of the fine tone detail (0 = isotropic, 1 = all one direction)
    pub coh_fine: f32,
    /// same for the coarse tone (bands) and for the colour (red-blue opponent) variation
    pub coh_coarse: f32,
    pub coh_color: f32,
    /// angle between the fine and colour orientations (degrees, 0..90)
    pub agree_deg: f32,
    /// fibre direction (radians, image coords, y down): perpendicular to the dominant spectral axis
    pub fibre: f32,
    /// mean colour saturation (HSV, sRGB) and hue (degrees)
    pub sat: f32,
    pub hue: f32,
    /// colour variation relative to tone variation
    pub color_var: f32,
    /// coarse (bands) to fine tone energy
    pub coarse_ratio: f32,
    /// strongest smoothed spectral peak over its annulus median, and the strongest in a second
    /// direction (a woven lattice has both)
    pub peak: f32,
    pub peak2: f32,
    /// fraction of pixels far brighter than their surroundings (glints)
    pub glints: f32,
    /// excess kurtosis and skew of the fine tone detail
    pub kurt: f32,
    pub skew: f32,
    /// std of the fine log-tone detail (texture contrast)
    pub contrast: f32,
}

#[derive(Clone, Debug)]
pub struct Guess {
    pub kind: Kind,
    /// 0..1; the UI pre-selects above `SURE`, offers it above `MAYBE`, and stays quiet below
    pub confidence: f32,
    pub why: String,
    pub features: Features,
}

pub const SURE: f32 = 0.6;
pub const MAYBE: f32 = 0.35;

/// Linear RGB of a centred-on-the-best-focus square, box-downsampled to D x D.
fn sample(photo: &Photo) -> Vec<[f32; 3]> {
    let side = (photo.w.min(photo.h) * 3 / 5).max(D.min(photo.w.min(photo.h)));
    let (x0, y0) = pipeline::auto_crop(photo, side);
    let k = side as f32 / D as f32;
    (0..D * D).into_par_iter().map(|i| {
        let (x, y) = (i % D, i / D);
        let (sx0, sy0) = ((x as f32 * k) as usize, (y as f32 * k) as usize);
        let (sx1, sy1) = ((((x + 1) as f32 * k) as usize).max(sx0 + 1), (((y + 1) as f32 * k) as usize).max(sy0 + 1));
        let mut acc = [0f32; 3];
        let mut c = 0f32;
        for yy in sy0..sy1.min(photo.h - y0) {
            for xx in sx0..sx1.min(photo.w - x0) {
                let p = photo.rgb[(y0 + yy) * photo.w + x0 + xx];
                for j in 0..3 {
                    acc[j] += p[j];
                }
                c += 1.0;
            }
        }
        acc.map(|v| v / c.max(1.0))
    }).collect()
}

/// Power spectrum of a Hann-windowed, mean-removed field.
fn power(f: &Field) -> Vec<f32> {
    let n = f.w;
    let m = f.mean();
    let w: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * (i as f32 + 0.5) / n as f32).cos()).collect();
    let g = Field::from_vec(n, n, (0..n * n).map(|i| (f.d[i] - m) * w[i % n] * w[i / n]).collect());
    dsp::fft2(&g).par_iter().map(|c| c.norm_sqr()).collect()
}

/// Orientation coherence and dominant spectral angle within a radial band (cycles/px).
pub fn orientation(pow: &[f32], n: usize, lo: f32, hi: f32) -> (f32, f32) {
    let (mut zr, mut zi, mut tot) = (0f64, 0f64, 0f64);
    for y in 0..n {
        let fy = dsp::freq(y, n);
        for x in 0..n {
            let fx = dsp::freq(x, n);
            let r = fx.hypot(fy);
            if r > lo && r < hi {
                let p = pow[y * n + x] as f64;
                let th = 2.0 * fy.atan2(fx) as f64;
                zr += p * th.cos();
                zi += p * th.sin();
                tot += p;
            }
        }
    }
    (((zr.hypot(zi)) / tot.max(1e-30)) as f32, (0.5 * zi.atan2(zr)) as f32)
}

fn band_energy(pow: &[f32], n: usize, lo: f32, hi: f32) -> f64 {
    let mut e = 0f64;
    for y in 0..n {
        let fy = dsp::freq(y, n);
        for x in 0..n {
            let r = dsp::freq(x, n).hypot(fy);
            if r >= lo && r < hi {
                e += pow[y * n + x] as f64;
            }
        }
    }
    e
}

/// Spectral peaks of the 3x3-smoothed spectrum over the median of their annulus: the strongest,
/// and the strongest whose direction differs from it by more than 25 degrees. Wood fibres and
/// ruler ticks repeat along one axis only; a woven lattice repeats along two.
fn peakiness(pow: &[f32], n: usize) -> (f32, f32) {
    let at = |x: isize, y: isize| pow[(y.rem_euclid(n as isize) as usize) * n + x.rem_euclid(n as isize) as usize];
    let sm: Vec<f32> = (0..n * n).into_par_iter().map(|i| {
        let (x, y) = ((i % n) as isize, (i / n) as isize);
        let mut s = 0.0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                s += at(x + dx, y + dy);
            }
        }
        s / 9.0
    }).collect();
    let nb = 64usize;
    let (lo, hi) = (0.02f32, 0.4f32);
    let mut rings: Vec<Vec<f32>> = vec![vec![]; nb];
    let bin = |x: usize, y: usize| {
        let r = dsp::freq(x, n).hypot(dsp::freq(y, n));
        if r < lo || r >= hi { None } else { Some((((r - lo) / (hi - lo)) * nb as f32) as usize) }
    };
    for y in 0..n {
        for x in 0..n {
            if let Some(b) = bin(x, y) {
                rings[b].push(sm[y * n + x]);
            }
        }
    }
    let med: Vec<f32> = rings.iter_mut().map(|r| {
        if r.is_empty() {
            return 1.0;
        }
        let k = r.len() / 2;
        *r.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1
    }).collect();
    // (ratio, direction mod 180 degrees) of every bin
    let mut cand: Vec<(f32, f32)> = vec![];
    for y in 0..n {
        for x in 0..n {
            if let Some(b) = bin(x, y) {
                let r = sm[y * n + x] / med[b].max(1e-30);
                if r > 4.0 {
                    cand.push((r, dsp::freq(y, n).atan2(dsp::freq(x, n)).to_degrees().rem_euclid(180.0)));
                }
            }
        }
    }
    let Some(&(p1, a1)) = cand.iter().max_by(|a, b| a.0.total_cmp(&b.0)) else { return (1.0, 1.0) };
    let p2 = cand.iter().filter(|c| {
        let d = (c.1 - a1).abs();
        d.min(180.0 - d) > 25.0
    }).map(|c| c.0).fold(1.0f32, f32::max);
    (p1, p2)
}

pub fn features(photo: &Photo) -> Features {
    let rgb = sample(photo);
    let n = D;
    let lum = Field::from_vec(n, n, rgb.iter().map(|p| (p[0] * LUMA[0] + p[1] * LUMA[1] + p[2] * LUMA[2]).max(1e-5).ln()).collect());
    // remove the lighting falloff, keep bands (coarse) and grain (fine)
    let flat = { let lo = dsp::blur_reflect(&lum, n as f32 / 6.0); lum.zip(&lo, |a, b| a - b) };
    let fine = { let lo = dsp::blur_reflect(&flat, 3.0); flat.zip(&lo, |a, b| a - b) };
    // red-blue opponent: wood/stone colour variation; lighting barely changes it
    let opp = Field::from_vec(n, n, rgb.iter().map(|p| (p[0].max(1e-5) / p[2].max(1e-5)).ln()).collect());
    let opp = { let lo = dsp::blur_reflect(&opp, n as f32 / 6.0); opp.zip(&lo, |a, b| a - b) };

    let pf = power(&fine);
    let pt = power(&flat);
    let po = power(&opp);
    let (coh_fine, ang_fine) = orientation(&pf, n, 0.03, 0.3);
    let (coh_coarse, _) = orientation(&pt, n, 0.004, 0.04);
    let (coh_color, ang_color) = orientation(&po, n, 0.004, 0.2);
    let mut agree = (ang_fine - ang_color).abs().to_degrees() % 180.0;
    if agree > 90.0 {
        agree = 180.0 - agree;
    }
    // fibres run perpendicular to the dominant spectral axis; colour decides when it is directional
    let ang = if coh_color > coh_fine { ang_color } else { ang_fine };
    let fibre = ang + PI / 2.0;

    let coarse_ratio = (band_energy(&pt, n, 0.004, 0.03) / band_energy(&pt, n, 0.03, 0.3).max(1e-30)) as f32;
    let color_var = flat_std(&opp) / flat_std(&flat).max(1e-6);
    let (peak, peak2) = peakiness(&pf, n);

    // colour of the sample (sRGB HSV)
    let mut mean = [0f64; 3];
    for p in &rgb {
        for c in 0..3 {
            mean[c] += p[c] as f64;
        }
    }
    let s = mean.map(|v| pipeline::lin_to_srgb((v / rgb.len() as f64) as f32));
    let (mx, mn) = (s[0].max(s[1]).max(s[2]), s[0].min(s[1]).min(s[2]));
    let sat = if mx > 1e-4 { (mx - mn) / mx } else { 0.0 };
    let hue = if mx - mn < 1e-5 {
        0.0
    } else if mx == s[0] {
        60.0 * ((s[1] - s[2]) / (mx - mn)).rem_euclid(6.0)
    } else if mx == s[1] {
        60.0 * ((s[2] - s[0]) / (mx - mn) + 2.0)
    } else {
        60.0 * ((s[0] - s[1]) / (mx - mn) + 4.0)
    };

    let contrast = flat_std(&fine);
    let glints = fine.d.iter().filter(|&&v| v > 1.0f32.max(5.0 * contrast).min(1.5)).count() as f32 / fine.d.len() as f32;
    let (m2, m3, m4) = {
        let m = fine.mean() as f64;
        let (mut a, mut b, mut c) = (0f64, 0f64, 0f64);
        for &v in &fine.d {
            let d = v as f64 - m;
            a += d * d;
            b += d * d * d;
            c += d * d * d * d;
        }
        let k = fine.d.len() as f64;
        (a / k, b / k, c / k)
    };
    Features {
        coh_fine, coh_coarse, coh_color, agree_deg: agree, fibre, sat, hue, color_var, coarse_ratio, peak, peak2, glints,
        kurt: (m4 / (m2 * m2).max(1e-30) - 3.0) as f32, skew: (m3 / m2.powf(1.5).max(1e-30)) as f32, contrast,
    }
}

fn flat_std(f: &Field) -> f32 {
    // ignore a border where the reflect-blur is less reliable
    let n = f.w;
    let b = n / 16;
    let mut v = Vec::with_capacity(n * n);
    for y in b..n - b {
        for x in b..n - b {
            v.push(f.d[y * n + x]);
        }
    }
    Field::from_vec(v.len(), 1, v).std()
}

/// Score the kinds the statistics can tell apart; anything else stays a manual choice.
pub fn guess(photo: &Photo) -> Guess {
    let f = features(photo);
    classify(f)
}

pub fn classify(f: Features) -> Guess {
    let ramp = |v: f32, lo: f32, hi: f32| ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
    // direction from the colour counts only when the colour really varies; the shading alone can
    // be directional just from raking light
    let dir_color = ramp(f.coh_color, 0.3, 0.6) * ramp(f.color_var, 0.15, 0.3);
    let dir_fine = ramp(f.coh_fine, 0.5, 0.8);
    let iso = (1.0 - dir_color) * (1.0 - 0.5 * dir_fine);
    let warm = ramp(f.sat, 0.12, 0.3) * if (15.0..=55.0).contains(&f.hue) { 1.0 } else { 0.3 };
    let lattice = ramp(f.peak2, 10.0, 30.0);
    let grey = 1.0 - ramp(f.sat, 0.05, 0.15);
    let flecks = ramp(f.kurt, 1.5, 5.0);
    let mut scores: Vec<(Kind, f32, String)> = vec![
        (Kind::Wood, dir_color * (0.5 + 0.5 * dir_fine) * (0.6 + 0.4 * warm) * (1.0 - lattice),
         format!("one grain direction (coherence {:.2}) that the colour follows", f.coh_color)),
        (Kind::Fabric, lattice * (1.0 - 0.5 * dir_color),
         format!("a woven lattice (repeats in two directions, peak {:.0} x)", f.peak2)),
        (Kind::Metal, grey * ramp(f.glints, 0.002, 0.02) * (1.0 - lattice),
         format!("no colour and bright glints ({:.1}% of pixels)", f.glints * 100.0)),
        (Kind::Stone, iso * flecks * (1.0 - lattice),
         format!("isotropic flecks (heavy-tailed tone, kurtosis {:.1})", f.kurt)),
        // moulded plastic stipple has a flat (negative-kurtosis) tone distribution; pebbled leather doesn't
        (Kind::Leather, iso * (1.0 - lattice) * (1.0 - ramp(f.color_var, 0.15, 0.4)) * (1.0 - flecks)
            * (1.0 - 0.6 * ramp(-f.kurt, 0.3, 1.0)),
         "an isotropic pebbled grain with even colour".into()),
    ];
    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (kind, best, why) = scores[0].clone();
    let second = scores[1].1;
    // confidence: how strong the winner is, and how clearly it beats the runner-up
    let confidence = (best * (0.4 + 0.6 * ramp(best - second, 0.0, 0.4))).clamp(0.0, 1.0);
    Guess { kind, confidence, why, features: f }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_leather_is_leather() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../packaging/sample_sage_leather.jpg");
        let ph = pipeline::load_photo(&path).expect("sample photo");
        let g = guess(&ph);
        assert_eq!(g.kind, Kind::Leather, "{g:?}");
        assert!(g.confidence >= SURE, "{g:?}");
    }

    #[test]
    fn woven_lattice_is_fabric() {
        // plain weave: alternating warp / weft yarn bulges, with yarn noise and a light gradient
        let (n, per) = (1024usize, 26usize);
        let rgb = (0..n * n).map(|i| {
            let (x, y) = (i % n, i / n);
            let (cx, cy) = ((x % per) as f32 / per as f32, (y % per) as f32 / per as f32);
            let v = if (x / per + y / per) % 2 == 0 { (PI * cx).sin() } else { (PI * cy).sin() };
            let noise = ((i as u64).wrapping_mul(2654435761) % 1000) as f32 / 1000.0 - 0.5;
            let t = (0.15 + 0.25 * v * v + 0.02 * noise) * (0.8 + 0.3 * x as f32 / n as f32);
            [t * 1.3, t * 0.8, t * 0.7]
        }).collect();
        let g = guess(&pipeline::photo_from_linear(n, n, rgb));
        assert_eq!(g.kind, Kind::Fabric, "{g:?}");
    }
}
