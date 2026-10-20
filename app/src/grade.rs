//! Colour adjustments for the base colour map: brightness, levels, contrast, hue/saturation/
//! vibrance, per-hue-band HSL (Lightroom-style), colorize, blur and sharpen.
//! Tone/colour ops work in display (sRGB) space so they behave like an image editor; blur and
//! sharpen work on the linear map with wrap-around edges so the tile stays seamless.

use crate::dsp::{self, Field};
use crate::pipeline::{lin_to_srgb, srgb_to_lin};
use rayon::prelude::*;

pub const BANDS: [(&str, f32, [u8; 3]); 8] = [
    ("Red", 0.0, [230, 60, 50]),
    ("Orange", 30.0, [240, 140, 40]),
    ("Yellow", 60.0, [235, 215, 50]),
    ("Green", 120.0, [70, 190, 70]),
    ("Aqua", 180.0, [60, 200, 200]),
    ("Blue", 240.0, [60, 100, 230]),
    ("Purple", 270.0, [150, 80, 220]),
    ("Magenta", 300.0, [225, 70, 190]),
];

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Band {
    pub hue: f32,   // degrees, -30..30
    pub sat: f32,   // -1..1
    pub light: f32, // -1..1
}

#[derive(Clone, PartialEq, Debug)]
pub struct Grade {
    pub bypass: bool,
    pub exposure: f32, // stops, applied in linear light
    pub in_black: f32,
    pub in_white: f32,
    pub gamma: f32,
    pub out_black: f32,
    pub out_white: f32,
    pub contrast: f32, // -1..1
    pub hue_shift: f32, // degrees
    pub saturation: f32, // -1..1
    pub vibrance: f32, // -1..1
    pub bands: [Band; 8],
    pub colorize: f32, // 0..1 amount
    pub colorize_hue: f32,
    pub colorize_sat: f32,
    pub blur_px: f32,  // radius in px at 2048 (scaled with resolution)
    pub sharpen: f32,  // 0..2
}

impl Default for Grade {
    fn default() -> Self {
        Grade {
            bypass: false, exposure: 0.0, in_black: 0.0, in_white: 1.0, gamma: 1.0, out_black: 0.0, out_white: 1.0,
            contrast: 0.0, hue_shift: 0.0, saturation: 0.0, vibrance: 0.0, bands: [Band::default(); 8],
            colorize: 0.0, colorize_hue: 90.0, colorize_sat: 0.35, blur_px: 0.0, sharpen: 0.0,
        }
    }
}

impl Grade {
    pub fn is_identity(&self) -> bool {
        let mut d = Grade::default();
        d.bypass = self.bypass;
        // colorize hue/sat don't matter while the amount is 0
        d.colorize_hue = self.colorize_hue;
        d.colorize_sat = self.colorize_sat;
        *self == d
    }
}

fn rgb_to_hsl(c: [f32; 3]) -> [f32; 3] {
    let (r, g, b) = (c[0], c[1], c[2]);
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let l = (mx + mn) * 0.5;
    let d = mx - mn;
    if d < 1e-6 {
        return [0.0, 0.0, l];
    }
    let s = if l > 0.5 { d / (2.0 - mx - mn) } else { d / (mx + mn) };
    let h = if mx == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if mx == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    [h * 60.0, s, l]
}

