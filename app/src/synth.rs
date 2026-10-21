//! Large non-repeating textures: image quilting (Efros & Freeman 2001) on the recovered surface
//! fields (height, tone residual, chroma), so every map derived from them stays consistent.
//!
//! Patches are cut from a larger source area of the photo, optionally rotated/mirrored (for
//! isotropic materials), matched on their overlaps, and pasted along minimum-error seams with a
//! short feather. A final wrap-around seam on both axes makes the big texture seamless at its own
//! size, so it still tiles cleanly if an object is larger than the coverage.

use crate::dsp::{self, Field};
use crate::pipeline::{Fields, Params, Photo, StageA, StageB, LUMA};
use rayon::prelude::*;

#[derive(Clone, PartialEq, Debug)]
pub struct SynthParams {
    pub coverage_mm: f32,
    pub seed: u32,
    pub rotate: bool,
    /// procedural only: material structure on top of the statistics
    pub structure: Structure,
    pub tune: ProcTune,
}

/// Strengths of the procedural structures (the defaults are the tuned look).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ProcTune {
    /// wood: how much the fibre grooves take over the height and tone (0 = none)
    pub grain_lines: f32,
    /// wood: growth-ring band strength (multiplier on the photo's own banding)
    pub rings: f32,
    /// wood: how far the rings meander (multiplier; 0 = straight)
    pub waviness: f32,
    /// leather: how much the pebbled cells take over the height (0 = none)
    pub cells: f32,
    /// weave: strength of the regular repeat (multiplier on the photo's lattice)
    pub weave: f32,
    /// weave: blotchy variation across several threads (multiplier; 0 = even)
    pub mottling: f32,
    /// stone / terrazzo: how many chips (widens the tone's heavier tail; 1 = as in the photo)
    pub flecks: f32,
}

impl Default for ProcTune {
    fn default() -> Self {
        ProcTune { grain_lines: 0.7, rings: 1.0, waviness: 1.0, cells: 0.5, weave: 1.0, mottling: 1.0, flecks: 1.0 }
    }
}

impl ProcTune {
    pub fn key(&self) -> [u32; 7] {
        [self.grain_lines.to_bits(), self.rings.to_bits(), self.waviness.to_bits(), self.cells.to_bits(),
         self.weave.to_bits(), self.mottling.to_bits(), self.flecks.to_bits()]
    }
}

const NCH: usize = 5; // h, resid, chroma r, g, b
const CANDIDATES: usize = 256;
const FEATHER: f32 = 2.0;
const PATCH_PERIODS: f32 = 10.0; // patch edge, in grain periods

/// Params for the source area: `synth_source` times the tile crop, centred on it.
pub fn source_params(p: &Params, w: usize, h: usize) -> Params {
    let mut q = p.clone();
    let short = w.min(h);
    let cur_full = p.full_crop().min(short);
    let crop = ((p.crop as f32 * p.synth_source) as usize).min(short * 5 / 6).max(p.crop);
    q.crop = crop;
    let full = q.full_crop().min(short);
    let (cx, cy) = (p.crop_x + cur_full / 2, p.crop_y + cur_full / 2);
    q.crop_x = cx.saturating_sub(full / 2).min(w - full);
    q.crop_y = cy.saturating_sub(full / 2).min(h - full);
    q
}

#[inline]
fn splitmix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

struct Source {
    m: usize,
    ch: Vec<Vec<f32>>, // NCH channels, m x m, periodic
    w: [f32; NCH],     // matching weights (1 / variance, scaled by importance)
    variants: u32,
}

impl Source {
    /// Sample channel c at patch-local (u, v) for a candidate anchored at (sx, sy) with a variant
    /// (bit 2 = mirror, bits 0-1 = quarter turns; only 0 and 2 are used). The source is periodic,
    /// so anchors can be anywhere.
    #[inline]
    fn at(&self, c: usize, sx: usize, sy: usize, var: u32, u: isize, v: isize) -> f32 {
        let (mut a, mut b) = (u, v);
        if var & 4 != 0 {
            a = -a;
        }
        for _ in 0..(var & 3) {
            let t = a;
            a = -b;
            b = t;
        }
        let m = self.m as isize;
        let x = (sx as isize + a).rem_euclid(m) as usize;
        let y = (sy as isize + b).rem_euclid(m) as usize;
        self.ch[c][y * self.m + x]
    }
}

#[derive(Clone, Copy)]
struct Cand {
    sx: usize,
    sy: usize,
    var: u32,
}

/// Synthesize `res` x `res` surface fields covering `sp.coverage_mm`.
/// `mm_per_src_px` is the real size of one source pixel (from the user's scale setting).
pub fn synthesize(a: &StageA, b: &StageB, mm_per_src_px: f32, sp: &SynthParams, res: usize) -> Fields {
    let mm_per_px = sp.coverage_mm / res as f32;
    let f = mm_per_src_px / mm_per_px; // output px per source px
    let m = ((a.t as f32 * f).round() as usize).max(32);
    let src_fields = [&b.h, &b.resid, &a.chroma[0], &a.chroma[1], &a.chroma[2]];
    let importance = [1.0f32, 0.5, 0.3, 0.3, 0.3];
    let mut ch = Vec::with_capacity(NCH);
    let mut w = [0f32; NCH];
    for (i, fl) in src_fields.iter().enumerate() {
        let r = dsp::fft_resize(fl, m);
        let s = r.std().max(1e-6);
        w[i] = importance[i] / (s * s);
        ch.push(r.d);
    }
    // Only 180-degree turns: the single-photo height keeps a faint streak along the original
    // light axis, and 90-degree turns or mirrors would point it differently patch to patch.
    let src = Source { m, ch, w, variants: if sp.rotate { 2 } else { 1 } };

    let period = a.period * f;
    let bsz = ((period * PATCH_PERIODS).round() as usize).clamp(48, 512).min(m / 2).max(16);
    let ov = (bsz / 6).max(6);
    let step = bsz - ov;
    let n = res;
    let nx = n.div_ceil(step);
    let c = nx * step + ov; // canvas size (>= n + ov)
    let mut canvas: Vec<Vec<f32>> = vec![vec![0f32; c * c]; NCH];

    let seed = sp.seed as u64;
    for iy in 0..nx {
        for ix in 0..nx {
            let (x0, y0) = (ix * step, iy * step);
            let pid = (iy * nx + ix) as u64;
            let left = ix > 0;
            let top = iy > 0;
            let rand_cand = |k: u64| {
                let r = splitmix(seed ^ splitmix(pid.wrapping_mul(0x1000193) ^ k));
                Cand {
                    sx: (r % m as u64) as usize,
                    sy: ((r >> 21) % m as u64) as usize,
                    var: ((r >> 42) % src.variants as u64) as u32 * 2, // 0 = as is, 2 = turned 180 degrees
                }
            };
            let chosen = if !left && !top {
                rand_cand(0)
            } else {
                // overlap error for a candidate (every 2nd pixel)
                let err = |cd: &Cand| -> f32 {
                    let mut e = 0f32;
                    let mut acc = |u: usize, v: usize| {
                        let ci = (y0 + v) * c + (x0 + u);
                        for k in 0..NCH {
                            let d = src.at(k, cd.sx, cd.sy, cd.var, u as isize, v as isize) - canvas[k][ci];
                            e += src.w[k] * d * d;
                        }
                    };
                    if left {
                        for v in (0..bsz).step_by(2) {
                            for u in (0..ov).step_by(2) {
                                acc(u, v);
                            }
                        }
                    }
                    if top {
                        for v in (0..ov).step_by(2) {
                            for u in (if left { ov } else { 0 }..bsz).step_by(2) {
                                acc(u, v);
                            }
                        }
                    }
                    e
                };
                let scored: Vec<(f32, Cand)> = (0..CANDIDATES as u64).into_par_iter().map(|k| {
                    let cd = rand_cand(k + 1);
                    (err(&cd), cd)
                }).collect();
                let best = scored.iter().map(|s| s.0).fold(f32::MAX, f32::min);
                let good: Vec<&(f32, Cand)> = scored.iter().filter(|s| s.0 <= best * 1.1 + 1e-9).collect();
                good[(splitmix(seed ^ pid ^ 0xABCD) % good.len() as u64) as usize].1
            };

            // minimum-error seams through the overlaps -> alpha mask for the new patch
            let mut mask = vec![1f32; bsz * bsz];
            let ediff = |u: usize, v: usize| -> f32 {
                let ci = (y0 + v) * c + (x0 + u);
                (0..NCH).map(|k| {
                    let d = src.at(k, chosen.sx, chosen.sy, chosen.var, u as isize, v as isize) - canvas[k][ci];
                    src.w[k] * d * d
                }).sum()
            };
            if left {
                let seam = min_cut((0..bsz).map(|v| (0..ov).map(|u| ediff(u, v)).collect()).collect());
                for v in 0..bsz {
                    for u in 0..seam[v] {
                        mask[v * bsz + u] = 0.0;
                    }
                }
            }
            if top {
                // transpose: rows of the cut = columns u
                let seam = min_cut((0..bsz).map(|u| (0..ov).map(|v| ediff(u, v)).collect()).collect());
                for u in 0..bsz {
                    for v in 0..seam[u] {
                        mask[v * bsz + u] = 0.0;
                    }
                }
            }
            let alpha = if left || top { feather(&mask, bsz) } else { mask };
            // paste
            let rows: Vec<(usize, Vec<[f32; NCH]>)> = (0..bsz).into_par_iter().map(|v| {
                (v, (0..bsz).map(|u| {
                    let mut px = [0f32; NCH];
                    for k in 0..NCH {
                        px[k] = src.at(k, chosen.sx, chosen.sy, chosen.var, u as isize, v as isize);
                    }
                    px
                }).collect())
            }).collect();
            for (v, row) in rows {
                for (u, px) in row.into_iter().enumerate() {
                    let ci = (y0 + v) * c + (x0 + u);
                    let al = alpha[v * bsz + u];
                    for k in 0..NCH {
                        canvas[k][ci] = al * px[k] + (1.0 - al) * canvas[k][ci];
                    }
                }
            }
        }
    }

    // wrap seams: fold the extra strip [n, n+ov) onto [0, ov) along minimum-error cuts, x then y
    let wrapped_x = wrap_axis(&canvas, c, c, n, ov, &src.w, true);
    let out = wrap_axis(&wrapped_x, n, c, n, ov, &src.w, false);

    let mut it = out.into_iter();
    let mut take = || Field::from_vec(n, n, it.next().unwrap());
    let mut h = take();
    let resid = take();
    let chroma = [take(), take(), take()];
    h.sub_mean();
    h.normalize_std();
    Fields { n, h, resid, chroma, period, px_scale: f, mm_per_px }
}

