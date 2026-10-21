//! Multi-light capture: 3+ photos from a fixed camera, one light moved to a different side for each
//! shot -> per-pixel photometric stereo (albedo + true normals) -> Frankot–Chellappa height.
//!   load_stack : decode, phase-correlation alignment to shot 0 (tripod jitter), mean image
//!   stage_a    : per crop: flat-field, light directions, shadow/highlight-rejecting LS solve
//!   stage_b    : integrate the seamless slopes to a periodic height field
//! Everything downstream (make_maps, export) is the single-photo code, unchanged.

use crate::dsp::{self, Field, C};
use crate::pipeline::{self, Params, Photo, StageA, StageB, GRID, LUMA};
use anyhow::{ensure, Result};
use rayon::prelude::*;
use std::f32::consts::PI;
use std::path::PathBuf;

pub const MAX_SHOTS: usize = 12;
/// Sample rejected as shadow below this fraction of the pixel's median, as highlight above this multiple.
const SHADOW: f32 = 0.4;
const HIGHLIGHT: f32 = 2.0;
/// Linear value treated as clipped by the sensor.
const SATURATED: f32 = 0.98;
/// Total log-brightness change across the frame needed to trust the lamp-side cue.
const FALLOFF_MIN: f32 = 0.04;

pub struct Shot {
    pub name: String,
    lin: Vec<[u16; 3]>, // linear RGB * 65535
    w: usize,
    /// sample this shot at (x + dx, y + dy) to line up with shot 0
    pub shift: [f32; 2],
    /// fraction of this shot's detail the other shots explain after alignment (0 = not aligned)
    pub align_conf: f32,
    lum_grid: Field,
    pub thumb: image::RgbImage,
}

pub struct Stack {
    pub shots: Vec<Shot>,
}

// ------------------------------------------------------------------ loading & alignment

fn lum_of(rgb: &[[f32; 3]]) -> Vec<f32> {
    rgb.par_iter().map(|p| p[0] * LUMA[0] + p[1] * LUMA[1] + p[2] * LUMA[2]).collect()
}

fn small_thumb(w: usize, h: usize, rgb: &[[f32; 3]], max: usize) -> image::RgbImage {
    let step = (w.max(h) / max).max(1);
    let (tw, th) = (w / step, h / step);
    image::RgbImage::from_fn(tw as u32, th as u32, |x, y| {
        let p = rgb[(y as usize * step + step / 2) * w + x as usize * step + step / 2];
        image::Rgb(p.map(|v| (pipeline::lin_to_srgb(v) * 255.0) as u8))
    })
}

/// Largest tripod jitter searched for, in pixels.
const ALIGN_MAX: usize = 64;

/// Central (win + 2 * ALIGN_MAX)^2 window of a shot's luminance, kept for alignment.
fn align_window(lum: &[f32], w: usize, h: usize, win: usize) -> Field {
    let full = win + 2 * ALIGN_MAX;
    let (cx, cy) = ((w - full) / 2, (h - full) / 2);
    Field::from_vec(full, full, (0..full * full).map(|i| lum[(cy + i / full) * w + cx + i % full]).collect())
}

/// win x win view of an alignment window displaced by `s` (bilinear), flat-fielded to zero-mean detail.
fn view(f: &Field, win: usize, s: [f32; 2]) -> Field {
    let m = ALIGN_MAX as f32;
    let full = f.w;
    let v = Field::from_vec(win, win, (0..win * win).into_par_iter().map(|i| {
        let x = ((i % win) as f32 + m + s[0]).clamp(0.0, (full - 2) as f32);
        let y = ((i / win) as f32 + m + s[1]).clamp(0.0, (full - 2) as f32);
        let (ix, iy) = (x as usize, y as usize);
        let (tx, ty) = (x - ix as f32, y - iy as f32);
        let at = |x: usize, y: usize| f.d[y * full + x];
        (at(ix, iy) * (1.0 - tx) + at(ix + 1, iy) * tx) * (1.0 - ty) + (at(ix, iy + 1) * (1.0 - tx) + at(ix + 1, iy + 1) * tx) * ty
    }).collect());
    let lo = dsp::blur_reflect(&v, 16.0);
    v.zip(&lo, |a, b| a / b.max(1e-5) - 1.0)
}

/// Small dense least squares (normal equations, partial pivoting, light ridge).
fn solve_small(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Vec<f64> {
    let m = b.len();
    let tr: f64 = (0..m).map(|i| a[i][i]).sum::<f64>() / m.max(1) as f64;
    for i in 0..m {
        a[i][i] += 1e-9 * tr + 1e-30;
    }
    for c in 0..m {
        let p = (c..m).max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs())).unwrap();
        a.swap(c, p);
        b.swap(c, p);
        for r in c + 1..m {
            let f = a[r][c] / a[c][c];
            for k in c..m {
                a[r][k] -= f * a[c][k];
            }
            b[r] -= f * b[c];
        }
    }
    let mut x = vec![0f64; m];
    for c in (0..m).rev() {
        x[c] = (b[c] - (c + 1..m).map(|k| a[c][k] * x[k]).sum::<f64>()) / a[c][c];
    }
    x
}

