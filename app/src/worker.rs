//! Background threads: one for processing/export (stage cache lives here), one for preview renders.
//! Both are "latest wins": queued requests are coalesced so slider drags never pile up.

use crate::export::{self, Options};
use crate::material::Props;
use crate::photometric::{self, Stack};
use crate::pipeline::{self, Fields, Maps, Params, Photo, StageA, StageB};
use crate::synth::{self, SynthParams};
use crate::preview::{self, View};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

pub const PREVIEW_RES: usize = 768;

pub enum Req {
    Load(PathBuf),
    /// multi-light capture: 3+ photos from a fixed camera, light moved between shots
    LoadMulti(Vec<PathBuf>),
    AutoCrop { full: usize },
    Process { p: Params, depth_mm: f32 },
    Export { p: Params, props: Props, view: View, dir: PathBuf, opt: Options, res: usize, settings: serde_json::Value },
}

#[derive(Clone, Default)]
pub struct Info {
    pub t: usize,
    pub crop_px: usize,
    pub period_px: f32,
    pub light_from_deg: f32,
    pub detected_light_known: bool,
    pub aniso: f32,
    pub match_corr: f32,
    pub tile_mm: f32,
    pub rms_tilt_deg: f32,
    pub ms: u128,
    pub ps: Option<PsInfo>,
    /// real size of one photo pixel (for the export detail hint)
    pub mm_per_src_px: f32,
    /// lattice turn from the crop's axes (degrees, same sense as `crop_angle`) and confidence
    pub grid: Option<(f32, f32)>,
}

/// Photometric-stereo result summary (multi-light capture).
#[derive(Clone, Default)]
pub struct PsInfo {
    /// [azimuth the light comes from, elevation] per shot, as used / as detected
    pub lights: Vec<[f32; 2]>,
    pub detected: Vec<[f32; 2]>,
    pub sure: Vec<bool>,
    /// relative RMS misfit of the Lambertian model (None with exactly 3 photos)
    pub residual: Option<f32>,
    pub rejected: f32,
    /// relief depth measured from the slopes (6 sigma, mm), given the scale and light elevations
    pub measured_depth_mm: f32,
}

pub struct ShotInfo {
    pub name: String,
    pub thumb: image::RgbImage,
    pub shift: [f32; 2],
    pub align_fit: f32,
}

pub enum Resp {
    Loaded { thumb: image::RgbImage, w: usize, h: usize, crop: (usize, usize), shots: Vec<ShotInfo> },
    /// material-type guess for the photo just opened (sent right before `Loaded`)
    Guessed(crate::detect::Guess),
    Crop(usize, usize),
    Processed { maps: Arc<Maps>, info: Info },
    Exported(Result<Vec<PathBuf>, String>),
    Error(String),
}

pub struct Worker {
    tx: Sender<Req>,
    pub rx: Receiver<Resp>,
}

impl Worker {
    pub fn spawn(ctx: eframe::egui::Context) -> Self {
        let (tx, rx_req) = channel::<Req>();
        let (tx_resp, rx) = channel::<Resp>();
        std::thread::spawn(move || run(rx_req, tx_resp, ctx));
        Worker { tx, rx }
    }
    pub fn send(&self, r: Req) {
        let _ = self.tx.send(r);
    }
}

#[derive(Default)]
struct State {
    photo: Option<Arc<Photo>>,
    /// multi-light stack (then `photo` is the mean of its aligned shots)
    stack: Option<Arc<Stack>>,
    a_cache: ACache,
    b_cache: BCache,
    /// large non-repeating mode: stages for the bigger source area, and the synthesized fields
    src_cache: Option<(((usize, usize, usize, u32, u64), [u32; 6]), Arc<StageA>, Arc<StageB>)>,
    synth_cache: Option<(SynthKey, Arc<Fields>)>,
}

type SynthKey = (((usize, usize, usize, u32, u64), [u32; 6]), u32, u32, bool, usize, u32, u8, u32, u8, [u32; 7]);

/// Preview resolution for a large texture: about 0.12 mm per pixel, never finer than the photo.
pub fn unique_preview_res(coverage_mm: f32, mm_per_src_px: f32) -> usize {
    let px = coverage_mm / 0.12f32.max(mm_per_src_px);
    ((px / 64.0).round() as usize * 64).clamp(512, 2048)
}