/// Dynamic-programming vertical cut through an error band: `e[row][col]`, returns for each row
/// the first column that belongs to the new patch (columns before it keep the old content).
fn min_cut(e: Vec<Vec<f32>>) -> Vec<usize> {
    let rows = e.len();
    let cols = e[0].len();
    let mut acc = e.clone();
    for r in 1..rows {
        for col in 0..cols {
            let mut best = acc[r - 1][col];
            if col > 0 {
                best = best.min(acc[r - 1][col - 1]);
            }
            if col + 1 < cols {
                best = best.min(acc[r - 1][col + 1]);
            }
            acc[r][col] += best;
        }
    }
    let mut seam = vec![0usize; rows];
    let mut col = (0..cols).min_by(|&a, &b| acc[rows - 1][a].total_cmp(&acc[rows - 1][b])).unwrap();
    for r in (0..rows).rev() {
        seam[r] = col;
        if r > 0 {
            let lo = col.saturating_sub(1);
            let hi = (col + 1).min(cols - 1);
            col = (lo..=hi).min_by(|&a, &b| acc[r - 1][a].total_cmp(&acc[r - 1][b])).unwrap();
        }
    }
    seam
}

/// Soften a 0/1 seam mask by a few pixels (separable box blur, clamped edges).
fn feather(mask: &[f32], n: usize) -> Vec<f32> {
    let r = FEATHER as isize;
    let pass = |src: &[f32], horiz: bool| -> Vec<f32> {
        let mut out = vec![0f32; n * n];
        for y in 0..n {
            for x in 0..n {
                let mut s = 0.0;
                for k in -r..=r {
                    let (xx, yy) = if horiz {
                        ((x as isize + k).clamp(0, n as isize - 1) as usize, y)
                    } else {
                        (x, (y as isize + k).clamp(0, n as isize - 1) as usize)
                    };
                    s += src[yy * n + xx];
                }
                out[y * n + x] = s / (2 * r + 1) as f32;
            }
        }
        out
    };
    let a = pass(mask, true);
    pass(&a, false)
}

/// Make one axis periodic: the band [n, n+ov) is the natural continuation past the right (or
/// bottom) edge; cut it into [0, ov) along the least-visible path, then crop that axis to n.
/// Input is `w` wide and `h` tall; returns n wide (x) or n tall (y), other dimension unchanged.
fn wrap_axis(ch: &[Vec<f32>], w: usize, h: usize, n: usize, ov: usize, wt: &[f32; NCH], x_axis: bool) -> Vec<Vec<f32>> {
    let along = if x_axis { h } else { w }; // length of the seam
    let get = |k: usize, a: usize, s: usize| -> f32 {
        // a = position across the band, s = position along the seam
        if x_axis { ch[k][s * w + a] } else { ch[k][a * w + s] }
    };
    let e: Vec<Vec<f32>> = (0..along).map(|s| (0..ov).map(|a| {
        (0..NCH).map(|k| {
            let d = get(k, a, s) - get(k, n + a, s);
            wt[k] * d * d
        }).sum()
    }).collect()).collect();
    let seam = min_cut(e);
    let (ow, oh) = if x_axis { (n, h) } else { (w, n) };
    (0..NCH).map(|k| {
        let mut out = vec![0f32; ow * oh];
        for y in 0..oh {
            for x in 0..ow {
                let (a, s) = if x_axis { (x, y) } else { (y, x) };
                let v = if a < ov {
                    // before the seam: the continuation strip; after: the original start
                    let t = ((a as f32 - seam[s] as f32 + FEATHER) / (2.0 * FEATHER)).clamp(0.0, 1.0);
                    let cont = get(k, n + a, s);
                    let orig = get(k, a, s);
                    t * orig + (1.0 - t) * cont
                } else {
                    get(k, a, s)
                };
                out[y * ow + x] = v;
            }
        }
        out
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn min_cut_follows_the_cheap_column() {
        // column 2 is free everywhere -> seam at 2 on every row
        let e: Vec<Vec<f32>> = (0..10).map(|_| vec![5.0, 5.0, 0.0, 5.0, 5.0]).collect();
        assert!(min_cut(e).iter().all(|&s| s == 2));
    }
}

// ------------------------------------------------------------------ procedural (from statistics)

/// Structure the procedural engine builds on top of the photo's statistics (set by the material type).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Structure {
    /// random phases only: right for fine, featureless grains
    Plain,
    /// wood: fibres straightened onto the nearest axis and lengthened, plus growth-ring bands
    /// made from the photo's own tone and colour profile across the grain
    Grain,
    /// woven textile: the weave's spectral lattice keeps its phases, so the weave stays regular
    Weave,
    /// leather: isotropic pebbled cells with narrow grooves between them
    Cells,
    /// stone, terrazzo, concrete: the tone keeps the photo's distribution, so dark (or light)
    /// chips cover the same share of the surface as in the photo
    Flecks,
}

impl Structure {
    pub const ALL: [Structure; 5] = [Structure::Plain, Structure::Grain, Structure::Weave, Structure::Cells, Structure::Flecks];
    pub fn label(self) -> &'static str {
        match self {
            Structure::Plain => "Plain (statistics only)",
            Structure::Grain => "Wood grain",
            Structure::Weave => "Woven lattice",
            Structure::Cells => "Pebbled cells (leather)",
            Structure::Flecks => "Flecks (stone, terrazzo)",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Structure::Plain => "Random phases with the photo's spectrum and height distribution. Softest structure.",
            Structure::Grain => "Fibres run straight along the nearest axis and stay long; growth-ring bands come from the photo's own colour across the grain.",
            Structure::Weave => "The regular part of the weave keeps its shape; yarn irregularity stays random.",
            Structure::Cells => "Pebbled cells with narrow grooves between them, at the photo's grain size.",
            Structure::Flecks => "Chips and specks cover the same share of the surface, with the same contrast, as in the photo.",
        }
    }
}