fn hsl_to_rgb(h: [f32; 3]) -> [f32; 3] {
    let (hh, s, l) = (h[0].rem_euclid(360.0) / 360.0, h[1].clamp(0.0, 1.0), h[2].clamp(0.0, 1.0));
    if s < 1e-6 {
        return [l, l, l];
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f32| {
        t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 { p + (q - p) * 6.0 * t }
        else if t < 0.5 { q }
        else if t < 2.0 / 3.0 { p + (q - p) * (2.0 / 3.0 - t) * 6.0 }
        else { p }
    };
    [f(hh + 1.0 / 3.0), f(hh), f(hh - 1.0 / 3.0)]
}

/// Weights of the 8 hue bands for a hue (triangular between neighbouring centres; sums to 1).
fn band_weights(h: f32) -> [(usize, f32); 2] {
    let h = h.rem_euclid(360.0);
    for i in 0..8 {
        let a = BANDS[i].1;
        let b = if i == 7 { 360.0 } else { BANDS[i + 1].1 };
        if h >= a && h < b {
            let t = (h - a) / (b - a);
            return [(i, 1.0 - t), ((i + 1) % 8, t)];
        }
    }
    [(0, 1.0), (1, 0.0)]
}

/// One sRGB pixel through the tone/colour stages (no blur/sharpen).
pub fn grade_pixel(g: &Grade, srgb: [f32; 3]) -> [f32; 3] {
    let mut c = srgb;
    // levels
    let span = (g.in_white - g.in_black).max(1e-4);
    for v in c.iter_mut() {
        let x = ((*v - g.in_black) / span).clamp(0.0, 1.0).powf(1.0 / g.gamma.max(0.01));
        *v = g.out_black + x * (g.out_white - g.out_black);
    }
    // contrast around mid grey
    if g.contrast != 0.0 {
        let k = if g.contrast > 0.0 { 1.0 + g.contrast * 2.0 } else { 1.0 + g.contrast };
        for v in c.iter_mut() {
            *v = ((*v - 0.5) * k + 0.5).clamp(0.0, 1.0);
        }
    }
    let mut hsl = rgb_to_hsl(c);
    hsl[0] += g.hue_shift;
    // per-band HSL, scaled by how coloured the pixel is (greys are left alone)
    let bw = band_weights(hsl[0]);
    let chroma = (hsl[1] * 3.0).min(1.0);
    let (mut dh, mut ds, mut dl) = (0.0, 0.0, 0.0);
    for &(i, w) in &bw {
        let b = g.bands[i];
        dh += w * b.hue;
        ds += w * b.sat;
        dl += w * b.light;
    }
    hsl[0] += dh * chroma;
    hsl[1] *= 1.0 + ds * chroma;
    hsl[2] += dl * chroma * 0.5 * hsl[2].min(1.0 - hsl[2]) * 2.0;
    // global saturation and vibrance (vibrance boosts dull colours more than vivid ones)
    hsl[1] *= 1.0 + g.saturation;
    hsl[1] *= 1.0 + g.vibrance * (1.0 - hsl[1].clamp(0.0, 1.0));
    hsl[1] = hsl[1].clamp(0.0, 1.0);
    let mut out = hsl_to_rgb(hsl);
    // colorize: same lightness, chosen hue + saturation
    if g.colorize > 0.0 {
        let col = hsl_to_rgb([g.colorize_hue, g.colorize_sat, hsl[2]]);
        for k in 0..3 {
            out[k] += (col[k] - out[k]) * g.colorize;
        }
    }
    out.map(|v| v.clamp(0.0, 1.0))
}

/// Apply the full grade to a linear, periodic n x n base colour map in place.
pub fn apply(g: &Grade, base: &mut [[f32; 3]], n: usize) {
    if g.bypass || g.is_identity() {
        return;
    }
    let ev = 2f32.powf(g.exposure);
    base.par_iter_mut().for_each(|px| {
        let s = px.map(|v| lin_to_srgb((v * ev).min(1.0)));
        *px = grade_pixel(g, s).map(srgb_to_lin);
    });
    let scale = n as f32 / 2048.0;
    if g.blur_px > 0.0 || g.sharpen > 0.0 {
        for c in 0..3 {
            let f = Field::from_vec(n, n, base.iter().map(|p| p[c]).collect());
            let mut out = if g.blur_px > 0.0 { dsp::blur_wrap(&f, g.blur_px * scale) } else { f.clone() };
            if g.sharpen > 0.0 {
                // unsharp mask on the (possibly blurred) result
                let soft = dsp::blur_wrap(&out, (1.2 * scale).max(0.6));
                out = out.zip(&soft, |a, b| a + g.sharpen * (a - b));
            }
            base.par_iter_mut().zip(out.d.par_iter()).for_each(|(p, &v)| p[c] = v.clamp(0.0, 1.0));
        }
    }
}

/// Luminance histogram (64 bins, sRGB) of a linear map, normalised to max 1.
pub fn histogram(base: &[[f32; 3]]) -> Vec<f32> {
    let mut h = vec![0f32; 64];
    for p in base.iter().step_by(3) {
        let l = lin_to_srgb(0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]);
        h[((l * 63.999) as usize).min(63)] += 1.0;
    }
    let m = h.iter().cloned().fold(1.0, f32::max);
    h.iter().map(|v| v / m).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_noop_and_hsl_roundtrips() {
        let g = Grade::default();
        for c in [[0.2, 0.5, 0.3], [0.9, 0.1, 0.4], [0.5, 0.5, 0.5], [0.0, 0.0, 1.0]] {
            let o = grade_pixel(&g, c);
            for k in 0..3 {
                assert!((o[k] - c[k]).abs() < 1e-4, "{c:?} -> {o:?}");
            }
        }
    }

    #[test]
    fn green_band_only_moves_greens() {
        let mut g = Grade::default();
        g.bands[3].sat = -1.0; // desaturate greens
        let green = grade_pixel(&g, [0.3, 0.7, 0.3]);
        let red = grade_pixel(&g, [0.7, 0.3, 0.3]);
        assert!((green[0] - green[1]).abs() < 0.05, "green should go grey: {green:?}");
        assert!((red[0] - 0.7).abs() < 1e-3, "red untouched: {red:?}");
    }
}