/// Synthesized surface fields for the large non-repeating texture (cached).
fn synth_fields(photo: &Photo, stack: Option<&Stack>, p: &Params, mm_src: f32, res: usize,
                src_cache: &mut Option<(((usize, usize, usize, u32, u64), [u32; 6]), Arc<StageA>, Arc<StageB>)>,
                synth_cache: &mut Option<(SynthKey, Arc<Fields>)>) -> Arc<Fields> {
    let q = synth::source_params(p, photo.w, photo.h);
    let ks = (q.key_a(), q.key_b());
    let (a2, b2) = match src_cache {
        Some((k, a, b)) if *k == ks => (a.clone(), b.clone()),
        _ => {
            let a = Arc::new(stage_a(photo, stack, &q));
            let b = Arc::new(pipeline::stage_b(&a, &q));
            *src_cache = Some((ks, a.clone(), b.clone()));
            (a, b)
        }
    };
    let key: SynthKey = (ks, p.coverage_mm.to_bits(), p.synth_seed, p.synth_rotate, res, mm_src.to_bits(),
                         p.repeat as u8, p.proc_hist.to_bits(), p.proc_structure as u8, p.proc_tune.key());
    if let Some((k, f)) = synth_cache {
        if *k == key {
            return f.clone();
        }
    }
    let sp = SynthParams { coverage_mm: p.coverage_mm, seed: p.synth_seed, rotate: p.synth_rotate, structure: p.proc_structure, tune: p.proc_tune };
    let f = Arc::new(match p.repeat {
        pipeline::RepeatMode::Procedural => synth::procedural(photo, &q, &a2, &b2, mm_src, &sp, res, p.proc_hist),
        _ => synth::synthesize(&a2, &b2, mm_src, &sp, res),
    });
    *synth_cache = Some((key, f.clone()));
    f
}

fn run(rx: Receiver<Req>, tx: Sender<Resp>, ctx: eframe::egui::Context) {
    let mut st = State::default();
    while let Ok(mut req) = rx.recv() {
        // coalesce: keep only the newest Process; never drop Load/Export
        while let Ok(next) = rx.try_recv() {
            match (&req, &next) {
                (Req::Process { .. }, Req::Process { .. }) => req = next,
                _ => {
                    handle(req, &mut st, &tx);
                    req = next;
                }
            }
        }
        handle(req, &mut st, &tx);
        ctx.request_repaint();
    }
}

type ACache = Option<((usize, usize, usize, u32, u64), Arc<StageA>)>;
type BCache = Option<(((usize, usize, usize, u32, u64), [u32; 6]), Arc<StageB>)>;

pub fn stage_a(photo: &Photo, stack: Option<&Stack>, p: &Params) -> StageA {
    match stack {
        Some(s) => photometric::stage_a(photo, s, p),
        None => pipeline::stage_a(photo, p),
    }
}

fn stages(photo: &Photo, stack: Option<&Stack>, p: &Params, a_cache: &mut ACache, b_cache: &mut BCache) -> (Arc<StageA>, Arc<StageB>) {
    let ka = p.key_a();
    let a = match a_cache {
        Some((k, a)) if *k == ka => a.clone(),
        _ => {
            let a = Arc::new(stage_a(photo, stack, p));
            *a_cache = Some((ka, a.clone()));
            *b_cache = None;
            a
        }
    };
    let kb = (ka, p.key_b());
    let b = match b_cache {
        Some((k, b)) if *k == kb => b.clone(),
        _ => {
            let b = Arc::new(pipeline::stage_b(&a, p));
            *b_cache = Some((kb, b.clone()));
            b
        }
    };
    (a, b)
}

pub fn ps_info(a: &StageA, b: &StageB, tile_mm: f32) -> Option<PsInfo> {
    let s = a.ps.as_ref()?;
    Some(PsInfo {
        lights: s.lights.clone(), detected: s.detected.clone(), sure: s.sure.clone(), residual: s.residual,
        rejected: s.rejected, measured_depth_mm: 6.0 * b.h_std_px.unwrap_or(0.0) * tile_mm / a.t as f32,
    })
}

fn info_for(a: &StageA, b: &StageB, m: &Maps, ms: u128, mm_per_src_px: f32) -> Info {
    Info {
        mm_per_src_px,
        t: a.t, crop_px: a.crop_px, period_px: a.period, light_from_deg: b.light_from_deg,
        detected_light_known: a.side != 0.0, aniso: a.aniso, match_corr: b.match_corr,
        tile_mm: m.tile_mm, rms_tilt_deg: m.rms_tilt_deg, ms, ps: ps_info(a, b, m.tile_mm), grid: a.grid,
    }
}