/// Align every shot to shot 0. Shots under different lights don't look alike (plain correlation is
/// pulled towards the light by a fraction of a grain), so each shot is matched against the best linear
/// mix of the others instead: Lambertian images span a 3D space, so with 4+ shots the mix reproduces
/// the shot exactly once aligned. For every lag at once (FFT cross-correlations c_j), the explained
/// energy c^T A^-1 c is maximised. Gauss–Seidel sweeps over the shots; shot 0 stays fixed.
/// Returns per-shot (shift, fraction of the shot's detail explained by the others).
fn align(windows: &[Field], win: usize) -> Vec<([f32; 2], f32)> {
    let n = windows.len();
    let hann: Vec<f32> = (0..win).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / (win - 1) as f32).cos()).collect();
    let prep = |w: &Field, s: [f32; 2], blur: f32| {
        let mut v = dsp::blur_reflect(&view(w, win, s), blur);
        v.sub_mean();
        v.d.par_chunks_mut(win).enumerate().for_each(|(y, row)| row.iter_mut().enumerate().for_each(|(x, p)| *p *= hann[x] * hann[y]));
        let sp = dsp::fft2(&v);
        (v, sp)
    };
    let mut shift = vec![[0f32; 2]; n];
    let mut fit = vec![1f32; n];
    let dot = |a: &Field, b: &Field| a.d.par_iter().zip(&b.d).map(|(&x, &y)| (x * y) as f64).sum::<f64>();
    // coarse to fine: blurred enough that jitter is small next to the features, the mix is a good
    // model even before the others are aligned; then sharpen
    // coarse capture: blurred enough that jitter is small next to the features, so one global mix
    // is a good model even before the others are aligned; Gauss–Newton with local mixes refines it
    for &(blur, max, sweeps, omega) in &[(6.0f32, ALIGN_MAX as isize, 8, 1.0f32)] {
    let mut cur: Vec<(Field, Vec<C>)> = windows.iter().zip(&shift).map(|(w, s)| prep(w, *s, blur)).collect();
    for sweep in 0..sweeps {
        let max = if sweep == 0 { max } else { max.min(3) };
        let mut moved = 0f32;
        // every shot moves (shot 0 too: anchoring it inside the sweep makes a slow valley), then re-anchor
        for i in 0..n {
            let others: Vec<usize> = (0..n).filter(|&j| j != i).collect();
            let a: Vec<Vec<f64>> = others.iter().map(|&j| others.iter().map(|&k| dot(&cur[j].0, &cur[k].0)).collect()).collect();
            let m = others.len();
            let ainv: Vec<Vec<f64>> = {
                let cols: Vec<Vec<f64>> = (0..m).map(|c| solve_small(a.clone(), (0..m).map(|r| (r == c) as u8 as f64).collect())).collect();
                (0..m).map(|r| (0..m).map(|c| cols[c][r]).collect()).collect()
            };
            let cc: Vec<Field> = others.iter().map(|&j| {
                let x: Vec<C> = cur[j].1.par_iter().zip(&cur[i].1).map(|(a, b)| a.conj() * b).collect();
                dsp::ifft2_real(x, win, win)
            }).collect();
            let yy = dot(&cur[i].0, &cur[i].0).max(1e-30);
            let lags: Vec<(isize, isize)> = (-max..=max).flat_map(|dy| (-max..=max).map(move |dx| (dx, dy))).collect();
            let energy = |dx: isize, dy: isize| {
                let c: Vec<f64> = cc.iter().map(|f| f.at_wrap(dx, dy) as f64).collect();
                let mut e = 0f64;
                for r in 0..m {
                    for k in 0..m {
                        e += c[r] * ainv[r][k] * c[k];
                    }
                }
                e
            };
            let (bx, by, be) = lags.par_iter().map(|&(dx, dy)| (dx, dy, energy(dx, dy)))
                .reduce(|| (0, 0, f64::MIN), |p, q| if q.2 > p.2 { q } else { p });
            let sub = |a: f64, c: f64, b: f64| {
                let d = a - 2.0 * c + b;
                if d < 0.0 { (0.5 * (a - b) / d).clamp(-0.5, 0.5) as f32 } else { 0.0 }
            };
            let fx = sub(energy(bx - 1, by), be, energy(bx + 1, by));
            let fy = sub(energy(bx, by - 1), be, energy(bx, by + 1));
            // over-relaxed: shifts along the near-flat valley otherwise creep a few hundredths per sweep
            let d = [(bx as f32 + fx) * omega, (by as f32 + fy) * omega];
            shift[i] = [shift[i][0] + d[0], shift[i][1] + d[1]];
            fit[i] = (be / yy) as f32;
            moved = moved.max(d[0].abs()).max(d[1].abs());
            cur[i] = prep(&windows[i], shift[i], blur);
        }
        let s0 = shift[0];
        if s0 != [0.0; 2] {
            shift.iter_mut().for_each(|s| *s = [s[0] - s0[0], s[1] - s0[1]]);
            cur = windows.iter().zip(&shift).map(|(w, s)| prep(w, *s, blur)).collect();
        }
        if moved < 0.01 {
            break;
        }
    }
    }
    for &(blur, sweeps) in &[(2.5f32, 20), (1.0, 30)] {
        refine_alignment(windows, win, &mut shift, &mut fit, blur, sweeps);
    }
    shift.into_iter().zip(fit).collect()
}

/// Gauss–Newton refinement: shot i(x + s + d) ≈ shot i + grad . d ≈ a linear mix of the others whose
/// weights vary affinely across the window (a lamp at finite distance changes direction across the
/// frame, so one fixed mix is biased; fully free local mixes would flatten the fit too much). The mix
/// weights are eliminated (Schur complement); what remains is a 2x2 system for d.
fn refine_alignment(windows: &[Field], win: usize, shift: &mut [[f32; 2]], fit: &mut [f32], blur: f32, sweeps: usize) {
    let n = windows.len();
    let m = 3 * (n - 1);
    let prep = |w: &Field, s: [f32; 2]| {
        let mut v = dsp::blur_reflect(&view(w, win, s), blur);
        v.sub_mean();
        v
    };
    let mut cur: Vec<Field> = windows.iter().zip(shift.iter()).map(|(w, s)| prep(w, *s)).collect();
    let margin = 4;
    let zero = || (vec![0f64; m * m], vec![0f64; m * 2], vec![0f64; m], [0f64; 3], [0f64; 2], 0f64);
    for _ in 0..sweeps {
        let mut moved = 0f32;
        for i in 0..n {
            let others: Vec<usize> = (0..n).filter(|&j| j != i).collect();
            let y = &cur[i];
            // shadows and highlights don't follow the linear model; leave them out of the fit
            let lambertian = |k: usize| cur.iter().all(|c| c.d[k] > -0.5 && c.d[k] < 1.0);
            let (xx, xg, xy, gg, gy, yy) = (margin..win - margin).into_par_iter().fold(zero, |mut acc, py| {
                let mut xs = vec![0f64; m];
                let v = py as f64 / win as f64 * 2.0 - 1.0;
                for px in margin..win - margin {
                    let k = py * win + px;
                    if !lambertian(k) {
                        continue;
                    }
                    let u = px as f64 / win as f64 * 2.0 - 1.0;
                    let g = [((y.d[k + 1] - y.d[k - 1]) * 0.5) as f64, ((y.d[k + win] - y.d[k - win]) * 0.5) as f64];
                    let yv = y.d[k] as f64;
                    for (a, &j) in others.iter().enumerate() {
                        let x = cur[j].d[k] as f64;
                        xs[3 * a] = x;
                        xs[3 * a + 1] = x * u;
                        xs[3 * a + 2] = x * v;
                    }
                    let (xx, xg, xy, gg, gy, yy) = &mut acc;
                    for a in 0..m {
                        for b in a..m {
                            xx[a * m + b] += xs[a] * xs[b];
                        }
                        xg[a * 2] += xs[a] * g[0];
                        xg[a * 2 + 1] += xs[a] * g[1];
                        xy[a] += xs[a] * yv;
                    }
                    gg[0] += g[0] * g[0];
                    gg[1] += g[0] * g[1];
                    gg[2] += g[1] * g[1];
                    gy[0] += g[0] * yv;
                    gy[1] += g[1] * yv;
                    *yy += yv * yv;
                }
                acc
            }).reduce(zero, |mut a, b| {
                a.0.iter_mut().zip(&b.0).for_each(|(p, q)| *p += q);
                a.1.iter_mut().zip(&b.1).for_each(|(p, q)| *p += q);
                a.2.iter_mut().zip(&b.2).for_each(|(p, q)| *p += q);
                (0..3).for_each(|k| a.3[k] += b.3[k]);
                (0..2).for_each(|k| a.4[k] += b.4[k]);
                a.5 += b.5;
                a
            });
            // Schur complement over the mix weights
            let a: Vec<Vec<f64>> = (0..m).map(|r| (0..m).map(|c| xx[r.min(c) * m + r.max(c)]).collect()).collect();
            let wy = solve_small(a.clone(), xy.clone());
            let (xg0, xg1): (Vec<f64>, Vec<f64>) = (0..m).map(|r| (xg[r * 2], xg[r * 2 + 1])).unzip();
            let wg0 = solve_small(a.clone(), xg0.clone());
            let wg1 = solve_small(a, xg1.clone());
            let d = |u: &[f64], v: &[f64]| u.iter().zip(v).map(|(a, b)| a * b).sum::<f64>();
            let h = [gg[0] - d(&xg0, &wg0), gg[1] - d(&xg0, &wg1), gg[2] - d(&xg1, &wg1)];
            let g = [gy[0] - d(&xg0, &wy), gy[1] - d(&xg1, &wy)];
            let det = h[0] * h[2] - h[1] * h[1];
            if det <= 1e-20 {
                continue;
            }
            // minimise |y + G d - X w|^2  ->  d = -H^-1 g, over-relaxed (Gauss–Seidel creeps along the
            // joint valley otherwise), at most 1 px per step
            let dx = -(h[2] * g[0] - h[1] * g[1]) / det * 1.6;
            let dy = -(h[0] * g[1] - h[1] * g[0]) / det * 1.6;
            let step = [(dx as f32).clamp(-1.0, 1.0), (dy as f32).clamp(-1.0, 1.0)];
            shift[i] = [shift[i][0] + step[0], shift[i][1] + step[1]];
            fit[i] = (d(&xy, &wy) / yy.max(1e-30)) as f32;
            moved = moved.max(step[0].abs()).max(step[1].abs());
            cur[i] = prep(&windows[i], shift[i]);
        }
        let s0 = shift[0];
        if s0 != [0.0; 2] {
            shift.iter_mut().for_each(|s| *s = [s[0] - s0[0], s[1] - s0[1]]);
            cur = windows.iter().zip(shift.iter()).map(|(w, s)| prep(w, *s)).collect();
        }
        if moved < 0.004 {
            break;
        }
    }
}

