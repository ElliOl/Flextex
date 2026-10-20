//! Small 2D signal-processing toolkit: FFTs, Gaussian blurs, band-limited resizing.
//! Fields are row-major `Vec<f32>` with explicit width/height.

use rayon::prelude::*;
use rustfft::{num_complex::Complex32, FftPlanner};

pub type C = Complex32;

#[derive(Clone)]
pub struct Field {
    pub w: usize,
    pub h: usize,
    pub d: Vec<f32>,
}

impl Field {
    pub fn new(w: usize, h: usize) -> Self {
        Self { w, h, d: vec![0.0; w * h] }
    }
    pub fn from_vec(w: usize, h: usize, d: Vec<f32>) -> Self {
        assert_eq!(d.len(), w * h);
        Self { w, h, d }
    }
    pub fn mean(&self) -> f32 {
        (self.d.iter().map(|&v| v as f64).sum::<f64>() / self.d.len() as f64) as f32
    }
    pub fn std(&self) -> f32 {
        let m = self.mean() as f64;
        let v = self.d.iter().map(|&x| (x as f64 - m).powi(2)).sum::<f64>() / self.d.len() as f64;
        v.sqrt() as f32
    }
    pub fn map(&self, f: impl Fn(f32) -> f32 + Sync) -> Field {
        Field::from_vec(self.w, self.h, self.d.par_iter().map(|&v| f(v)).collect())
    }
    pub fn zip(&self, o: &Field, f: impl Fn(f32, f32) -> f32 + Sync) -> Field {
        Field::from_vec(self.w, self.h, self.d.par_iter().zip(&o.d).map(|(&a, &b)| f(a, b)).collect())
    }
    pub fn sub_mean(&mut self) {
        let m = self.mean();
        self.d.par_iter_mut().for_each(|v| *v -= m);
    }
    pub fn normalize_std(&mut self) {
        let s = self.std().max(1e-12);
        self.d.par_iter_mut().for_each(|v| *v /= s);
    }
    #[inline]
    pub fn at_wrap(&self, x: isize, y: isize) -> f32 {
        let xx = x.rem_euclid(self.w as isize) as usize;
        let yy = y.rem_euclid(self.h as isize) as usize;
        self.d[yy * self.w + xx]
    }
}

/// Cycles-per-pixel frequency of FFT bin `i` for length `n` (numpy.fft.fftfreq).
#[inline]
pub fn freq(i: usize, n: usize) -> f32 {
    if i < (n + 1) / 2 { i as f32 / n as f32 } else { (i as f32 - n as f32) / n as f32 }
}

fn fft_rows(data: &mut [C], w: usize, inverse: bool) {
    let mut planner = FftPlanner::<f32>::new();
    let fft = if inverse { planner.plan_fft_inverse(w) } else { planner.plan_fft_forward(w) };
    data.par_chunks_mut(w).for_each(|row| fft.process(row));
}

fn transpose(src: &[C], w: usize, h: usize) -> Vec<C> {
    let mut out = vec![C::new(0.0, 0.0); w * h];
    out.par_chunks_mut(h).enumerate().for_each(|(x, col)| {
        for y in 0..h {
            col[y] = src[y * w + x];
        }
    });
    out
}

/// Forward 2D FFT (unnormalised), result row-major w x h.
pub fn fft2(f: &Field) -> Vec<C> {
    let mut d: Vec<C> = f.d.iter().map(|&v| C::new(v, 0.0)).collect();
    fft2_inplace(&mut d, f.w, f.h, false);
    d
}

pub fn fft2_inplace(d: &mut Vec<C>, w: usize, h: usize, inverse: bool) {
    fft_rows(d, w, inverse);
    let mut t = transpose(d, w, h);
    fft_rows(&mut t, h, inverse);
    *d = transpose(&t, h, w);
}

/// Inverse 2D FFT returning the real part, normalised.
pub fn ifft2_real(mut s: Vec<C>, w: usize, h: usize) -> Field {
    fft2_inplace(&mut s, w, h, true);
    let k = 1.0 / (w * h) as f32;
    Field::from_vec(w, h, s.par_iter().map(|c| c.re * k).collect())
}

/// Apply a real frequency response `f(fx, fy)` to a spectrum in place.
pub fn apply_response(s: &mut [C], w: usize, h: usize, resp: impl Fn(f32, f32) -> f32 + Sync) {
    s.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let fy = freq(y, h);
        for (x, c) in row.iter_mut().enumerate() {
            *c *= resp(freq(x, w), fy);
        }
    });
}

#[inline]
pub fn gauss_resp(sigma: f32) -> impl Fn(f32, f32) -> f32 + Sync {
    let k = -2.0 * std::f32::consts::PI.powi(2) * sigma * sigma;
    move |fx, fy| (k * (fx * fx + fy * fy)).exp()
}

/// Gaussian blur with periodic boundaries (exact, via FFT).
pub fn blur_wrap(f: &Field, sigma: f32) -> Field {
    if sigma <= 0.0 {
        return f.clone();
    }
    let mut s = fft2(f);
    apply_response(&mut s, f.w, f.h, gauss_resp(sigma));
    ifft2_real(s, f.w, f.h)
}

#[inline]
fn reflect(i: isize, n: isize) -> usize {
    // scipy 'reflect' (d c b a | a b c d | d c b a)
    let p = 2 * n;
    let mut i = i.rem_euclid(p);
    if i >= n {
        i = p - 1 - i;
    }
    i as usize
}