#[inline]
fn rand01(seed: u64, k: u64) -> f32 {
    (splitmix(seed ^ splitmix(k)) >> 40) as f32 / (1u64 << 24) as f32
}

/// Fibre direction (radians, image coords): perpendicular to the dominant spectral axis of the
/// tone and colour detail around the grain period. Colour is used because the shading alone can
/// be directional just from raking light.
fn fibre_angle(a: &StageA, b: &StageB) -> f32 {
    let n = a.t;
    let mut pow = vec![0f32; n * n];
    for (fl, wt) in [(&b.resid, 1.0f32), (&a.chroma[0], 1.0), (&a.chroma[1], 1.0), (&a.chroma[2], 1.0), (&b.h, 0.5)] {
        let v = fl.std().max(1e-9);
        let sp = dsp::fft2(fl);
        let k = wt / (v * v);
        pow.par_iter_mut().zip(sp.par_iter()).for_each(|(p, c)| *p += k * c.norm_sqr());
    }
    let (lo, hi) = ((0.15 / a.period).max(2.0 / n as f32), (2.0 / a.period).min(0.45));
    let (_, ang) = crate::detect::orientation(&pow, n, lo, hi);
    ang + std::f32::consts::FRAC_PI_2
}

/// Sample a periodic m x m field turned by `r` radians about its centre (bilinear, wrapping).
/// The output row direction (0, 1) reads the source along (-sin r, cos r).
fn rotate_periodic(f: &Field, r: f32) -> Field {
    let m = f.w;
    let (c, s) = (r.cos(), r.sin());
    let h = m as f32 / 2.0;
    let mut out = Field::new(m, m);
    out.d.par_chunks_mut(m).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() {
            let (dx, dy) = (x as f32 - h, y as f32 - h);
            let (sx, sy) = (h + c * dx - s * dy, h + s * dx + c * dy);
            let (x0, y0) = (sx.floor(), sy.floor());
            let (fx, fy) = (sx - x0, sy - y0);
            let (x0, y0) = (x0 as isize, y0 as isize);
            *v = (1.0 - fy) * ((1.0 - fx) * f.at_wrap(x0, y0) + fx * f.at_wrap(x0 + 1, y0))
                + fy * ((1.0 - fx) * f.at_wrap(x0, y0 + 1) + fx * f.at_wrap(x0 + 1, y0 + 1));
        }
    });
    out
}

/// Turn an n x n field by 90 degrees (exact).
fn turn90(f: &Field) -> Field {
    let n = f.w;
    let mut out = Field::new(n, n);
    out.d.par_chunks_mut(n).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() {
            *v = f.d[x * n + (n - 1 - y)];
        }
    });
    out
}

/// Rank-match `f` onto the value distribution of `target`, by `amount` (0..1). With `keep_std`
/// only the shape of the distribution is taken (target rescaled to `f`'s current spread).
/// `tails` > 1 sends more of `f` to the target's heavier tail (more flecks), < 1 fewer; 1 = plain match.
fn hist_match(f: &mut Field, target: &Field, amount: f32, keep_std: bool, tails: f32) {
    let mut t: Vec<f32> = target.d.clone();
    t.sort_by(|a, b| a.total_cmp(b));
    let mut order: Vec<usize> = (0..f.d.len()).collect();
    order.sort_by(|&i, &j| f.d[i].total_cmp(&f.d[j]));
    let len = order.len();
    let tl = t.len();
    // the heavier tail (dark chips on a light ground: the low end) is widened or narrowed
    let low_tail = crate::pipeline::skew(target) < 0.0;
    let warp = |q: f64| -> f64 {
        if (tails - 1.0).abs() < 1e-4 {
            return q;
        }
        let u = 2.0 * q - 1.0;
        let on_tail = if low_tail { u < 0.0 } else { u > 0.0 };
        if !on_tail {
            return q;
        }
        let w = u.signum() * u.abs().powf(1.0 / tails.max(0.05) as f64);
        (w + 1.0) / 2.0
    };
    let pick = |t: &[f32], rank: usize| t[((warp((rank as f64 + 0.5) / len as f64) * tl as f64) as usize).min(tl - 1)];
    // match spread first so the blend mixes like with like
    let (sm, ss) = (f.mean(), f.std().max(1e-9));
    let (tm, ts) = (target.mean(), target.std());
    if keep_std {
        let k = ss / ts.max(1e-9);
        t.iter_mut().for_each(|v| *v = sm + (*v - tm) * k);
        for (rank, &i) in order.iter().enumerate() {
            f.d[i] = (1.0 - amount) * f.d[i] + amount * pick(&t, rank);
        }
        return;
    }
    for v in f.d.iter_mut() {
        *v = (*v - sm) / ss * ts + tm;
    }
    for (rank, &i) in order.iter().enumerate() {
        f.d[i] = (1.0 - amount) * f.d[i] + amount * pick(&t, rank);
    }
}

/// Low-frequency tone and colour of the photo's source area for wood bands: log luminance and
/// the rgb/luminance ratios, with only a quadratic lighting trend removed (stage A flattens much
/// harder, which also flattens wide growth rings), blurred below the fibre scale. Mean removed,
/// source pixels, not periodic.
fn band_source(photo: &Photo, q: &Params, period_src: f32) -> Vec<Field> {
    let (_, _, full, src) = crate::pipeline::crop_pixels(photo, q);
    let lum: Vec<f32> = src.par_iter().map(|p| (p[0] * LUMA[0] + p[1] * LUMA[1] + p[2] * LUMA[2]).max(1e-5)).collect();
    let chans: Vec<Field> = (0..4).map(|c| Field::from_vec(full, full, (0..full * full).into_par_iter().map(|i| {
        if c == 0 {
            lum[i].ln()
        } else {
            src[i][c - 1] / lum[i]
        }
    }).collect())).collect();
    chans.into_iter().map(|f| {
        let mut f = dsp::blur_reflect(&f, (2.5 * period_src).max(2.0));
        remove_quadratic(&mut f);
        f
    }).collect()
}