impl Shot {
    fn from_linear(name: String, w: usize, h: usize, rgb: &[[f32; 3]], win: usize) -> (Shot, Field) {
        let lum = lum_of(rgb);
        let window = align_window(&lum, w, h, win);
        let lum_grid = dsp::block_mean(&Field::from_vec(w, h, lum), GRID);
        let thumb = small_thumb(w, h, rgb, 160);
        let lin = rgb.par_iter().map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16)).collect();
        (Shot { name, lin, w, shift: [0.0; 2], align_conf: 0.0, lum_grid, thumb }, window)
    }
}

fn align_win(w: usize, h: usize) -> usize {
    (w.min(h).saturating_sub(2 * ALIGN_MAX) / 2 * 2).min(512)
}

/// Align the shots and build the stack's `Photo`: the mean of the aligned shots, an evenly lit view
/// used for auto-crop, thumbnail and mean colour.
fn finish_stack(mut shots: Vec<Shot>, windows: Vec<Field>, w: usize, h: usize) -> (Photo, Stack) {
    // With 3 shots the others can't reproduce a shot (that needs 3 *other* lights), and correlating
    // differently lit shots directly is biased by more than tripod jitter: trust the tripod instead.
    let win = align_win(w, h);
    if shots.len() >= 4 && win >= 128 {
        for (s, (sh, fit)) in shots.iter_mut().zip(align(&windows, win)) {
            // poor fit = the model doesn't hold here (glossy, moving subject); better left alone
            (s.shift, s.align_conf) = if fit > 0.5 && sh[0].abs().max(sh[1].abs()) <= ALIGN_MAX as f32 { (sh, fit) } else { ([0.0; 2], fit) };
        }
    }
    shots[0].align_conf = 1.0;
    let mut sum = vec![[0f32; 3]; w * h];
    let k = 1.0 / (shots.len() as f32 * 65535.0);
    for s in &shots {
        let (sx, sy) = (s.shift[0].round() as isize, s.shift[1].round() as isize);
        sum.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            let yy = (y as isize + sy).clamp(0, h as isize - 1) as usize;
            for (x, acc) in row.iter_mut().enumerate() {
                let xx = (x as isize + sx).clamp(0, w as isize - 1) as usize;
                let p = s.lin[yy * w + xx];
                for c in 0..3 {
                    acc[c] += p[c] as f32 * k;
                }
            }
        });
    }
    (pipeline::photo_from_linear(w, h, sum), Stack { shots })
}

/// Load and align a multi-light stack (shot 0 is the reference frame).
pub fn load_stack(paths: &[PathBuf]) -> Result<(Photo, Stack)> {
    ensure!(paths.len() >= 3, "multi-light capture needs at least 3 photos (got {})", paths.len());
    ensure!(paths.len() <= MAX_SHOTS, "at most {MAX_SHOTS} photos per multi-light capture");
    let (mut shots, mut windows) = (vec![], vec![]);
    let (mut w0, mut h0) = (0, 0);
    for (k, path) in paths.iter().enumerate() {
        let (w, h, rgb) = pipeline::load_linear(path)?;
        let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        if k == 0 {
            (w0, h0) = (w, h);
        }
        ensure!((w, h) == (w0, h0), "{name} is {w}×{h} but the first photo is {w0}×{h0}; all shots must come from the same fixed camera");
        ensure!(w.min(h) >= 256, "{name} is too small ({w}×{h})");
        let (s, win) = Shot::from_linear(name, w, h, &rgb, align_win(w, h));
        shots.push(s);
        windows.push(win);
    }
    Ok(finish_stack(shots, windows, w0, h0))
}

/// full x full linear crop of a shot at (x0, y0) in shot-0 coordinates (bilinear for the sub-pixel shift).
fn crop_shot(s: &Shot, h: usize, x0: usize, y0: usize, full: usize) -> Vec<[f32; 3]> {
    let w = s.w;
    let get = |x: usize, y: usize| s.lin[y * w + x];
    (0..full * full).into_par_iter().map(|i| {
        let fx = (x0 + i % full) as f32 + s.shift[0];
        let fy = (y0 + i / full) as f32 + s.shift[1];
        let fx = fx.clamp(0.0, (w - 1) as f32);
        let fy = fy.clamp(0.0, (h - 1) as f32);
        let (ix, iy) = ((fx as usize).min(w - 2), (fy as usize).min(h - 2));
        let (tx, ty) = (fx - ix as f32, fy - iy as f32);
        let (a, b, c, d) = (get(ix, iy), get(ix + 1, iy), get(ix, iy + 1), get(ix + 1, iy + 1));
        [0, 1, 2].map(|k| {
            let top = a[k] as f32 * (1.0 - tx) + b[k] as f32 * tx;
            let bot = c[k] as f32 * (1.0 - tx) + d[k] as f32 * tx;
            (top * (1.0 - ty) + bot * ty) / 65535.0
        })
    }).collect()
}

// ------------------------------------------------------------------ the per-pixel solve

/// Light vector for flat-fielded images. Each shot is divided by its own blurred luminance, which
/// cancels lamp falloff and intensity; on a flat-on-average sample that scales shot i by 1/L_z,i, so
/// the effective light is L / L_z = (cot(el) cos(az), cot(el) sin(az), 1). Image coords: x right, y down.
pub fn light_vec(az_deg: f32, el_deg: f32) -> [f32; 3] {
    let (a, e) = (az_deg.to_radians(), el_deg.clamp(5.0, 89.0).to_radians());
    let k = e.cos() / e.sin();
    [k * a.cos(), k * a.sin(), 1.0]
}

/// Interleaved samples: `j[px * n + i]` = flat-fielded luminance of shot i, plus a keep mask per pixel.
pub struct Samples {
    pub n: usize,
    pub j: Vec<f32>,
    pub keep: Vec<u16>,
}