fn box_pass_1d(src: &[f32], dst: &mut [f32], n: usize, r: usize) {
    let r = r as isize;
    let n_i = n as isize;
    let norm = 1.0 / (2 * r + 1) as f32;
    let mut acc = 0.0f32;
    for k in -r..=r {
        acc += src[reflect(k, n_i)];
    }
    for i in 0..n_i {
        dst[i as usize] = acc * norm;
        acc += src[reflect(i + r + 1, n_i)] - src[reflect(i - r, n_i)];
    }
}

fn gauss_kernel(sigma: f32) -> Vec<f32> {
    let r = (sigma * 4.0).ceil() as isize;
    let mut k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let s: f32 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= s);
    k
}

fn conv_pass_1d(src: &[f32], dst: &mut [f32], n: usize, k: &[f32]) {
    let r = (k.len() / 2) as isize;
    let n_i = n as isize;
    for i in 0..n_i {
        let mut a = 0.0;
        for (j, &kv) in k.iter().enumerate() {
            a += kv * src[reflect(i + j as isize - r, n_i)];
        }
        dst[i as usize] = a;
    }
}

/// Separable pass over rows then columns using a 1D operator.
fn separable(f: &Field, op: &(dyn Fn(&[f32], &mut [f32], usize) + Sync)) -> Field {
    let (w, h) = (f.w, f.h);
    let mut rows = vec![0.0f32; w * h];
    rows.par_chunks_mut(w).zip(f.d.par_chunks(w)).for_each(|(dst, src)| op(src, dst, w));
    // columns: transpose, filter, transpose back
    let mut t = vec![0.0f32; w * h];
    t.par_chunks_mut(h).enumerate().for_each(|(x, col)| {
        for y in 0..h {
            col[y] = rows[y * w + x];
        }
    });
    let mut t2 = vec![0.0f32; w * h];
    t2.par_chunks_mut(h).zip(t.par_chunks(h)).for_each(|(dst, src)| op(src, dst, h));
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            row[x] = t2[x * h + y];
        }
    });
    Field::from_vec(w, h, out)
}

/// Gaussian blur with mirrored boundaries. Small sigma: exact kernel; large: 3 box passes.
pub fn blur_reflect(f: &Field, sigma: f32) -> Field {
    if sigma <= 0.0 {
        return f.clone();
    }
    if sigma < 4.0 {
        let k = gauss_kernel(sigma);
        return separable(f, &move |s, d, n| conv_pass_1d(s, d, n, &k));
    }
    // three box blurs approximate a Gaussian (Wells 1986)
    let wi = ((12.0 * sigma * sigma / 3.0 + 1.0).sqrt()).floor() as usize;
    let wl = if wi % 2 == 0 { wi - 1 } else { wi };
    let wu = wl + 2;
    let m = ((12.0 * sigma * sigma - 3.0 * (wl * wl) as f32 - 12.0 * wl as f32 - 9.0) / (-4.0 * wl as f32 - 4.0)).round() as usize;
    let mut cur = f.clone();
    for i in 0..3 {
        let r = if i < m { (wl - 1) / 2 } else { (wu - 1) / 2 };
        cur = separable(&cur, &move |s, d, n| box_pass_1d(s, d, n, r));
    }
    cur
}

/// Band-limited resize of a periodic n x n field to m x m (zero-pad / truncate spectrum).
pub fn fft_resize(f: &Field, m: usize) -> Field {
    let n = f.w;
    assert_eq!(f.w, f.h);
    if n == m {
        return f.clone();
    }
    let s = fft2(f);
    let mut out = vec![C::new(0.0, 0.0); m * m];
    let half = n.min(m) / 2;
    let map = |i: isize, size: usize| -> usize { i.rem_euclid(size as isize) as usize };
    for yy in -(half as isize)..(half as isize) {
        for xx in -(half as isize)..(half as isize) {
            out[map(yy, m) * m + map(xx, m)] = s[map(yy, n) * n + map(xx, n)];
        }
    }
    let k = (m * m) as f32 / (n * n) as f32;
    let mut r = ifft2_real(out, m, m);
    r.d.par_iter_mut().for_each(|v| *v *= k);
    r
}

/// Box-average downsample by an integer factor (crop to multiple).
pub fn block_mean(f: &Field, step: usize) -> Field {
    let (gw, gh) = (f.w / step, f.h / step);
    let mut out = vec![0.0f32; gw * gh];
    out.par_chunks_mut(gw).enumerate().for_each(|(gy, row)| {
        for gx in 0..gw {
            let mut a = 0.0f64;
            for y in gy * step..(gy + 1) * step {
                for x in gx * step..(gx + 1) * step {
                    a += f.d[y * f.w + x] as f64;
                }
            }
            row[gx] = (a / (step * step) as f64) as f32;
        }
    });
    Field::from_vec(gw, gh, out)
}

/// Discrete Laplacian (reflect boundary).
pub fn laplacian(f: &Field) -> Field {
    let (w, h) = (f.w as isize, f.h as isize);
    let mut out = vec![0.0f32; f.d.len()];
    out.par_chunks_mut(f.w).enumerate().for_each(|(y, row)| {
        let y = y as isize;
        for x in 0..w {
            let c = f.d[(y * w + x) as usize];
            let l = f.d[(y * w + reflect(x - 1, w) as isize) as usize];
            let r = f.d[(y * w + reflect(x + 1, w) as isize) as usize];
            let u = f.d[(reflect(y - 1, h) as isize * w + x) as usize];
            let d = f.d[(reflect(y + 1, h) as isize * w + x) as usize];
            row[x as usize] = l + r + u + d - 4.0 * c;
        }
    });
    Field::from_vec(f.w, f.h, out)
}