/// Subtract the least-squares quadratic surface (lighting falloff), leaving a zero-mean field.
fn remove_quadratic(f: &mut Field) {
    let (w, h) = (f.w, f.h);
    let basis = |x: usize, y: usize| {
        let (u, v) = (x as f64 / w as f64 - 0.5, y as f64 / h as f64 - 0.5);
        [1.0, u, v, u * u, u * v, v * v]
    };
    let mut ata = [[0f64; 6]; 6];
    let mut atb = [0f64; 6];
    for y in (0..h).step_by(4) {
        for x in (0..w).step_by(4) {
            let b = basis(x, y);
            let z = f.d[y * w + x] as f64;
            for i in 0..6 {
                atb[i] += b[i] * z;
                for j in 0..6 {
                    ata[i][j] += b[i] * b[j];
                }
            }
        }
    }
    // Gaussian elimination with partial pivoting
    for col in 0..6 {
        let piv = (col..6).max_by(|&a, &b| ata[a][col].abs().total_cmp(&ata[b][col].abs())).unwrap();
        ata.swap(col, piv);
        atb.swap(col, piv);
        let d = ata[col][col];
        if d.abs() < 1e-12 {
            return;
        }
        for r in 0..6 {
            if r != col {
                let k = ata[r][col] / d;
                for c in 0..6 {
                    ata[r][c] -= k * ata[col][c];
                }
                atb[r] -= k * atb[col];
            }
        }
    }
    let coef: Vec<f32> = (0..6).map(|i| (atb[i] / ata[i][i]) as f32).collect();
    f.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() {
            let b = basis(x, y);
            *v -= (0..6).map(|i| coef[i] * b[i] as f32).sum::<f32>();
        }
    });
}

/// Growth-ring bands for wood: the photo's low-frequency tone/colour profile across the grain
/// (read along the fibres turned by `r`, see `rotate_periodic`), cut from strips at different
/// heights, cross-faded into one periodic profile per channel, then laid across the tile along a
/// smooth periodic warp so the bands meander like the figure in the photo. `low` are source-pixel
/// fields from `band_source`; `f` is output px per source px.
fn wood_bands(low: &[Field], r: f32, f: f32, n: usize, seed: u64, waviness: f32) -> Vec<Field> {
    let full = low[0].w as f32;
    let (c, s) = (r.cos(), r.sin());
    // largest square inside the photo crop once turned, in output px
    let side = full / (c.abs() + s.abs());
    let m = ((side * f) as usize).max(16);
    const K: usize = 8; // strips along the grain
    let strip = m / K;
    let sample = |fl: &Field, u: f32, v: f32| {
        // u, v: output-px coords from the centre of the turned square
        let (u, v) = (u / f, v / f);
        let (sx, sy) = (full / 2.0 + c * u - s * v, full / 2.0 + s * u + c * v);
        let (x0, y0) = (sx.floor().clamp(0.0, full - 2.0), sy.floor().clamp(0.0, full - 2.0));
        let (fx, fy) = ((sx - x0).clamp(0.0, 1.0), (sy - y0).clamp(0.0, 1.0));
        let (x0, y0, w) = (x0 as usize, y0 as usize, fl.w);
        let at = |x: usize, y: usize| fl.d[y * w + x];
        (1.0 - fy) * ((1.0 - fx) * at(x0, y0) + fx * at(x0 + 1, y0)) + fy * ((1.0 - fx) * at(x0, y0 + 1) + fx * at(x0 + 1, y0 + 1))
    };
    let half = m as f32 / 2.0;
    let rows_step = (strip / 24).max(1);
    // profiles[k][c][x]: mean over the strip's rows
    let profiles: Vec<Vec<Vec<f32>>> = (0..K).map(|k| {
        low.iter().map(|fl| {
            (0..m).into_par_iter().map(|x| {
                let mut acc = 0f32;
                let mut cnt = 0f32;
                for y in (k * strip..(k + 1) * strip).step_by(rows_step) {
                    acc += sample(fl, x as f32 - half, y as f32 - half);
                    cnt += 1.0;
                }
                acc / cnt
            }).collect()
        }).collect()
    }).collect();

    // how far the bands drift sideways per unit length along the grain (from the tone profiles)
    let maxs = (m / 6) as isize;
    let mut shifts = vec![];
    for k in 0..K - 1 {
        let (p, q) = (&profiles[k][0], &profiles[k + 1][0]);
        let mut best = (f64::MIN, 0isize);
        for sh in -maxs..=maxs {
            let (mut num, mut np, mut nq) = (0f64, 0f64, 0f64);
            for x in maxs..m as isize - maxs {
                let (a, b) = (p[x as usize] as f64, q[(x + sh) as usize] as f64);
                num += a * b;
                np += a * a;
                nq += b * b;
            }
            let c = num / (np * nq).sqrt().max(1e-30);
            if c > best.0 {
                best = (c, sh);
            }
        }
        shifts.push(best.1 as f32);
    }
    let rms = (shifts.iter().map(|s| s * s).sum::<f32>() / shifts.len().max(1) as f32).sqrt();
    let drift = (rms / strip as f32).clamp(0.03, 0.6) * waviness.max(0.0);

    // one periodic profile of length n per channel, from segments of different strips
    let ov = ((n / 8).min(m / 4)).max(8) as f32;
    let segs = ((n as f32 / (m as f32 - ov)).ceil() as usize).max(1);
    let ls = n as f32 / segs as f32;
    let slack = (m as f32 - ls - ov).max(0.0);
    let seg: Vec<(usize, f32)> = (0..segs as u64).map(|j| {
        ((splitmix(seed ^ 0xBA5D ^ j) % K as u64) as usize, slack * rand01(seed ^ 0x0FF5, j))
    }).collect();
    let ramp = |t: f32| { let t = t.clamp(0.0, 1.0); t * t * (3.0 - 2.0 * t) };
    let lerp = |v: &[f32], x: f32| {
        let i = (x.floor() as usize).min(v.len() - 2);
        let t = (x - i as f32).clamp(0.0, 1.0);
        v[i] * (1.0 - t) + v[i + 1] * t
    };
    let prof: Vec<Vec<f32>> = (0..low.len()).map(|c| {
        (0..n).map(|x| {
            let (mut acc, mut w2) = (0f32, 0f32);
            for (j, &(k, off)) in seg.iter().enumerate() {
                for wrap in [-(n as f32), 0.0, n as f32] {
                    let u = x as f32 + wrap - j as f32 * ls; // position inside segment j
                    if u < -ov / 2.0 || u >= ls + ov / 2.0 {
                        continue;
                    }
                    let w = ramp((u + ov / 2.0) / ov).min(ramp((ls + ov / 2.0 - u) / ov));
                    acc += w * lerp(&profiles[k][c], off + u + ov / 2.0);
                    w2 += w * w;
                }
            }
            acc / w2.sqrt().max(1e-6) // variance-preserving cross-fade
        }).collect()
    }).collect();

    // smooth periodic warp: the lowest modes only, falling off fast (1/ky^2) so the bands
    // meander in broad arcs instead of zigzagging; kx != 0 bends neighbouring bands differently
    let tp = 2.0 * std::f32::consts::PI;
    let mut modes = vec![];
    for ky in 1..=2i32 {
        for kx in -1..=1i32 {
            let j = (ky * 3 + kx + 1) as u64;
            let g = (rand01(seed ^ 0xA11, j) - 0.5) * 2.0;
            let amp = g / (ky * ky) as f32 * if kx == 0 { 1.0 } else { 0.7 };
            modes.push((kx as f32, ky as f32, amp, tp * rand01(seed ^ 0xF1, j)));
        }
    }
    let slope = (modes.iter().map(|&(_, ky, a, _)| (a * tp * ky / n as f32).powi(2) / 2.0).sum::<f32>()).sqrt().max(1e-9);
    let mut scale = drift / slope;
    let xs = modes.iter().map(|&(kx, _, a, _)| (a * tp * kx / n as f32).abs()).sum::<f32>() * scale;
    if xs > 0.5 {
        scale *= 0.5 / xs; // keep bands from folding over
    }
    let warp: Vec<f32> = (0..n * n).into_par_iter().map(|i| {
        let (x, y) = ((i % n) as f32, (i / n) as f32);
        modes.iter().map(|&(kx, ky, a, ph)| a * (tp * (kx * x + ky * y) / n as f32 + ph).cos()).sum::<f32>() * scale
    }).collect();
    prof.iter().map(|pr| {
        Field::from_vec(n, n, (0..n * n).into_par_iter().map(|i| {
            let u = ((i % n) as f32 + warp[i]).rem_euclid(n as f32);
            let i0 = (u.floor() as usize) % n;
            let t = u - u.floor();
            pr[i0] * (1.0 - t) + pr[(i0 + 1) % n] * t
        }).collect())
    }).collect()
}