/// Rejection: clipped samples first, then the darkest while they look like shadow and the brightest
/// while they look like a highlight. Never below 3 samples.
fn keep_mask(s: &[f32], sat: u16) -> u16 {
    let n = s.len();
    let mut mask: u16 = ((1u32 << n) - 1) as u16;
    let mut kept = n;
    for i in 0..n {
        if sat >> i & 1 == 1 && kept > 3 {
            mask &= !(1 << i);
            kept -= 1;
        }
    }
    let mut idx: Vec<usize> = (0..n).collect();
    idx.sort_by(|&a, &b| s[a].total_cmp(&s[b]));
    let med = if n % 2 == 1 { s[idx[n / 2]] } else { 0.5 * (s[idx[n / 2 - 1]] + s[idx[n / 2]]) };
    for &i in &idx {
        if kept <= 3 || s[i] >= SHADOW * med {
            break;
        }
        if mask >> i & 1 == 1 {
            mask &= !(1 << i);
            kept -= 1;
        }
    }
    for &i in idx.iter().rev() {
        if kept <= 3 || s[i] <= HIGHLIGHT * med {
            break;
        }
        if mask >> i & 1 == 1 {
            mask &= !(1 << i);
            kept -= 1;
        }
    }
    mask
}

impl Samples {
    pub fn new(n: usize, j: Vec<f32>, sat: &[u16]) -> Self {
        let keep = j.par_chunks(n).zip(sat).map(|(s, &m)| keep_mask(s, m)).collect();
        Samples { n, j, keep }
    }
}

fn inv3(m: [[f32; 3]; 3]) -> Option<[[f32; 3]; 3]> {
    let [[a, b, c], [d, e, f], [g, h, i]] = m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if det.abs() < 1e-6 {
        return None;
    }
    let k = 1.0 / det;
    Some([
        [(e * i - f * h) * k, (c * h - b * i) * k, (b * f - c * e) * k],
        [(f * g - d * i) * k, (a * i - c * g) * k, (c * d - a * f) * k],
        [(d * h - e * g) * k, (b * g - a * h) * k, (a * e - b * d) * k],
    ])
}

/// (sum l l^T)^-1 for every keep mask (n <= 12, so at most 4096 entries).
fn inverse_table(l: &[[f32; 3]]) -> Vec<Option<[[f32; 3]; 3]>> {
    (0..1usize << l.len()).map(|mask| {
        if (mask as u32).count_ones() < 3 {
            return None;
        }
        let mut m = [[0f32; 3]; 3];
        for (i, v) in l.iter().enumerate() {
            if mask >> i & 1 == 1 {
                for r in 0..3 {
                    for c in 0..3 {
                        m[r][c] += v[r] * v[c];
                    }
                }
            }
        }
        inv3(m)
    }).collect()
}

/// Least-squares albedo * normal for every pixel. Returns b, plus (sum r^2, sum s^2, samples) over
/// pixels that kept 4+ samples (with exactly 3 the fit is exact and says nothing).
pub fn solve(s: &Samples, l: &[[f32; 3]]) -> (Vec<[f32; 3]>, f64, f64, usize) {
    let n = s.n;
    let inv = inverse_table(l);
    let out: Vec<([f32; 3], f32, f32, u32)> = s.j.par_chunks(n).zip(&s.keep).map(|(js, &mask)| {
        let Some(a) = inv[mask as usize] else {
            let m = js.iter().sum::<f32>() / n as f32;
            return ([0.0, 0.0, m], 0.0, 0.0, 0);
        };
        let mut rhs = [0f32; 3];
        for i in 0..n {
            if mask >> i & 1 == 1 {
                for c in 0..3 {
                    rhs[c] += js[i] * l[i][c];
                }
            }
        }
        let b = [0, 1, 2].map(|r| a[r][0] * rhs[0] + a[r][1] * rhs[1] + a[r][2] * rhs[2]);
        if mask.count_ones() < 4 {
            return (b, 0.0, 0.0, 0);
        }
        let (mut r2, mut s2) = (0f32, 0f32);
        for i in 0..n {
            if mask >> i & 1 == 1 {
                let r = js[i] - (b[0] * l[i][0] + b[1] * l[i][1] + b[2] * l[i][2]);
                r2 += r * r;
                s2 += js[i] * js[i];
            }
        }
        (b, r2, s2, mask.count_ones())
    }).collect();
    let (mut r2, mut s2, mut cnt) = (0f64, 0f64, 0usize);
    for o in &out {
        r2 += o.1 as f64;
        s2 += o.2 as f64;
        cnt += o.3 as usize;
    }
    (out.into_iter().map(|o| o.0).collect(), r2, s2, cnt)
}

fn rel_residual(r2: f64, s2: f64) -> f32 {
    (r2 / s2.max(1e-30)).sqrt() as f32
}

/// Alternate: fix normals, re-fit each free light by least squares, repeat. Azimuth and the relative
/// lamp heights come out of the fit; the overall height can't (a uniformly lower lamp looks exactly
/// like proportionally deeper relief), so unless some lights are set by hand, the free lights'
/// mean height is pinned to `elev` (the "light height" setting).
pub fn refine_lights(s: &Samples, lights: &mut [[f32; 2]], free: &[bool], elev: f32, iters: usize) {
    let n = s.n;
    if n < 4 || !free.iter().any(|&f| f) {
        return;
    }
    let pinned = free.iter().any(|&f| !f);
    for _ in 0..iters {
        let lv: Vec<[f32; 3]> = lights.iter().map(|l| light_vec(l[0], l[1])).collect();
        let (b, ..) = solve(s, &lv);
        let mut cots = vec![0f64; n];
        for i in 0..n {
            if !free[i] {
                continue;
            }
            // with l_z fixed at 1: (j - b_z) ≈ b_x l_x + b_y l_y  ->  2x2 normal equations
            let (mut axx, mut axy, mut ayy, mut rx, mut ry) = (0f64, 0f64, 0f64, 0f64, 0f64);
            for (px, bb) in b.iter().enumerate() {
                if s.keep[px] >> i & 1 == 0 {
                    continue;
                }
                let t = (s.j[px * n + i] - bb[2]) as f64;
                let (x, y) = (bb[0] as f64, bb[1] as f64);
                axx += x * x;
                axy += x * y;
                ayy += y * y;
                rx += x * t;
                ry += y * t;
            }
            let det = axx * ayy - axy * axy;
            if det.abs() < 1e-12 {
                cots[i] = 1.0 / (lights[i][1] as f64).to_radians().tan();
                continue;
            }
            let lx = (ayy * rx - axy * ry) / det;
            let ly = (axx * ry - axy * rx) / det;
            lights[i][0] = (ly.atan2(lx) as f32).to_degrees().rem_euclid(360.0);
            cots[i] = lx.hypot(ly).clamp(0.18, 5.7); // 10..80 deg
        }
        let k = if pinned {
            1.0
        } else {
            let lm = (0..n).filter(|&i| free[i]).map(|i| cots[i].ln()).sum::<f64>() / free.iter().filter(|&&f| f).count() as f64;
            lm.exp() * (elev as f64).to_radians().tan()
        };
        for i in 0..n {
            if free[i] {
                lights[i][1] = ((1.0 / (cots[i] / k)).atan() as f32).to_degrees().clamp(10.0, 80.0);
            }
        }
    }
}

/// Frankot–Chellappa: the periodic height whose gradient is closest (least squares) to (p, q),
/// with an extra real frequency response applied (high-pass / denoise).
pub fn frankot_chellappa(p: &Field, q: &Field, resp: impl Fn(f32, f32) -> f32 + Sync) -> Field {
    let n = p.w;
    let sp = dsp::fft2(p);
    let sq = dsp::fft2(q);
    let mut h = vec![C::new(0.0, 0.0); n * n];
    h.par_chunks_mut(n).enumerate().for_each(|(y, row)| {
        let fy = dsp::freq(y, n);
        for x in 0..n {
            let fx = dsp::freq(x, n);
            let r2 = fx * fx + fy * fy;
            if r2 == 0.0 {
                continue;
            }
            // P = i 2pi fx H, Q = i 2pi fy H  ->  H = -i (fx P + fy Q) / (2 pi r^2)
            let num = sp[y * n + x] * fx + sq[y * n + x] * fy;
            row[x] = C::new(num.im, -num.re) / (2.0 * PI * r2) * resp(fx, fy);
        }
    });
    dsp::ifft2_real(h, n, n)
}