fn handle(req: Req, st: &mut State, tx: &Sender<Resp>) {
    let State { photo, stack, a_cache, b_cache, src_cache, synth_cache } = st;
    let loaded = |ph: Photo, stk: Option<Stack>, photo: &mut Option<Arc<Photo>>, stack: &mut Option<Arc<Stack>>| {
        let full = Params::new().full_crop().min(ph.w.min(ph.h));
        let crop = pipeline::auto_crop(&ph, full);
        let shots = stk.as_ref().map(|s| s.shots.iter().map(|sh| ShotInfo {
            name: sh.name.clone(), thumb: sh.thumb.clone(), shift: sh.shift, align_fit: sh.align_conf,
        }).collect()).unwrap_or_default();
        let _ = tx.send(Resp::Guessed(crate::detect::guess(&ph)));
        let _ = tx.send(Resp::Loaded { thumb: ph.thumb.clone(), w: ph.w, h: ph.h, crop, shots });
        *photo = Some(Arc::new(ph));
        *stack = stk.map(Arc::new);
    };
    match req {
        Req::Load(path) => match pipeline::load_photo(&path) {
            Ok(ph) => {
                loaded(ph, None, photo, stack);
                *a_cache = None;
                *b_cache = None;
                *src_cache = None;
                *synth_cache = None;
            }
            Err(e) => {
                let _ = tx.send(Resp::Error(format!("{e:#}")));
            }
        },
        Req::LoadMulti(paths) => match photometric::load_stack(&paths) {
            Ok((ph, stk)) => {
                loaded(ph, Some(stk), photo, stack);
                *a_cache = None;
                *b_cache = None;
                *src_cache = None;
                *synth_cache = None;
            }
            Err(e) => {
                let _ = tx.send(Resp::Error(format!("{e:#}")));
            }
        },
        Req::AutoCrop { full } => {
            if let Some(ph) = photo.as_ref() {
                let (x, y) = pipeline::auto_crop(ph, full.min(ph.w.min(ph.h)));
                let _ = tx.send(Resp::Crop(x, y));
            }
        }
        Req::Process { p, depth_mm } => {
            let Some(ph) = photo.as_ref() else { return };
            let t0 = Instant::now();
            let (a, b) = stages(ph, stack.as_deref(), &p, a_cache, b_cache);
            let mm_src = pipeline::tile_mm(&a, &p) / a.t as f32;
            let m = if p.synthesized() {
                let res = unique_preview_res(p.coverage_mm, mm_src);
                let f = synth_fields(ph, stack.as_deref(), &p, mm_src, res, src_cache, synth_cache);
                pipeline::maps_from_fields(ph, &f, &p, depth_mm)
            } else {
                pipeline::make_maps(ph, &a, &b, &p, depth_mm, PREVIEW_RES.min(a.t))
            };
            let info = info_for(&a, &b, &m, t0.elapsed().as_millis(), mm_src);
            let _ = tx.send(Resp::Processed { maps: Arc::new(m), info });
        }
        Req::Export { p, props, view, dir, opt, res, settings } => {
            let Some(ph) = photo.as_ref() else { return };
            let (a, b) = stages(ph, stack.as_deref(), &p, a_cache, b_cache);
            let m = if p.synthesized() {
                let mm_src = pipeline::tile_mm(&a, &p) / a.t as f32;
                let f = synth_fields(ph, stack.as_deref(), &p, mm_src, res, src_cache, synth_cache);
                pipeline::maps_from_fields(ph, &f, &p, props.depth_mm)
            } else {
                pipeline::make_maps(ph, &a, &b, &p, props.depth_mm, res)
            };
            let mut v = view.clone();
            v.size = 512;
            let px = preview::render(&m, &props, &v, 4);
            let img = image::RgbImage::from_fn(512, 512, |x, y| {
                let i = ((y * 512 + x) * 4) as usize;
                image::Rgb([px[i], px[i + 1], px[i + 2]])
            });
            let r = export::export_all(&dir, &opt, &m, &props, &img, settings).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Resp::Exported(r));
        }
    }
}

// ------------------------------------------------------------------ preview render thread

pub struct RenderJob {
    pub maps: Arc<Maps>,
    pub props: Props,
    pub view: View,
    pub spp: usize,
}

pub struct Renderer {
    tx: Sender<RenderJob>,
    pub rx: Receiver<(Vec<u8>, usize)>,
}

impl Renderer {
    pub fn spawn(ctx: eframe::egui::Context) -> Self {
        let (tx, rx_job) = channel::<RenderJob>();
        let (tx_px, rx) = channel();
        std::thread::spawn(move || {
            while let Ok(mut job) = rx_job.recv() {
                while let Ok(newer) = rx_job.try_recv() {
                    job = newer;
                }
                let px = preview::render(&job.maps, &job.props, &job.view, job.spp);
                let _ = tx_px.send((px, job.view.size));
                ctx.request_repaint();
            }
        });
        Renderer { tx, rx }
    }
    pub fn send(&self, j: RenderJob) {
        let _ = self.tx.send(j);
    }
}