/// Fibre grooves for wood (fibres vertical): thin valleys at the grain period with jittered
/// spacing, wandering gently sideways and fading in and out along their length, so fibres end
/// and start like in a real board. Periodic; unit std, negative in the grooves.
fn grooves(n: usize, period: f32, seed: u64) -> Field {
    let count = ((n as f32 / period.max(3.0)).round() as usize).max(4);
    let mut pos = Vec::with_capacity(count);
    let mut acc = 0f32;
    for i in 0..count as u64 {
        pos.push(acc);
        acc += 1.0 + 0.7 * (rand01(seed ^ 0x6400, i) - 0.5);
    }
    let k = n as f32 / acc;
    pos.iter_mut().for_each(|p| *p *= k);
    let spacing = n as f32 / count as f32;
    // depth along each groove: two slow cosines, clipped, so some grooves fade out for a while
    let depth: Vec<[f32; 6]> = (0..count as u64).map(|i| {
        let r = |j: u64| rand01(seed ^ 0xDE97 ^ (i << 8), j);
        [1.0 + (r(0) * 3.0).floor(), r(1) * 6.283, 3.0 + (r(2) * 6.0).floor(), r(3) * 6.283, 0.35 + 0.3 * r(4), 0.0]
    }).collect();
    // sideways wander shared by neighbouring grooves
    let tp = 2.0 * std::f32::consts::PI;
    let mut modes = vec![];
    for ky in 1..=4i32 {
        for kx in -2..=2i32 {
            let j = ((ky + 10) * 7 + kx + 3) as u64;
            modes.push((kx as f32, ky as f32, (rand01(seed ^ 0x3A1D, j) - 0.5) / ky as f32, tp * rand01(seed ^ 0x3A1E, j)));
        }
    }
    let rms = (modes.iter().map(|m| m.2 * m.2 / 2.0).sum::<f32>()).sqrt().max(1e-9);
    let amp = 0.15 * spacing / rms;
    let sigma = (0.06 * spacing).max(0.7);
    let nf = n as f32;
    let mut f = Field::from_vec(n, n, (0..n * n).into_par_iter().map(|i| {
        let (x, y) = ((i % n) as f32, (i / n) as f32);
        let wv: f32 = modes.iter().map(|&(kx, ky, a, ph)| a * (tp * (kx * x + ky * y) / nf + ph).cos()).sum::<f32>() * amp;
        let xw = (x - wv).rem_euclid(nf);
        let j = pos.partition_point(|&p| p <= xw);
        let mut v = 0f32;
        for g in [j + count - 1, j] {
            let g = g % count;
            let mut d = (xw - pos[g]).abs();
            d = d.min(nf - d);
            let dp = &depth[g];
            let dd = (0.55 + 0.45 * (tp * dp[0] * y / nf + dp[1]).cos() + dp[4] * (tp * dp[2] * y / nf + dp[3]).cos()).clamp(0.0, 1.0);
            v -= dd * (-(d * d) / (2.0 * sigma * sigma)).exp();
        }
        v
    }).collect());
    f.sub_mean();
    f.normalize_std();
    f
}

/// Peaks of a woven lattice in a periodic field's spectrum, in cycles per pixel (half plane;
/// mirrors are implied). Empty when nothing stands clearly above the continuum.
fn lattice_peaks(f: &Field) -> Vec<(f32, f32)> {
    lattice_peaks_power(f).into_iter().map(|p| (p.0, p.1)).collect()
}

/// `lattice_peaks` with each peak's power: (fx, fy, power), strongest above the continuum first.
fn lattice_peaks_power(f: &Field) -> Vec<(f32, f32, f32)> {
    let n = f.w;
    let sp = dsp::fft2(f);
    let pow: Vec<f32> = sp.par_iter().map(|c| c.norm_sqr()).collect();
    let at = |x: isize, y: isize| pow[(y.rem_euclid(n as isize) as usize) * n + x.rem_euclid(n as isize) as usize];
    let nb = 96usize;
    let ring = |x: usize, y: usize| {
        let r = dsp::freq(x, n).hypot(dsp::freq(y, n));
        ((r / 0.5 * nb as f32) as usize).min(nb - 1)
    };
    let mut rings: Vec<Vec<f32>> = vec![vec![]; nb];
    for y in 0..n {
        for x in 0..n {
            rings[ring(x, y)].push(pow[y * n + x]);
        }
    }
    let med: Vec<f32> = rings.iter_mut().map(|r| {
        if r.is_empty() { return 1.0; }
        let k = r.len() / 2;
        *r.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1
    }).collect();
    let mut peaks: Vec<(f32, f32, f32, f32)> = vec![];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (dsp::freq(x, n), dsp::freq(y, n));
            if fy < 0.0 || (fy == 0.0 && fx <= 0.0) || fx.hypot(fy) * (n as f32) < 4.0 {
                continue;
            }
            let v = pow[y * n + x];
            let ratio = v / med[ring(x, y)].max(1e-30);
            if ratio < 30.0 {
                continue;
            }
            let (xi, yi) = (x as isize, y as isize);
            let is_max = (-2..=2).all(|dy| (-2..=2).all(|dx| (dx == 0 && dy == 0) || at(xi + dx, yi + dy) <= v));
            if is_max {
                peaks.push((ratio, fx, fy, v));
            }
        }
    }
    peaks.sort_by(|a, b| b.0.total_cmp(&a.0));
    peaks.truncate(48);
    peaks.into_iter().map(|p| (p.1, p.2, p.3)).collect()
}

/// How far a woven or gridded field's lattice is turned from the pixel axes: (degrees in
/// -45..45, positive = clockwise on screen, confidence 0..1). Taken from the strongest lattice
/// peak with a thread spacing of 5-50 px: finer peaks are mostly the camera's sharpening and
/// compression, which sit on the photo's pixel grid, and diagonal twill lines would pull an
/// average off. Confidence = share of the band's peaks that agree with it (mod 90°).
pub fn grid_offset(f: &Field) -> Option<(f32, f32)> {
    let block = |v: f32| (v * 8.0 - (v * 8.0).round()).abs() < 0.02;
    let band: Vec<(f32, f32, f32)> = lattice_peaks_power(f).into_iter()
        .filter(|&(x, y, _)| { let r = x.hypot(y); r > 0.02 && r < 0.2 && !(block(x) && block(y)) })
        .collect();
    let wrap = |d: f32| (d + 45.0).rem_euclid(90.0) - 45.0;
    let &(x, y, _) = band.iter().max_by(|a, b| a.2.total_cmp(&b.2))?;
    let off = wrap(y.atan2(x).to_degrees());
    let amp = |p: &(f32, f32, f32)| p.2.sqrt();
    let total: f32 = band.iter().map(amp).sum();
    let agree: f32 = band.iter().filter(|p| wrap(p.1.atan2(p.0).to_degrees() - off).abs() < 2.0).map(amp).sum();
    Some((off, agree / total.max(1e-20)))
}