// ------------------------------------------------------------------ stage A (per crop)

pub struct Solve {
    /// seamless slopes dh/dx, dh/dy (height in source pixels per pixel), t x t
    pub p: Field,
    pub q: Field,
    /// log albedo detail, seamless, zero mean
    pub resid: Field,
    /// per-shot log shading detail (seamless), for the re-render match
    pub g_shots: Vec<Field>,
    /// [azimuth the light comes from, elevation] in degrees, as used / as detected
    pub lights: Vec<[f32; 2]>,
    pub detected: Vec<[f32; 2]>,
    /// lamp side of each detected light came from a reliable cue (not a guess)
    pub sure: Vec<bool>,
    /// relative RMS misfit of the Lambertian model over kept samples (None with only 3 photos)
    pub residual: Option<f32>,
    /// fraction of samples rejected as shadow / highlight / clipped
    pub rejected: f32,
}

fn box_down(f: &Field, k: usize) -> Field {
    if k <= 1 { f.clone() } else { dsp::block_mean(f, k) }
}

/// Lamp-side cue: brightness falloff of the shot relative to the stack mean, over the whole frame.
/// Returns (direction the brightness increases towards, total log change across the frame).
fn falloff_dir(st: &Stack, i: usize) -> (f32, f32) {
    let n = st.shots.len() as f32;
    let g0 = &st.shots[0].lum_grid;
    let mean = Field::from_vec(g0.w, g0.h, (0..g0.d.len()).map(|k| st.shots.iter().map(|s| s.lum_grid.d[k]).sum::<f32>() / n).collect());
    let r = st.shots[i].lum_grid.zip(&mean, |a, b| (a.max(1e-5) / b.max(1e-5)).ln());
    let r = dsp::blur_reflect(&r, 3.0);
    let (mut gx, mut gy, mut c) = (0f64, 0f64, 0f64);
    for y in 1..r.h.saturating_sub(1) {
        for x in 1..r.w.saturating_sub(1) {
            gx += ((r.d[y * r.w + x + 1] - r.d[y * r.w + x - 1]) * 0.5) as f64;
            gy += ((r.d[(y + 1) * r.w + x] - r.d[(y - 1) * r.w + x]) * 0.5) as f64;
            c += 1.0;
        }
    }
    let (gx, gy) = (gx / c.max(1.0), gy / c.max(1.0));
    ((gy.atan2(gx) as f32).to_degrees(), (gx.hypot(gy) * r.w.max(r.h) as f64) as f32)
}

fn ang_diff(a: f32, b: f32) -> f32 {
    ((a - b + 180.0).rem_euclid(360.0) - 180.0).abs()
}

pub fn stage_a(photo: &Photo, st: &Stack, p: &Params) -> StageA {
    let n = st.shots.len();
    let (t, ov, full, x0, y0) = pipeline::crop_geom(photo.w, photo.h, p);
    let npx = full * full;
    let crops: Vec<Vec<[f32; 3]>> = st.shots.iter().map(|s| crop_shot(s, photo.h, x0, y0, full)).collect();
    let lums: Vec<Field> = crops.iter().map(|c| Field::from_vec(full, full, lum_of(c).into_iter().map(|v| v.max(1e-5)).collect())).collect();
    let illums: Vec<Field> = lums.iter().map(|l| dsp::blur_reflect(l, full as f32 / 10.0)).collect();

    // per-shot log shading detail (as in the single-photo stage A)
    let g_shots: Vec<Field> = lums.iter().zip(&illums).map(|(l, il)| {
        let g = l.zip(il, |a, b| (a / b).ln());
        let gl = dsp::blur_reflect(&g, full as f32 / 10.0);
        let mut g = pipeline::seamless(&g.zip(&gl, |a, b| a - b), t, ov);
        g.sub_mean();
        g
    }).collect();
    let mut pow_sum = vec![0f32; t * t];
    let mut axes = vec![];
    for g in &g_shots {
        let pw: Vec<f32> = dsp::fft2(&dsp::blur_wrap(g, 1.0)).par_iter().map(|c| c.norm_sqr()).collect();
        axes.push(pipeline::light_axis(&pw, t));
        pow_sum.par_iter_mut().zip(&pw).for_each(|(a, b)| *a += b);
    }
    let period = pipeline::grain_period(&pow_sum, t);

    // ---- light directions: shading anisotropy gives the axis, lamp falloff picks the end
    let mut detected = vec![[0f32; 2]; n];
    let mut sure = vec![false; n];
    for i in 0..n {
        let (phi, aniso) = axes[i];
        let (fdir, fmag) = falloff_dir(st, i);
        let axis = phi.to_degrees();
        let az = if aniso < 0.06 && fmag > FALLOFF_MIN {
            fdir
        } else if fmag > FALLOFF_MIN {
            if ang_diff(axis, fdir) <= 90.0 { axis } else { axis + 180.0 }
        } else {
            axis
        };
        detected[i] = [az.rem_euclid(360.0), p.ps_elev];
        sure[i] = fmag > FALLOFF_MIN;
    }
    let ov_of = |i: usize| p.shot_lights.get(i).copied().flatten();
    let free: Vec<bool> = (0..n).map(|i| ov_of(i).is_none()).collect();
    let mut lights: Vec<[f32; 2]> = (0..n).map(|i| ov_of(i).unwrap_or(detected[i])).collect();

    // ---- flat-fielded samples
    let mut j = vec![0f32; npx * n];
    let mut sat = vec![0u16; npx];
    j.par_chunks_mut(n).zip(sat.par_iter_mut()).enumerate().for_each(|(px, (js, sm))| {
        for i in 0..n {
            js[i] = lums[i].d[px] / illums[i].d[px];
            if crops[i][px].iter().any(|&v| v >= SATURATED) {
                *sm |= 1 << i;
            }
        }
    });

    // ---- coarse level: resolve lamp sides by fit quality, then refine azimuths
    let k = (full / 320).max(1);
    let (cw, ch) = (full / k, full / k);
    let coarse = {
        let mut cj = vec![0f32; cw * ch * n];
        let mut csat = vec![0u16; cw * ch];
        for i in 0..n {
            let f = box_down(&Field::from_vec(full, full, (0..npx).map(|px| j[px * n + i]).collect()), k);
            for (px, v) in f.d.iter().enumerate() {
                cj[px * n + i] = *v;
            }
            let fs = box_down(&Field::from_vec(full, full, sat.iter().map(|m| (m >> i & 1) as f32).collect()), k);
            for (px, v) in fs.d.iter().enumerate() {
                if *v > 0.5 {
                    csat[px] |= 1 << i;
                }
            }
        }
        Samples::new(n, cj, &csat)
    };
    let fit = |ls: &[[f32; 2]]| {
        let lv: Vec<[f32; 3]> = ls.iter().map(|l| light_vec(l[0], l[1])).collect();
        let (_, r2, s2, _) = solve(&coarse, &lv);
        rel_residual(r2, s2)
    };
    let unsure: Vec<usize> = (0..n).filter(|&i| free[i] && !sure[i]).collect();
    if n >= 4 && !unsure.is_empty() && unsure.len() <= 10 {
        // try every flip of the uncertain lamp sides; the Lambertian fit is clearly worse when one is wrong
        let mut best = (f32::MAX, 0usize);
        for combo in 0..1usize << unsure.len() {
            let mut ls = lights.clone();
            for (b, &i) in unsure.iter().enumerate() {
                if combo >> b & 1 == 1 {
                    ls[i][0] += 180.0;
                }
            }
            let r = fit(&ls);
            if r < best.0 - 1e-6 {
                best = (r, combo);
            }
        }
        for (b, &i) in unsure.iter().enumerate() {
            if best.1 >> b & 1 == 1 {
                lights[i][0] = (lights[i][0] + 180.0).rem_euclid(360.0);
            }
        }
    }
    refine_lights(&coarse, &mut lights, &free, p.ps_elev, 8);
    for i in 0..n {
        if free[i] {
            detected[i] = lights[i];
        }
    }

    // ---- full-resolution solve
    let samples = Samples::new(n, j, &sat);
    let lv: Vec<[f32; 3]> = lights.iter().map(|l| light_vec(l[0], l[1])).collect();
    let (b, r2, s2, cnt) = solve(&samples, &lv);
    let residual = (cnt > 0).then(|| rel_residual(r2, s2));
    let kept: usize = samples.keep.par_iter().map(|m| m.count_ones() as usize).sum();
    let rejected = 1.0 - kept as f32 / (npx * n) as f32;

    let mut pf = Field::new(full, full);
    let mut qf = Field::new(full, full);
    let mut alb = vec![[0f32; 3]; npx];
    let mut alum = Field::new(full, full);
    pf.d.par_iter_mut().zip(qf.d.par_iter_mut()).zip(alb.par_iter_mut()).zip(alum.d.par_iter_mut()).enumerate()
        .for_each(|(px, (((pv, qv), al), lu))| {
            let bb = b[px];
            let len = (bb[0] * bb[0] + bb[1] * bb[1] + bb[2] * bb[2]).sqrt().max(1e-6);
            // clamp to <= ~80 deg tilt: anything steeper is a failed pixel, not a surface
            let bz = bb[2].max(0.18 * len);
            *pv = -bb[0] / bz;
            *qv = -bb[1] / bz;
            let nn = [bb[0] / len, bb[1] / len, bz / len];
            // per-channel albedo against the solved shading
            let (mut num, mut den) = ([0f32; 3], 0f32);
            let mask = samples.keep[px];
            for i in 0..n {
                if mask >> i & 1 == 1 {
                    let s = nn[0] * lv[i][0] + nn[1] * lv[i][1] + nn[2] * lv[i][2];
                    for c in 0..3 {
                        num[c] += crops[i][px][c] / illums[i].d[px] * s;
                    }
                    den += s * s;
                }
            }
            *al = num.map(|v| (v / den.max(1e-6)).max(1e-5));
            *lu = (al[0] * LUMA[0] + al[1] * LUMA[1] + al[2] * LUMA[2]).max(1e-5);
        });
    drop(crops);

    let mut ps = pipeline::seamless(&{ let mut f = pf; f.sub_mean(); f }, t, ov);
    let mut qs = pipeline::seamless(&{ let mut f = qf; f.sub_mean(); f }, t, ov);
    ps.sub_mean();
    qs.sub_mean();

    let any_override = free.iter().any(|&f| !f);
    if !any_override && !sure.iter().any(|&s| s) {
        // no cue for which way is up: embossed grain = plateaus with narrow grooves -> negative skew
        let h = frankot_chellappa(&ps, &qs, |_, _| 1.0);
        if pipeline::skew(&h) > 0.0 {
            ps = ps.map(|v| -v);
            qs = qs.map(|v| -v);
            for i in 0..n {
                lights[i][0] = (lights[i][0] + 180.0).rem_euclid(360.0);
                detected[i][0] = lights[i][0];
            }
        }
    }

    let lr = alum.map(|v| v.ln());
    let lrl = dsp::blur_reflect(&lr, full as f32 / 10.0);
    let mut resid = pipeline::seamless(&lr.zip(&lrl, |a, b| a - b), t, ov);
    resid.sub_mean();
    let chroma = pipeline::chroma_fields(&alb, &alum, t, ov);

    let mut g = Field::new(t, t);
    for gs in &g_shots {
        g.d.par_iter_mut().zip(&gs.d).for_each(|(a, b)| *a += b / n as f32);
    }
    let aniso = axes.iter().map(|a| a.1).sum::<f32>() / n as f32;
    let phi = (lights[0][0].to_radians() + PI).rem_euclid(2.0 * PI);
    StageA {
        t, g, chroma, period, phi, aniso, side: 1.0, crop_px: full,
        ps: Some(Solve { p: ps, q: qs, resid, g_shots, lights, detected, sure, residual, rejected }),
        grid: None,
    }
}

// ------------------------------------------------------------------ stage B

/// Shading of a height field (source-pixel units) under each flat-fielded light, as log detail.
fn rerender_corr(h: &Field, s: &Solve) -> f32 {
    let n = h.w;
    let mut tot = 0f64;
    for (g, l) in s.g_shots.iter().zip(&s.lights) {
        let lv = light_vec(l[0], l[1]);
        let mut sh = Field::new(n, n);
        sh.d.par_chunks_mut(n).enumerate().for_each(|(y, row)| {
            let y = y as isize;
            for x in 0..n as isize {
                let hx = (h.at_wrap(x + 1, y) - h.at_wrap(x - 1, y)) * 0.5;
                let hy = (h.at_wrap(x, y + 1) - h.at_wrap(x, y - 1)) * 0.5;
                let v = (-hx * lv[0] - hy * lv[1] + lv[2]) / (hx * hx + hy * hy + 1.0).sqrt();
                row[x as usize] = v.max(0.05).ln();
            }
        });
        sh.sub_mean();
        let gs: f64 = g.d.iter().zip(&sh.d).map(|(&a, &b)| (a * b) as f64).sum();
        let gg: f64 = g.d.iter().map(|&a| (a * a) as f64).sum();
        let ss: f64 = sh.d.iter().map(|&b| (b * b) as f64).sum();
        tot += gs / (gg * ss).sqrt().max(1e-20);
    }
    (tot / s.g_shots.len().max(1) as f64) as f32
}