/// Snap lattice peaks (cycles/px) to integer bins of an n-point output, keeping harmonics
/// consistent: each peak is written as i*u + j*v of the two strongest independent peaks.
fn snap_lattice(peaks: &[(f32, f32)], scale: f32, n: usize) -> Vec<(isize, isize)> {
    let nf = n as f32;
    let to_bin = |p: (f32, f32)| (p.0 * scale * nf, p.1 * scale * nf);
    let Some(&u) = peaks.first() else { return vec![] };
    let ua = u.1.atan2(u.0);
    let v = peaks.iter().copied().find(|q| {
        let d = (q.1.atan2(q.0) - ua).rem_euclid(std::f32::consts::PI);
        d.min(std::f32::consts::PI - d) > 0.4
    });
    let (ub, ubr) = { let b = to_bin(u); (b, (b.0.round(), b.1.round())) };
    let mut out: Vec<(isize, isize)> = vec![];
    for &q in peaks {
        let qb = to_bin(q);
        let mut snapped = (qb.0.round(), qb.1.round());
        if let Some(v) = v {
            let (vb, vbr) = { let b = to_bin(v); (b, (b.0.round(), b.1.round())) };
            let det = ub.0 * vb.1 - ub.1 * vb.0;
            if det.abs() > 1e-6 {
                let i = ((qb.0 * vb.1 - qb.1 * vb.0) / det).round();
                let j = ((ub.0 * qb.1 - ub.1 * qb.0) / det).round();
                let (rx, ry) = (i * ub.0 + j * vb.0 - qb.0, i * ub.1 + j * vb.1 - qb.1);
                if rx.hypot(ry) < 0.15 * ub.0.hypot(ub.1) {
                    snapped = (i * ubr.0 + j * vbr.0, i * ubr.1 + j * vbr.1);
                }
            }
        }
        let b = (snapped.0 as isize, snapped.1 as isize);
        if (b.0 != 0 || b.1 != 0) && b.0.abs() < n as isize / 2 && b.1.abs() < n as isize / 2 && !out.contains(&b) {
            out.push(b);
        }
    }
    out
}

/// Periodic cellular height (pebbles): jittered points on a grid with `cells` per side, value
/// rising from narrow grooves on the cell borders to a slightly domed plateau. Unit std.
fn cells(n: usize, cells: usize, seed: u64) -> Field {
    let c = cells.max(2);
    let cs = n as f32 / c as f32;
    let pts: Vec<(f32, f32)> = (0..c * c).map(|i| {
        let (gx, gy) = ((i % c) as f32, (i / c) as f32);
        ((gx + 0.1 + 0.8 * rand01(seed ^ 0xCE11, i as u64)) * cs, (gy + 0.1 + 0.8 * rand01(seed ^ 0xCE12, i as u64)) * cs)
    }).collect();
    let nf = n as f32;
    let groove = 0.25 * cs;
    // a slight periodic wobble so the cell borders aren't ruler-straight
    let tp = 2.0 * std::f32::consts::PI;
    let kw = ((c as f32 / 2.5).round()).max(1.0);
    let wob: Vec<(f32, f32, f32, f32)> = (0..6u64).map(|j| {
        let ang = tp * rand01(seed ^ 0x40B, j);
        ((kw * ang.cos()).round(), (kw * ang.sin()).round(), tp * rand01(seed ^ 0x40C, j), if j % 2 == 0 { 1.0 } else { 0.0 })
    }).collect();
    let wamp = 0.12 * cs;
    let mut f = Field::from_vec(n, n, (0..n * n).into_par_iter().map(|i| {
        let (x, y) = ((i % n) as f32 + 0.5, (i / n) as f32 + 0.5);
        let (mut ox, mut oy) = (0f32, 0f32);
        for &(kx, ky, ph, axis) in &wob {
            let v = wamp * (tp * (kx * x + ky * y) / nf + ph).sin();
            if axis > 0.5 { ox += v } else { oy += v }
        }
        let (x, y) = ((x + ox).rem_euclid(nf), (y + oy).rem_euclid(nf));
        let (gx, gy) = ((x / cs) as isize, (y / cs) as isize);
        let (mut d1, mut d2) = (f32::MAX, f32::MAX);
        for dy in -2..=2isize {
            for dx in -2..=2isize {
                let (cx, cy) = ((gx + dx).rem_euclid(c as isize) as usize, (gy + dy).rem_euclid(c as isize) as usize);
                let p = pts[cy * c + cx];
                let mut ddx = (p.0 - x).abs();
                let mut ddy = (p.1 - y).abs();
                ddx = ddx.min(nf - ddx);
                ddy = ddy.min(nf - ddy);
                let d = ddx.hypot(ddy);
                if d < d1 {
                    d2 = d1;
                    d1 = d;
                } else if d < d2 {
                    d2 = d;
                }
            }
        }
        let t = ((d2 - d1) / groove).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t) - 0.5 * (d1 / cs).powi(2)
    }).collect());
    f.sub_mean();
    f.normalize_std();
    f
}

/// After channel `from` of `out` changed from `old`, move channels `to` along with it by the
/// photo's regression slope (source fields `src`), so their correlation with it is kept.
fn follow(out: &mut [Field], old: &Field, src: &[Field], from: usize, to: std::ops::Range<usize>) {
    let (sf, s_out) = (&src[from], out[from].std().max(1e-9));
    let (fm, fv) = (sf.mean(), sf.std().powi(2).max(1e-12));
    // the change, expressed in source units of `from`
    let k = sf.std() / s_out;
    let d: Vec<f32> = out[from].d.iter().zip(&old.d).map(|(a, b)| (a - b) * k).collect();
    for ch in to {
        let s = &src[ch];
        let sm = s.mean();
        let cov = sf.d.iter().zip(&s.d).map(|(&a, &v)| ((a - fm) * (v - sm)) as f64).sum::<f64>() / s.d.len() as f64;
        let beta = (cov / fv as f64) as f32;
        out[ch].d.par_iter_mut().zip(d.par_iter()).for_each(|(v, dv)| *v += beta * dv);
    }
}