pub fn stage_b(a: &StageA, s: &Solve, p: &Params) -> StageB {
    // same band as the single-photo path: drop relief broader than ~4 grains (lamp-distance bias lives
    // there), and the user's denoise blur
    let f0 = 1.0 / (a.period * 4.0);
    let dn = dsp::gauss_resp(p.denoise);
    let mut h = frankot_chellappa(&s.p, &s.q, |fx, fy| (1.0 - (-(fx * fx + fy * fy) / (f0 * f0)).exp()) * dn(fx, fy));
    h.sub_mean();
    let match_corr = rerender_corr(&h, s);
    let std = h.std();
    h.normalize_std();
    if p.flip_height {
        h = h.map(|v| -v);
    }
    StageB { h, resid: s.resid.clone(), light_from_deg: s.lights[0][0], match_corr, h_std_px: Some(std) }
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    /// Band-limited "pebbled" height field (periodic n x n), unit-free, plus a mild albedo pattern.
    fn synth_height(n: usize, period: f32, seed: u64) -> Field {
        let mut st = seed;
        let mut rnd = move || {
            st ^= st << 13;
            st ^= st >> 7;
            st ^= st << 17;
            (st >> 11) as f32 / (1u64 << 53) as f32
        };
        let noise = Field::from_vec(n, n, (0..n * n).map(|_| rnd() - 0.5).collect());
        let mut s = dsp::fft2(&noise);
        let f0 = 1.0 / period;
        dsp::apply_response(&mut s, n, n, |fx, fy| {
            let r = (fx * fx + fy * fy).sqrt();
            (-((r - f0) / (0.35 * f0)).powi(2)).exp()
        });
        let mut h = dsp::ifft2_real(s, n, n);
        h.normalize_std();
        // plateaus with grooves, like pebbled leather
        h.map(|v| -(-(v + 0.4)).exp())
    }

    fn grad(h: &Field) -> (Field, Field) {
        // spectral derivative: exact for the band-limited field
        let n = h.w;
        let s = dsp::fft2(h);
        let mk = |ax: usize| {
            let mut d = s.clone();
            d.par_chunks_mut(n).enumerate().for_each(|(y, row)| {
                for (x, c) in row.iter_mut().enumerate() {
                    let f = if ax == 0 { dsp::freq(x, n) } else { dsp::freq(y, n) };
                    *c *= C::new(0.0, 2.0 * PI * f);
                }
            });
            dsp::ifft2_real(d, n, n)
        };
        (mk(0), mk(1))
    }

    fn angle_err_deg(p: &Field, q: &Field, tp: &Field, tq: &Field, margin: usize) -> (f32, f32) {
        let n = p.w;
        let mut errs = vec![];
        for y in margin..n - margin {
            for x in margin..n - margin {
                let i = y * n + x;
                let a = [-p.d[i], -q.d[i], 1.0];
                let b = [-tp.d[i], -tq.d[i], 1.0];
                let la = (a[0] * a[0] + a[1] * a[1] + 1.0).sqrt();
                let lb = (b[0] * b[0] + b[1] * b[1] + 1.0).sqrt();
                let c = ((a[0] * b[0] + a[1] * b[1] + 1.0) / (la * lb)).clamp(-1.0, 1.0);
                errs.push(c.acos().to_degrees());
            }
        }
        let mean = errs.iter().sum::<f32>() / errs.len() as f32;
        errs.sort_by(f32::total_cmp);
        (mean, errs[errs.len() * 95 / 100])
    }

    /// Lambert render as in preview.rs (max(0, n.l) * albedo), lamp at finite distance (falloff and a
    /// slowly varying direction across the frame), returned as linear RGB.
    fn render(h: &Field, alb: &Field, az: f32, el: f32, dist_px: f32, shift: [isize; 2]) -> Vec<[f32; 3]> {
        let n = h.w;
        let (tp, tq) = grad(h);
        let (a, e) = (az.to_radians(), el.to_radians());
        let c = n as f32 / 2.0;
        let lamp = [c + dist_px * e.cos() * a.cos(), c + dist_px * e.cos() * a.sin(), dist_px * e.sin()];
        (0..n * n).map(|i| {
            // shot content moved by `shift`: pixel (x, y) shows the surface at (x - sx, y - sy)
            let x = (i % n) as isize - shift[0];
            let y = (i / n) as isize - shift[1];
            let k = y.rem_euclid(n as isize) as usize * n + x.rem_euclid(n as isize) as usize;
            let (px, py) = ((i % n) as f32, (i / n) as f32);
            let d = [lamp[0] - px, lamp[1] - py, lamp[2]];
            let dl = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            let l = d.map(|v| v / dl);
            let nl = (-tp.d[k] * l[0] - tq.d[k] * l[1] + l[2]) / (tp.d[k].powi(2) + tq.d[k].powi(2) + 1.0).sqrt();
            let v = 0.35 * nl.max(0.0) * alb.d[k] * (dist_px / dl).powi(2);
            [v * 1.05, v, v * 0.9]
        }).collect()
    }

    fn scene(n: usize) -> (Field, Field) {
        let mut h = synth_height(n, 18.0, 7);
        // ~25 deg RMS tilt
        let (tp, tq) = grad(&h);
        let rms = (tp.d.iter().zip(&tq.d).map(|(a, b)| (a * a + b * b) as f64).sum::<f64>() / (n * n) as f64).sqrt() as f32;
        let k = 25f32.to_radians().tan() / rms;
        h = h.map(|v| v * k);
        let mut sp = synth_height(n, 60.0, 99);
        sp.normalize_std();
        let alb = sp.map(|v| (0.15 * v).exp());
        (h, alb)
    }

    #[test]
    fn core_solve_recovers_normals() {
        let n = 384;
        let (h, alb) = scene(n);
        let (tp, tq) = grad(&h);
        let lights = [[0.0f32, 45.0], [90.0, 45.0], [180.0, 45.0], [270.0, 45.0]];
        let imgs: Vec<Vec<[f32; 3]>> = lights.iter().map(|l| render(&h, &alb, l[0], l[1], 1e7, [0, 0])).collect();
        let lum: Vec<Field> = imgs.iter().map(|c| Field::from_vec(n, n, lum_of(c).into_iter().map(|v| v.max(1e-5)).collect())).collect();
        // flat-field with the (periodic) mean, like stage A does with its blur
        let mut j = vec![0f32; n * n * 4];
        for i in 0..4 {
            let m = lum[i].mean();
            for px in 0..n * n {
                j[px * 4 + i] = lum[i].d[px] / m;
            }
        }
        let s = Samples::new(4, j, &vec![0; n * n]);
        let lv: Vec<[f32; 3]> = lights.iter().map(|l| light_vec(l[0], l[1])).collect();
        let (b, r2, s2, _) = solve(&s, &lv);
        let p = Field::from_vec(n, n, b.iter().map(|v| -v[0] / v[2]).collect());
        let q = Field::from_vec(n, n, b.iter().map(|v| -v[1] / v[2]).collect());
        let (e_ps, e95) = angle_err_deg(&p, &q, &tp, &tq, 0);
        let hi = frankot_chellappa(&p, &q, |_, _| 1.0);
        let (ip, iq) = grad(&hi);
        let (e_fc, _) = angle_err_deg(&ip, &iq, &tp, &tq, 0);
        let rej = 1.0 - s.keep.iter().map(|m| m.count_ones() as f32).sum::<f32>() / (n * n * 4) as f32;
        eprintln!("core: PS normals {e_ps:.2} deg (p95 {e95:.2}), after FC {e_fc:.2} deg, residual {:.3}, rejected {:.1}%",
            rel_residual(r2, s2), rej * 100.0);
        assert!(e_ps < 5.0 && e_fc < 5.0);
    }

    fn make_stack(imgs: &[Vec<[f32; 3]>], n: usize) -> (Photo, Stack) {
        let win = align_win(n, n);
        let (shots, windows): (Vec<Shot>, Vec<Field>) =
            imgs.iter().enumerate().map(|(k, rgb)| Shot::from_linear(format!("s{k}"), n, n, rgb, win)).unzip();
        finish_stack(shots, windows, n, n)
    }

    #[test]
    fn alignment_finds_jitter_across_lights() {
        let n = 640;
        let (h, alb) = scene(n);
        let shifts = [[0isize, 0isize], [3, -2], [-4, 1], [1, 5], [-1, -1]];
        // (lights, lamp distance, tolerance px): four at one height exactly 90° apart (the hardest
        // case: to first order, shifting shot i by a*(u_y, u_x) keeps the images consistent over a
        // uniform-colour surface; only shadows and colour detail pin it), and five mixed heights
        // with the lamp close enough to change direction across the frame
        let cases: [(&[[f32; 2]], f32, f32); 3] = [
            (&[[0.0, 45.0], [90.0, 45.0], [180.0, 45.0], [270.0, 45.0]], 1e7, 0.15),
            (&[[15.0, 40.0], [105.0, 45.0], [195.0, 40.0], [285.0, 45.0], [60.0, 30.0]], 3.0 * n as f32, 0.15),
            (&[[30.0, 45.0], [150.0, 45.0], [270.0, 45.0]], 1e7, 0.0),
        ];
        for (lights, dist, tol) in cases {
            let imgs: Vec<_> = lights.iter().zip(&shifts).map(|(l, &sh)| render(&h, &alb, l[0], l[1], dist, sh)).collect();
            let t0 = std::time::Instant::now();
            let (_, st) = make_stack(&imgs, n);
            eprintln!("stack of {} built in {} ms", lights.len(), t0.elapsed().as_millis());
            for (s, sh) in st.shots.iter().zip(&shifts) {
                eprintln!("align {} lights: true {sh:?} found [{:.2}, {:.2}] fit {:.3}", lights.len(), s.shift[0], s.shift[1], s.align_conf);
                if lights.len() >= 4 {
                    assert!((s.shift[0] - sh[0] as f32).abs() < tol && (s.shift[1] - sh[1] as f32).abs() < tol);
                } else {
                    assert_eq!(s.shift, [0.0, 0.0], "3 shots: no alignment");
                }
            }
        }
    }

    struct E2e {
        mean: f32,
        p95: f32,
        lights: Vec<[f32; 2]>,
        residual: Option<f32>,
    }

    /// Through the stack, stage A and stage B like the app does; compares the normals of the final
    /// height (absolute scale) with the truth inside the un-blended part of the tile.
    fn e2e(n: usize, lights: &[[f32; 2]], shifts: &[[isize; 2]], dist: f32, give: bool, elev: f32, perfect_align: bool) -> E2e {
        let (h, alb) = scene(n);
        let imgs: Vec<Vec<[f32; 3]>> = lights.iter().zip(shifts).map(|(l, s)| render(&h, &alb, l[0], l[1], dist, *s)).collect();
        let (photo, mut st) = make_stack(&imgs, n);
        if perfect_align {
            for (s, sh) in st.shots.iter_mut().zip(shifts) {
                s.shift = [sh[0] as f32, sh[1] as f32];
            }
        }
        let mut p = Params::new();
        p.crop = n * 4 / 5;
        p.overlap = 0.2;
        p.crop_x = 0;
        p.crop_y = 0;
        p.denoise = 0.0;
        p.ps_elev = elev;
        p.shot_lights = lights.iter().map(|l| give.then_some(*l)).collect();
        let a = stage_a(&photo, &st, &p);
        let s = a.ps.as_ref().unwrap();
        let b = pipeline::stage_b(&a, &p);
        // tile pixel (x, y) = crop pixel (x, y) for x, y >= ov
        let (t, ov) = (a.t, a.crop_px - a.t);
        let hs = b.h.map(|v| v * b.h_std_px.unwrap());
        let (rp, rq) = grad(&hs);
        // truth: its band sits well above the pipeline's high-pass, so compare against it directly
        let (gp, gq) = grad(&h);
        let crop = |f: &Field| Field::from_vec(t, t, (0..t * t).map(|i| f.d[(i / t) * n + i % t]).collect());
        let (tp, tq) = (crop(&gp), crop(&gq));
        let sub = |f: &Field| Field::from_vec(t - ov, t - ov, (0..(t - ov) * (t - ov)).map(|i| f.d[(ov + i / (t - ov)) * t + ov + i % (t - ov)]).collect());
        let (mean, p95) = angle_err_deg(&sub(&rp), &sub(&rq), &sub(&tp), &sub(&tq), 16);
        E2e { mean, p95, lights: s.lights.clone(), residual: s.residual }
    }

    /// End to end: lights auto-detected (lamp at a finite distance, so there is falloff to read),
    /// tripod jitter, attached shadows. The acceptance test for the feature: < 5 deg normal error.
    #[test]
    fn stack_end_to_end() {
        let lights = [[20.0f32, 45.0], [110.0, 45.0], [200.0, 45.0], [290.0, 45.0]];
        let shifts = [[0isize, 0isize], [2, -1], [-3, 2], [1, 3]];
        let r = e2e(640, &lights, &shifts, 4.0 * 640.0, false, 45.0, false);
        eprintln!("end to end: normal error {:.2} deg mean, {:.2} deg p95; lights {:?} (true {lights:?}); residual {:?}",
            r.mean, r.p95, r.lights, r.residual);
        for (d, t) in r.lights.iter().zip(&lights) {
            assert!(ang_diff(d[0], t[0]) < 6.0, "light {d:?} vs {t:?}");
        }
        assert!(r.mean < 5.0);
        // and with the lights set by hand
        let g = e2e(640, &lights, &shifts, 4.0 * 640.0, true, 45.0, false);
        eprintln!("end to end, lights given: {:.2} deg mean, {:.2} deg p95", g.mean, g.p95);
        assert!(g.mean < 5.0);
    }

    #[test]
    #[ignore]
    fn debug_e2e_variants() {
        let n = 768;
        let lights = [[15.0f32, 40.0], [105.0, 45.0], [195.0, 40.0], [285.0, 45.0], [60.0, 30.0]];
        let shifts = [[0isize, 0isize], [1, -2], [-2, 1], [2, 2], [-1, -1]];
        for (give, perfect, label) in [(false, false, "auto"), (false, true, "auto, perfect align"), (true, false, "lights given"), (true, true, "given + perfect align")] {
            let r = e2e(n, &lights, &shifts, 3.0 * n as f32, give, 45.0, perfect);
            eprintln!("{label:>24}: {:.2} deg mean, {:.2} p95, residual {:?}, lights {:?}", r.mean, r.p95, r.residual,
                r.lights.iter().map(|l| format!("{:.0}@{:.0}", l[0], l[1])).collect::<Vec<_>>());
        }
    }

    /// Writes a synthetic multi-light set (PNG, sRGB) for trying the CLI / UI:
    /// FLEXTEX_SYNTH_DIR=dir cargo test --release write_synthetic_set -- --ignored
    #[test]
    #[ignore]
    fn write_synthetic_set() {
        let Ok(dir) = std::env::var("FLEXTEX_SYNTH_DIR") else { return };
        let n = 1536;
        let (h, alb) = scene(n);
        let _ = std::fs::create_dir_all(&dir);
        let lights = [[15.0f32, 40.0], [105.0, 45.0], [195.0, 40.0], [285.0, 45.0], [60.0, 30.0]];
        let shifts = [[0isize, 0isize], [1, -2], [-2, 1], [2, 2], [-1, -1]];
        for (k, (l, sh)) in lights.iter().zip(&shifts).enumerate() {
            let rgb = render(&h, &alb, l[0], l[1], 3.0 * n as f32, *sh);
            let img = image::RgbImage::from_fn(n as u32, n as u32, |x, y| {
                let p = rgb[y as usize * n + x as usize];
                image::Rgb(p.map(|v| (pipeline::lin_to_srgb(v * 1.6) * 255.0 + 0.5) as u8))
            });
            img.save(format!("{dir}/shot_{k}_az{}.png", l[0])).unwrap();
        }
    }
}