/// Procedural texture from the photo's statistics: random-phase synthesis (asymptotic discrete
/// spot noise, Galerne et al. 2011) driven by one shared white-noise field, so height, tone and
/// colour keep their cross-correlations (grooves stay darker, etc.), followed by a histogram match
/// that restores the photo's height distribution (sharp, narrow grooves). The result is exactly
/// periodic at its size: no seams, no patches, nothing repeats inside it.
///
/// `sp.structure` adds what random phases lose for some materials (see `Structure`); every
/// addition is periodic on the same tile, so the result stays seamless.
/// `photo` and `q` (the source-area params) are only read for wood's growth-ring bands.
pub fn procedural(photo: &Photo, q: &Params, a: &StageA, b: &StageB, mm_per_src_px: f32, sp: &SynthParams, res: usize, hist: f32) -> Fields {
    let n = res;
    let mm_per_px = sp.coverage_mm / n as f32;
    let f = mm_per_src_px / mm_per_px;
    let m = ((a.t as f32 * f).round() as usize).max(16);
    let period = a.period * f; // grain period in output px
    let src_fields = [&b.h, &b.resid, &a.chroma[0], &a.chroma[1], &a.chroma[2]];
    let mut resampled: Vec<Field> = src_fields.iter().map(|fl| dsp::fft_resize(fl, m)).collect();
    let seed = sp.seed as u64 ^ 0x5EED_0F_5EED;

    // wood: straighten the fibres onto the nearest axis (synthesis runs with them vertical, a
    // horizontal grain is turned back at the end), then split tone and colour into fibre detail
    // (random phases) and growth-ring bands (built from the photo's profile across the grain)
    let mut turn = false;
    let mut low: Vec<Field> = vec![];
    let mut rot = 0f32;
    if sp.structure == Structure::Grain {
        let fibre = fibre_angle(a, b);
        let r = (fibre - std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::PI);
        let r = if r > std::f32::consts::FRAC_PI_2 { r - std::f32::consts::PI } else { r };
        turn = r.abs() > std::f32::consts::FRAC_PI_4;
        if r.abs().to_degrees() > 0.3 {
            resampled = resampled.iter().map(|fl| rotate_periodic(fl, r)).collect();
            rot = r;
        }
        // tone and colour keep only the fibre detail here; the bands come from the photo itself
        let sigma = (2.5 * period).clamp(3.0, m as f32 / 12.0);
        for c in 1..5 {
            let lo = dsp::blur_wrap(&resampled[c], sigma);
            let lm = lo.mean();
            resampled[c] = resampled[c].zip(&lo, |v, l| v - l + lm);
        }
        low = band_source(photo, q, a.period);
    }

    // the "spot": a (windowed) piece of the source, zero-padded into the n x n canvas
    let s = m.min(n);
    let taper = (s / 8).max(2);
    let w1: Vec<f32> = (0..s).map(|i| {
        let e = i.min(s - 1 - i);
        if e >= taper { 1.0 } else { 0.5 - 0.5 * (std::f32::consts::PI * e as f32 / taper as f32).cos() }
    }).collect();
    let wsum: f64 = w1.iter().map(|&a| (a * a) as f64).sum::<f64>().powi(2);
    let norm = (1.0 / wsum.sqrt()) as f32;

    // one white-noise field shared by every channel
    let noise: Vec<f32> = (0..n * n).into_par_iter().map(|i| {
        let r1 = splitmix(seed ^ (i as u64).wrapping_mul(2654435761));
        let r2 = splitmix(r1);
        let u1 = ((r1 >> 11) as f64 / (1u64 << 53) as f64).max(1e-12);
        let u2 = (r2 >> 11) as f64 / (1u64 << 53) as f64;
        ((-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()) as f32
    }).collect();
    let nspec = dsp::fft2(&Field::from_vec(n, n, noise));

    // wood: long correlation along the fibres (a blur along them, in the spectrum)
    let along = (1.5 * period).clamp(2.0, n as f32 / 8.0);
    let k_along = -2.0 * std::f32::consts::PI.powi(2) * along * along;
    // weave: lattice bins that keep the photo's phases, and the width of a peak's window lobe
    let lattice = if sp.structure == Structure::Weave {
        let peaks = lattice_peaks(&b.h);
        snap_lattice(&peaks, 1.0 / f, n)
    } else {
        vec![]
    };
    let lobe = ((1.5 * n as f32 / s as f32).ceil() as isize).max(1);
    let wrapi = |v: isize| v.rem_euclid(n as isize) as usize;

    let mut out: Vec<Field> = resampled.iter().map(|src| {
        let mean = src.mean();
        let mut spot = Field::new(n, n);
        for y in 0..s {
            for x in 0..s {
                spot.d[y * n + x] = (src.d[y * m + x] - mean) * w1[x] * w1[y] * norm;
            }
        }
        let mut sp_spec = dsp::fft2(&spot);
        // weave: gather each peak's lobe into one coherent bin with the photo's own phase
        let mut coherent: Vec<(usize, dsp::C)> = vec![];
        for &(bx, by) in &lattice {
            for sgn in [1isize, -1] {
                let (cx, cy) = (bx * sgn, by * sgn);
                let mut e = 0f32;
                for dy in -lobe..=lobe {
                    for dx in -lobe..=lobe {
                        let i = wrapi(cy + dy) * n + wrapi(cx + dx);
                        e += sp_spec[i].norm_sqr();
                    }
                }
                let ic = wrapi(cy) * n + wrapi(cx);
                let ph = sp_spec[ic].arg();
                coherent.push((ic, dsp::C::from_polar(e.sqrt() * n as f32 * sp.tune.weave.max(0.0), ph)));
            }
        }
        for &(ic, _) in &coherent {
            let (cx, cy) = ((ic % n) as isize, (ic / n) as isize);
            for dy in -lobe..=lobe {
                for dx in -lobe..=lobe {
                    sp_spec[wrapi(cy + dy) * n + wrapi(cx + dx)] = dsp::C::new(0.0, 0.0);
                }
            }
        }
        sp_spec.par_iter_mut().zip(nspec.par_iter()).for_each(|(a, b)| *a *= *b);
        if sp.structure == Structure::Weave && (sp.tune.mottling - 1.0).abs() > 1e-4 {
            // blotches: the random part coarser than about three threads
            let fc2 = (1.0 / (3.0 * period.max(2.0))).powi(2);
            let k = 1.0 - sp.tune.mottling.max(0.0);
            sp_spec.par_chunks_mut(n).enumerate().for_each(|(y, row)| {
                let fy = dsp::freq(y, n);
                for (x, c) in row.iter_mut().enumerate() {
                    let fx = dsp::freq(x, n);
                    *c *= 1.0 - k * (-(fx * fx + fy * fy) / fc2).exp();
                }
            });
        }
        for (ic, v) in coherent {
            sp_spec[ic] = v;
        }
        if sp.structure == Structure::Grain {
            // lengthen along the fibres at the fibre scale and coarser; the fine surface speckle
            // (pores, finish) above that passes untouched, as in the photo
            let fc2 = (1.0 / (0.5 * period)).powi(2);
            sp_spec.par_chunks_mut(n).enumerate().for_each(|(y, row)| {
                let fy = dsp::freq(y, n);
                let g = (k_along * fy * fy).exp();
                for (x, c) in row.iter_mut().enumerate() {
                    let fx = dsp::freq(x, n);
                    let coarse = (-(fx * fx + fy * fy) / fc2).exp();
                    *c *= 1.0 - (1.0 - g) * coarse;
                }
            });
        }
        let mut r = dsp::ifft2_real(sp_spec, n, n);
        r.d.par_iter_mut().for_each(|v| *v += mean);
        r
    }).collect();

    // leather: pebbles with narrow grooves mixed into the height; tone and colour follow the
    // height the way they do in the photo (grooves darker, etc.)
    if sp.structure == Structure::Cells {
        let cell = cells(n, (n as f32 / period.max(2.0)).round() as usize, seed);
        let (hm, hs) = (out[0].mean(), out[0].std().max(1e-9));
        let c = sp.tune.cells.clamp(0.0, 0.95);
        let k = (1.0 - c * c).sqrt();
        let old = out[0].clone();
        out[0] = old.zip(&cell, |h, z| hm + hs * (k * (h - hm) / hs + c * z));
        follow(&mut out, &old, &resampled, 0, 1..5);
    }
    // leather / stone: the tone keeps the photo's distribution (flecks, dark grooves), and the
    // colour follows the tone
    if matches!(sp.structure, Structure::Cells | Structure::Flecks) && hist > 0.0 {
        let old = out[1].clone();
        let tails = if sp.structure == Structure::Flecks { sp.tune.flecks } else { 1.0 };
        hist_match(&mut out[1], &resampled[1], hist, false, tails);
        follow(&mut out, &old, &resampled, 1, 2..5);
    }

    // restore the height distribution (random phases make it Gaussian)
    if hist > 0.0 {
        let mut h = std::mem::replace(&mut out[0], Field::new(1, 1));
        hist_match(&mut h, &resampled[0], hist, false, 1.0);
        out[0] = h;
    }

    // wood: explicit fibre grooves in the height, darker in tone; colour follows tone the way it
    // does in the photo's fibre detail
    if sp.structure == Structure::Grain {
        let g = grooves(n, period, seed);
        let mix = |f: &mut Field, c: f32, sign: f32| {
            let (fm, fs) = (f.mean(), f.std().max(1e-9));
            let k = (1.0 - c * c).sqrt();
            f.d.par_iter_mut().zip(g.d.par_iter()).for_each(|(v, &z)| *v = fm + k * (*v - fm) + sign * c * fs * z);
        };
        let c = sp.tune.grain_lines.clamp(0.0, 0.95);
        mix(&mut out[0], c, 1.0);
        let old = out[1].clone();
        mix(&mut out[1], c, 1.0);
        follow(&mut out, &old, &resampled, 1, 2..5);
    }
    // wood: the fibre tone takes the shape of the photo's distribution (thin dark grooves on a
    // lighter ground) at the amplitude it has after lengthening
    if sp.structure == Structure::Grain && hist > 0.0 {
        let mut t = std::mem::replace(&mut out[1], Field::new(1, 1));
        hist_match(&mut t, &resampled[1], hist, true, 1.0);
        out[1] = t;
    }
    // wood: growth-ring bands on tone and colour
    if !low.is_empty() {
        let bands = wood_bands(&low, rot, f, n, seed, sp.tune.waviness);
        let k = sp.tune.rings.max(0.0);
        for (c, band) in bands.iter().enumerate() {
            out[c + 1].d.par_iter_mut().zip(band.d.par_iter()).for_each(|(v, b)| *v += k * b);
        }
    }
    if turn {
        out = out.iter().map(turn90).collect();
    }

    let mut it = out.into_iter();
    let mut h = it.next().unwrap();
    let resid = it.next().unwrap();
    let chroma = [it.next().unwrap(), it.next().unwrap(), it.next().unwrap()];
    h.sub_mean();
    h.normalize_std();
    Fields { n, h, resid, chroma, period, px_scale: f, mm_per_px }
}

#[cfg(test)]
mod procedural_tests {
    use super::*;
    use crate::pipeline;

    /// Wood-like test photo: dark fibre lines with jittered spacing, a wide band, and noise,
    /// under a lighting gradient (linear RGB).
    fn wood_photo(n: usize) -> Photo {
        let rgb = (0..n * n).map(|i| {
            let (x, y) = ((i % n) as f32, (i / n) as f32);
            let fibre = ((x + 3.0 * (y / 90.0).sin()) / 14.0 * std::f32::consts::TAU).cos();
            let groove = (-((1.0 - fibre) * 6.0)).exp();
            let band = 0.12 * (x / n as f32 * 9.0).sin();
            let noise = (rand01(7, i as u64) - 0.5) * 0.06;
            let light = 0.8 + 0.3 * y / n as f32;
            let t = (0.45 - 0.2 * groove + band + noise) * light;
            [t * 1.25, t * 0.95, t * 0.6]
        }).collect();
        pipeline::photo_from_linear(n, n, rgb)
    }

    /// Mean jump across the wrap edge (per axis) relative to the 98th percentile of the mean
    /// jumps between neighbouring columns (rows) inside. A seam stands out from all of them; a
    /// groove that happens to sit on the edge doesn't.
    fn seam_ratio(f: &Field) -> (f32, f32) {
        let n = f.w;
        let col = |x0: usize, x1: usize| (0..n).map(|y| (f.d[y * n + x1] - f.d[y * n + x0]).abs()).sum::<f32>() / n as f32;
        let row = |y0: usize, y1: usize| (0..n).map(|x| (f.d[y1 * n + x] - f.d[y0 * n + x]).abs()).sum::<f32>() / n as f32;
        let p98 = |mut v: Vec<f32>| {
            v.sort_by(|a, b| a.total_cmp(b));
            v[v.len() * 98 / 100].max(1e-12)
        };
        let ix = p98((0..n - 1).map(|x| col(x, x + 1)).collect());
        let iy = p98((0..n - 1).map(|y| row(y, y + 1)).collect());
        (col(n - 1, 0) / ix, row(n - 1, 0) / iy)
    }

    #[test]
    fn grid_offset_finds_a_turned_weave() {
        // a two-way lattice turned by 7 degrees (periodic: each direction is snapped to whole cycles)
        let n = 256;
        let a = 7f32.to_radians();
        let k = 24.0; // cycles across the field
        let (kx, ky) = ((k * a.cos()).round(), (k * a.sin()).round());
        let want = ky.atan2(kx).to_degrees();
        let tp = 2.0 * std::f32::consts::PI;
        let f = Field::from_vec(n, n, (0..n * n).map(|i| {
            let (x, y) = ((i % n) as f32 / n as f32, (i / n) as f32 / n as f32);
            (tp * (kx * x + ky * y)).cos() + (tp * (-ky * x + kx * y)).cos()
        }).collect());
        let (off, conf) = grid_offset(&f).expect("lattice found");
        assert!((off - want).abs() < 0.5, "offset {off:.2} vs {want:.2}");
        assert!(conf > 0.8, "confidence {conf:.2}");
    }

    #[test]
    fn procedural_is_seamless_for_every_structure() {
        let ph = wood_photo(640);
        let mut p = Params::new();
        p.crop = 384;
        p.repeat = pipeline::RepeatMode::Procedural;
        let q = source_params(&p, ph.w, ph.h);
        let a = pipeline::stage_a(&ph, &q);
        let b = pipeline::stage_b(&a, &q);
        for structure in Structure::ALL {
            let sp = SynthParams { coverage_mm: 120.0, seed: 3, rotate: false, structure, tune: ProcTune::default() };
            let f = procedural(&ph, &q, &a, &b, 0.25, &sp, 256, 1.0);
            for (name, fl) in [("height", &f.h), ("tone", &f.resid), ("red", &f.chroma[0])] {
                let (rx, ry) = seam_ratio(fl);
                assert!(rx < 1.2 && ry < 1.2, "{structure:?} {name}: wrap jump {rx:.2} / {ry:.2} x the 98th percentile step");
                assert!(fl.d.iter().all(|v| v.is_finite()), "{structure:?} {name}: not finite");
            }
        }
    }

    #[test]
    fn wood_grain_is_straightened_onto_an_axis() {
        let ph = wood_photo(640);
        let mut p = Params::new();
        p.crop = 384;
        let q = source_params(&p, ph.w, ph.h);
        let a = pipeline::stage_a(&ph, &q);
        let b = pipeline::stage_b(&a, &q);
        let sp = SynthParams { coverage_mm: 120.0, seed: 3, rotate: false, structure: Structure::Grain, tune: ProcTune::default() };
        let f = procedural(&ph, &q, &a, &b, 0.25, &sp, 256, 1.0);
        // fibres run vertically in the photo: the tone varies across x far more than along y
        let n = f.n;
        let (mut gx, mut gy) = (0f64, 0f64);
        for y in 0..n - 1 {
            for x in 0..n - 1 {
                gx += (f.resid.d[y * n + x + 1] - f.resid.d[y * n + x]).abs() as f64;
                gy += (f.resid.d[(y + 1) * n + x] - f.resid.d[y * n + x]).abs() as f64;
            }
        }
        assert!(gx > 2.0 * gy, "across {gx:.1} vs along {gy:.1}");
    }
}
