use crate::export::Options;
use crate::icons;
use crate::material::{self, Kind, Props};
use crate::pipeline::{Maps, Params, RepeatMode, ScaleMode};
use crate::preview::{Floor, Lighting, Shape, View};
use crate::worker::{Info, PsInfo, RenderJob, Renderer, Req, Resp, Worker};
use eframe::egui::{self, Color32, ColorImage, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Preview,
    Photo,
    Maps,
}

struct ShotView {
    name: String,
    tex: TextureHandle,
    shift: [f32; 2],
    align_fit: f32,
}

/// One shaded copy of the maps at full map resolution, plus halved levels (a mip chain built
/// here, since the wgpu backend doesn't make mipmaps), all drawn with repeat wrapping.
struct FlatTiles {
    levels: Vec<TextureHandle>,
    n: usize,
    mm: f32,
}

struct PhotoView {
    tex: TextureHandle,
    w: usize,
    h: usize,
    path: PathBuf,
}

pub struct App {
    worker: Worker,
    renderer: Renderer,
    kind: Kind,
    p: Params,
    m: Props,
    view: View,
    photo: Option<PhotoView>,
    maps: Option<Arc<Maps>>,
    info: Info,
    preview_tex: Option<TextureHandle>,
    map_texs: Vec<(&'static str, TextureHandle)>,
    map_texs_dirty: bool,
    tab: Tab,
    setup_open: bool,
    processing: bool,
    dragging_light: bool,
    status: String,
    // export
    name: String,
    res: usize,
    opt_png: bool,
    opt_u3m: bool,
    opt_glb: bool,
    opt_mtlx: bool,
    opt_disp: bool,
    exporting: bool,
    last_export: Option<PathBuf>,
    pending_path: Option<PathBuf>,
    autotest: Option<AutoTest>,
    // multi-light capture (empty = single photo)
    shots: Vec<ShotView>,
    pending_multi: Vec<PathBuf>,
    /// measured relief depth has been applied for the current stack
    ps_depth_applied: bool,
    /// type whose defaults the settings were last loaded from (differs from `kind` until Reset)
    kind_applied: Kind,
    hsl_mode: usize, // 0 hue, 1 saturation, 2 luminance (Colour adjust panel)
    focus_grade: bool, // autotest: scroll to and open the Colour adjust panel
    focus_repeat: bool, // autotest: scroll to the Repeat panel
    /// flat tiling swatch on the Photo & crop tab, and its zoom: (tiles across, top-left in tile
    /// units); None = fit (3 x 3 for a tile, 2 x 2 for a large texture)
    flat_tex: Option<FlatTiles>,
    flat_view: Option<(f32, Vec2)>,
    /// swatch width in points, from the last frame (for zoom presets)
    flat_sw_w: f32,
    flat_dirty: bool,
    flat_edges: bool,
    last_render_req: std::time::Instant,
    last_render_recv: std::time::Instant,
    history: Vec<Snapshot>,
    hist_idx: usize,
    /// material type guessed from the photo just opened, and whether the user has picked a type
    /// themselves (then the guess is only offered, never applied)
    guess: Option<crate::detect::Guess>,
    kind_user_set: bool,
}

/// Everything the user can change, for undo/redo (preview pixel size excluded).
#[derive(Clone, PartialEq)]
struct Snapshot {
    kind: Kind,
    kind_applied: Kind,
    p: Params,
    m: Props,
    view: View,
}

const AUTOTEST_SCENES: [(Shape, Lighting, Floor, Kind, &str); 6] = [
    (Shape::Cube, Lighting::Studio, Floor::GlossyWhite, Kind::Leather, "6_cube_studio_glossy"),
    (Shape::Sphere, Lighting::ThreePoint, Floor::BlackGloss, Kind::Leather, "7_sphere_3pt_black"),
    (Shape::Cube, Lighting::Sun, Floor::WhitePaper, Kind::Leather, "8_cube_sun_paper"),
    (Shape::Sphere, Lighting::DarkStrips, Floor::Mirror, Kind::Chrome, "9_sphere_strips_mirror"),
    (Shape::Cube, Lighting::Rim, Floor::Satin, Kind::Translucent, "10_cube_rim_satin"),
    (Shape::Sphere, Lighting::Overcast, Floor::Checker, Kind::CarPaint, "11_sphere_overcast_carpaint"),
];

/// FLEXTEX_AUTOTEST="<photo>;<out_dir>": drive the UI through its main screens and save
/// window screenshots, then quit. Used to verify the app without a human at the keyboard.
struct AutoTest {
    out: PathBuf,
    step: usize,
    wait: usize,
    note: String,
    /// FLEXTEX_AUTOTEST_STRUCTURE set: run the short material-type / procedural / zoom sequence
    /// (`autotest_structure`) instead of the main one
    structure: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        let mut p = Params::new();
        let mut m = Props::default();
        material::apply_kind(Kind::Leather, &mut p, &mut m);
        App {
            worker: Worker::spawn(cc.egui_ctx.clone()),
            renderer: Renderer::spawn(cc.egui_ctx.clone()),
            kind: Kind::Leather, p, m, view: View::default(), photo: None, maps: None, info: Info::default(),
            preview_tex: None, map_texs: vec![], map_texs_dirty: false, tab: Tab::Preview, setup_open: false,
            processing: false, dragging_light: false,
            status: "Open a close-up photo of a material to begin.".into(),
            name: "material".into(), res: 2048, opt_png: true, opt_u3m: true, opt_glb: true, opt_mtlx: true,
            opt_disp: false, exporting: false, last_export: None, pending_path: None, autotest: None,
            shots: vec![], pending_multi: vec![], ps_depth_applied: false, kind_applied: Kind::Leather, hsl_mode: 1, focus_grade: false, focus_repeat: false, flat_tex: None, flat_view: None, flat_sw_w: 0.0, flat_dirty: false, flat_edges: true,
            last_render_req: std::time::Instant::now(), last_render_recv: std::time::Instant::now(),
            history: vec![], hist_idx: 0, guess: None, kind_user_set: false,
        }
    }

    pub fn with_autotest(mut self) -> Self {
        if let Ok(v) = std::env::var("FLEXTEX_AUTOTEST") {
            let mut it = v.splitn(2, ';');
            let (photo, out) = (it.next().unwrap_or_default().to_string(), it.next().unwrap_or(".").to_string());
            let _ = std::fs::create_dir_all(&out);
            let structure = std::env::var("FLEXTEX_AUTOTEST_STRUCTURE").is_ok();
            if !structure {
                self.p.color = Some([156, 175, 136]);
            }
            // several photos separated by '|' = multi-light capture
            let paths: Vec<PathBuf> = photo.split('|').map(PathBuf::from).collect();
            if paths.len() > 1 { self.open_multi(paths) } else { self.open(PathBuf::from(photo)) }
            self.autotest = Some(AutoTest { out: PathBuf::from(out), step: 0, wait: 0, note: String::new(), structure });
        }
        self
    }

    fn autotest_tick(&mut self, ctx: &egui::Context) {
        let Some(at) = &mut self.autotest else { return };
        ctx.request_repaint();
        let ready = self.maps.is_some() && self.preview_tex.is_some() && !self.processing
            && self.last_render_recv > self.last_render_req;
        if !ready {
            return;
        }
        at.wait += 1;
        if at.wait < 20 {
            return;
        }
        at.wait = 0;
        let shot = |name: &str| {
            let path = at.out.join(name);
            ctx.request_screenshot(move |img| {
                let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                if let Some(b) = image::RgbaImage::from_raw(img.size[0] as u32, img.size[1] as u32, rgba) {
                    let _ = b.save(&path);
                }
            });
        };
        if at.structure {
            let (step, out) = (at.step, at.out.clone());
            self.autotest_structure(ctx, step, &out);
            if let Some(at) = &mut self.autotest {
                at.step += 1;
            }
            return;
        }
        match at.step {
            0 => shot("1_setup.png"),
            1 => { self.setup_open = false; }
            2 => shot("2_preview.png"),
            3 => { self.tab = Tab::Photo; }
            4 => shot("3_photo.png"),
            5 => { self.tab = Tab::Maps; self.map_texs_dirty = true; }
            6 => shot("4_maps.png"),
            7 => {
                self.tab = Tab::Preview;
                self.kind = Kind::Clear;
                material::apply_kind(self.kind, &mut self.p, &mut self.m);
                self.kind_applied = self.kind;
                self.p.color = Some([156, 175, 136]);
                self.view.light = [-0.3, 1.3];
                self.request_process();
            }
            8 => shot("5_clear_backlit.png"),
            9 => {
                let dir = at.out.join("export");
                self.export_to(dir);
            }
            10 => {
                if self.exporting {
                    return; // wait for the export to finish
                }
            }
            s if s >= 11 && (s - 11) / 2 < AUTOTEST_SCENES.len() => {
                let (shape, lighting, floor, kind, name) = AUTOTEST_SCENES[(s - 11) / 2];
                if (s - 11) % 2 == 0 {
                    self.kind = kind;
                    material::apply_kind(kind, &mut self.p, &mut self.m);
                    self.kind_applied = kind;
                    self.p.color = Some([156, 175, 136]);
                    self.view.shape = shape;
                    self.view.lighting = lighting;
                    self.view.floor = floor;
                    self.view.light = [0.45, 0.55];
                    self.request_process();
                } else {
                    shot(&format!("{name}.png"));
                }
            }
            s if s == 11 + 2 * AUTOTEST_SCENES.len() => {
                // undo/redo check: change depth, let it commit, undo, redo
                let d0 = self.m.depth_mm;
                at.note = format!("depth before {d0:.4}");
                self.m.depth_mm = d0 * 3.0;
                self.request_process();
            }
            s if s == 12 + 2 * AUTOTEST_SCENES.len() => {
                let mut note = std::mem::take(&mut at.note);
                let out = at.out.join("undo_check.txt");
                note += &format!(", edited {:.4}", self.m.depth_mm);
                self.undo();
                note += &format!(", after undo {:.4} (can redo: {})", self.m.depth_mm, self.can_redo());
                self.redo();
                note += &format!(", after redo {:.4}", self.m.depth_mm);
                let _ = std::fs::write(out, note);
            }
            s if s == 13 + 2 * AUTOTEST_SCENES.len() => {
                // type change keeps settings; Reset loads the type's defaults; undo restores
                let out = at.out.join("reset_check.txt");
                let mut note = String::new();
                let d0 = self.m.depth_mm;
                self.kind = Kind::Wood; // what picking from the side-panel combo does
                note += &format!("type->Wood keeps depth: {} ({d0:.4} -> {:.4}); stale hint: {}",
                    self.m.depth_mm == d0, self.m.depth_mm, self.kind != self.kind_applied);
                self.reset_material();
                note += &format!("; after Reset depth {:.4}, rough peak {:.2}, colour kept {:?}",
                    self.m.depth_mm, self.p.rough_peak, self.p.color);
                self.commit_history(ctx);
                self.undo();
                note += &format!("; after undo depth {:.4}", self.m.depth_mm);
                let _ = std::fs::write(out, note);
            }
            s if s == 14 + 2 * AUTOTEST_SCENES.len() => {
                // colour adjust: vivid + greens pushed toward yellow
                self.kind = Kind::Leather;
                self.reset_material();
                self.view.shape = Shape::Sphere;
                self.view.floor = Floor::Checker;
                self.view.lighting = Lighting::Studio;
                self.p.grade = crate::grade::Grade::default();
                self.p.grade.saturation = 0.5;
                self.p.grade.vibrance = 0.4;
                self.p.grade.bands[3].hue = -25.0;
                self.p.grade.contrast = 0.2;
                self.focus_grade = true;
                self.request_process();
            }
            s if s == 15 + 2 * AUTOTEST_SCENES.len() => shot("12_grade_vivid.png"),
            s if s == 16 + 2 * AUTOTEST_SCENES.len() => {
                self.p.grade = crate::grade::Grade::default();
                self.p.grade.colorize = 1.0;
                self.p.grade.colorize_hue = 16.0;
                self.p.grade.colorize_sat = 0.55;
                self.p.grade.in_black = 0.08;
                self.p.grade.gamma = 0.8;
                self.request_process();
            }
            s if s == 17 + 2 * AUTOTEST_SCENES.len() => shot("13_grade_colorize.png"),
            s if s == 18 + 2 * AUTOTEST_SCENES.len() => {
                // repeat: a 300 mm ball, small tile first
                self.p.grade = crate::grade::Grade::default();
                self.focus_grade = false;
                self.focus_repeat = true;
                self.view = View::default();
                self.view.object_mm = 300.0;
                self.p.grain_mm = 1.3;
                self.p.scale_mode = ScaleMode::GrainSize;
                self.p.repeat = RepeatMode::Tile;
                self.request_process();
            }
            s if s == 19 + 2 * AUTOTEST_SCENES.len() => shot("14_tile_300mm_ball.png"),
            s if s == 20 + 2 * AUTOTEST_SCENES.len() => {
                self.p.repeat = RepeatMode::Patches;
                self.p.coverage_mm = 300.0;
                self.request_process();
            }
            s if s == 21 + 2 * AUTOTEST_SCENES.len() => shot("15_unique_300mm_ball.png"),
            s if s == 22 + 2 * AUTOTEST_SCENES.len() => {
                self.res = 4096;
                at.note = format!("{:?}", std::time::Instant::now());
                let dir = at.out.join("export_unique");
                self.export_to(dir);
            }
            s if s == 23 + 2 * AUTOTEST_SCENES.len() => {
                if self.exporting {
                    return;
                }
                self.tab = Tab::Photo;
                self.flat_dirty = true;
            }
            s if s == 24 + 2 * AUTOTEST_SCENES.len() => shot("16_photo_unique.png"),
            s if s == 25 + 2 * AUTOTEST_SCENES.len() => {
                self.p.repeat = RepeatMode::Procedural;
                self.request_process();
            }
            s if s == 26 + 2 * AUTOTEST_SCENES.len() => shot("17_photo_procedural.png"),
            _ => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
        if let Some(at) = &mut self.autotest {
            at.step += 1;
        }
    }

    /// FLEXTEX_AUTOTEST_STRUCTURE: the type guess in the setup window, the procedural texture on
    /// the Photo & crop tab at fit, 6 x 6 and 1:1 zoom, and the 3D preview.
    fn autotest_structure(&mut self, ctx: &egui::Context, step: usize, out: &std::path::Path) {
        let shot = |name: &str| {
            let path = out.join(name);
            ctx.request_screenshot(move |img| {
                let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                if let Some(b) = image::RgbaImage::from_raw(img.size[0] as u32, img.size[1] as u32, rgba) {
                    let _ = b.save(&path);
                }
            });
        };
        match step {
            0 => {
                shot("s1_setup_guess.png");
                let g = self.guess.as_ref().map(|g| format!("{:?} confidence {:.2} ({})\n{:?}", g.kind, g.confidence, g.why, g.features));
                let _ = std::fs::write(out.join("detect_check.txt"), format!("guess: {}\nselected: {:?} (defaults from {:?}), structure {:?}\n",
                    g.unwrap_or_else(|| "none".into()), self.kind, self.kind_applied, self.p.proc_structure));
            }
            1 => {
                self.setup_open = false;
                self.p.repeat = RepeatMode::Procedural;
                if let Some(ph) = &self.photo {
                    self.p.crop = ph.w.min(ph.h) * 5 / 6;
                    let full = self.p.full_crop().min(ph.w.min(ph.h));
                    self.p.crop_x = self.p.crop_x.min(ph.w - full);
                    self.p.crop_y = self.p.crop_y.min(ph.h - full);
                }
                self.p.coverage_mm = 180.0;
                self.tab = Tab::Photo;
                self.flat_dirty = true;
                self.request_process();
            }
            2 => shot("s2_procedural_fit.png"),
            3 => self.flat_view = Some((6.0, Vec2::ZERO)),
            4 => shot("s3_procedural_6x6.png"),
            5 => {
                let n = self.flat_tex.as_ref().map(|f| f.n).unwrap_or(1) as f32;
                self.flat_view = Some((self.flat_sw_w * ctx.pixels_per_point() / n, Vec2::splat(0.3)));
            }
            6 => shot("s4_procedural_1to1.png"),
            7 => {
                self.flat_view = None;
                self.tab = Tab::Preview;
                self.request_render();
            }
            8 => shot("s5_preview.png"),
            _ => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    fn snapshot(&self) -> Snapshot {
        let mut view = self.view.clone();
        view.size = 0;
        Snapshot { kind: self.kind, kind_applied: self.kind_applied, p: self.p.clone(), m: self.m.clone(), view }
    }

    fn reset_history(&mut self) {
        self.history = vec![self.snapshot()];
        self.hist_idx = 0;
    }

    /// Record a step once an edit has settled (no mouse button held, no text field focused),
    /// so one slider drag = one undo step.
    fn commit_history(&mut self, ctx: &egui::Context) {
        if self.history.is_empty() {
            return;
        }
        let busy = ctx.input(|i| i.pointer.any_down()) || ctx.memory(|m| m.focused().is_some());
        if busy {
            return;
        }
        let cur = self.snapshot();
        if self.history[self.hist_idx] != cur {
            self.history.truncate(self.hist_idx + 1);
            self.history.push(cur);
            if self.history.len() > 300 {
                self.history.remove(0);
            }
            self.hist_idx = self.history.len() - 1;
        }
    }

    fn can_undo(&self) -> bool { self.hist_idx > 0 }
    fn can_redo(&self) -> bool { self.hist_idx + 1 < self.history.len() }

    fn restore(&mut self, idx: usize) {
        let s = self.history[idx].clone();
        self.hist_idx = idx;
        let size = self.view.size;
        self.kind = s.kind;
        self.kind_applied = s.kind_applied;
        self.p = s.p;
        self.m = s.m;
        self.view = s.view;
        self.view.size = size;
        self.request_process();
    }

    fn undo(&mut self) {
        if self.can_undo() {
            self.restore(self.hist_idx - 1);
        }
    }

    fn redo(&mut self) {
        if self.can_redo() {
            self.restore(self.hist_idx + 1);
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut, Modifiers};
        // leave Cmd/Ctrl+Z to text fields while one is being edited
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let redo_a = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
        let redo_b = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);
        let undo = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
        // check the shifted chord first: Cmd+Z would also match Cmd+Shift+Z
        if ctx.input_mut(|i| i.consume_shortcut(&redo_a) || i.consume_shortcut(&redo_b)) {
            self.redo();
        } else if ctx.input_mut(|i| i.consume_shortcut(&undo)) {
            self.undo();
        }
    }

    fn open_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Photos", &["jpg", "jpeg", "png", "tif", "tiff", "heic", "heif"])
            .pick_file()
        {
            self.open(path);
        }
    }

    fn open_multi_dialog(&mut self) {
        if let Some(paths) = rfd::FileDialog::new()
            .set_title("Pick 3–6 photos of the same spot, light moved between shots")
            .add_filter("Photos", &["jpg", "jpeg", "png", "tif", "tiff", "heic", "heif"])
            .pick_files()
        {
            self.open_multi(paths);
        }
    }

    /// Multi-light capture: same spot, fixed camera, one light moved to a different side per shot.
    fn open_multi(&mut self, mut paths: Vec<PathBuf>) {
        match paths.len() {
            0 => return,
            1 => return self.open(paths.remove(0)),
            2 => {
                self.status = "Multi-light capture needs at least 3 photos (4–6 is better).".into();
                return;
            }
            _ => {}
        }
        paths.sort();
        self.status = format!("Loading and aligning {} photos…", paths.len());
        if let Some(stem) = paths[0].file_stem() {
            self.name = sanitize(&stem.to_string_lossy());
        }
        self.guess = None;
        self.flat_view = None;
        self.worker.send(Req::LoadMulti(paths.clone()));
        self.photo = None;
        self.maps = None;
        self.preview_tex = None;
        self.setup_open = true;
        self.processing = true;
        self.pending_path = Some(paths[0].clone());
        self.pending_multi = paths;
    }

    fn open(&mut self, path: PathBuf) {
        self.status = format!("Loading {}…", path.file_name().map(|s| s.to_string_lossy()).unwrap_or_default());
        if let Some(stem) = path.file_stem() {
            self.name = sanitize(&stem.to_string_lossy());
        }
        self.pending_multi.clear();
        self.guess = None;
        self.flat_view = None;
        self.worker.send(Req::Load(path.clone()));
        self.photo = None;
        self.maps = None;
        self.preview_tex = None;
        self.setup_open = true;
        self.processing = true;
        self.pending_path = Some(path);
    }

    fn request_process(&mut self) {
        if self.photo.is_some() {
            self.worker.send(Req::Process { p: self.p.clone(), depth_mm: self.m.depth_mm });
            self.processing = true;
        }
    }

    fn request_render(&mut self) {
        if let Some(maps) = &self.maps {
            self.last_render_req = std::time::Instant::now();
            self.renderer.send(RenderJob {
                maps: maps.clone(), props: self.m.clone(), view: self.view.clone(),
                spp: if self.dragging_light { 1 } else { 4 },
            });
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(r) = self.worker.rx.try_recv() {
            match r {
                Resp::Guessed(g) => {
                    // pre-select a confident guess unless the user has chosen a type themselves;
                    // arrives before `Loaded`, so the first processing already uses it
                    if g.confidence >= crate::detect::SURE && !self.kind_user_set && g.kind != self.kind {
                        self.kind = g.kind;
                        self.reset_material();
                    }
                    self.guess = Some(g);
                }
                Resp::Loaded { thumb, w, h, crop, shots } => {
                    let ci = ColorImage::from_rgb([thumb.width() as usize, thumb.height() as usize], thumb.as_raw());
                    let tex = ctx.load_texture("photo", ci, TextureOptions::LINEAR);
                    let path = self.pending_path.take().unwrap_or_default();
                    self.photo = Some(PhotoView { tex, w, h, path });
                    self.shots = shots.into_iter().enumerate().map(|(i, s)| {
                        let ci = ColorImage::from_rgb([s.thumb.width() as usize, s.thumb.height() as usize], s.thumb.as_raw());
                        ShotView { name: s.name, tex: ctx.load_texture(format!("shot{i}"), ci, TextureOptions::LINEAR), shift: s.shift, align_fit: s.align_fit }
                    }).collect();
                    self.p.shot_lights = vec![None; self.shots.len()];
                    self.ps_depth_applied = false;
                    self.p.crop_x = crop.0;
                    self.p.crop_y = crop.1;
                    self.p.crop = self.p.crop.min(w.min(h) * 5 / 6);
                    self.status = format!("Loaded {w}×{h}. Processing…");
                    self.request_process();
                    self.reset_history();
                }
                Resp::Crop(x, y) => {
                    self.p.crop_x = x;
                    self.p.crop_y = y;
                    self.request_process();
                }
                Resp::Processed { maps, info } => {
                    self.processing = false;
                    self.maps = Some(maps);
                    self.info = info;
                    self.map_texs_dirty = true;
                    self.flat_dirty = true;
                    self.status = format!("Processed in {} ms", self.info.ms);
                    // multi-light capture measures the relief: start from it (once per stack)
                    if let Some(ps) = &self.info.ps {
                        if !self.ps_depth_applied && ps.measured_depth_mm > 0.0 {
                            self.ps_depth_applied = true;
                            self.m.depth_mm = ps.measured_depth_mm.clamp(0.005, 5.0);
                            self.request_process();
                        }
                    }
                    self.request_render();
                }
                Resp::Exported(r) => {
                    self.exporting = false;
                    match r {
                        Ok(files) => {
                            self.last_export = files.first().and_then(|f| f.parent().map(|p| p.to_path_buf()));
                            self.status = format!("Exported {} files", files.len());
                        }
                        Err(e) => self.status = format!("Export failed: {e}"),
                    }
                }
                Resp::Error(e) => {
                    self.processing = false;
                    self.setup_open = false;
                    self.status = format!("Error: {e}");
                }
            }
        }
        while let Ok((px, size)) = self.renderer.rx.try_recv() {
            self.last_render_recv = std::time::Instant::now();
            let ci = ColorImage::from_rgba_unmultiplied([size, size], &px);
            match &mut self.preview_tex {
                Some(t) => t.set(ci, TextureOptions::LINEAR),
                None => self.preview_tex = Some(ctx.load_texture("preview", ci, TextureOptions::LINEAR)),
            }
        }
        if self.flat_dirty && self.tab == Tab::Photo {
            self.flat_dirty = false;
            if let Some(m) = &self.maps {
                let imgs = flat_pyramid(m);
                let opt = TextureOptions::LINEAR_REPEAT;
                match &mut self.flat_tex {
                    Some(ft) if ft.levels.len() == imgs.len() => {
                        for (t, img) in ft.levels.iter_mut().zip(imgs) {
                            t.set(img, opt);
                        }
                        ft.n = m.n;
                        ft.mm = m.tile_mm;
                    }
                    _ => {
                        let levels = imgs.into_iter().enumerate().map(|(i, img)| ctx.load_texture(format!("flat{i}"), img, opt)).collect();
                        self.flat_tex = Some(FlatTiles { levels, n: m.n, mm: m.tile_mm });
                    }
                }
            }
        }
        if self.map_texs_dirty && self.tab == Tab::Maps {
            self.map_texs_dirty = false;
            if let Some(m) = &self.maps {
                self.map_texs = map_textures(ctx, m, &self.m);
            }
        }
    }

    fn settings_json(&self) -> serde_json::Value {
        json!({
            "generator": "Flextex",
            "source_photo": self.photo.as_ref().map(|p| p.path.display().to_string()),
            "material_type": self.kind.label(),
            "params": format!("{:?}", self.p),
            "props": format!("{:?}", self.m),
            "tile_mm": self.info.tile_mm,
            "light_from_deg": self.info.light_from_deg,
            "grain_period_px": self.info.period_px,
            "multi_light": self.info.ps.as_ref().map(|ps| json!({
                "photos": self.pending_multi.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                "lights_az_el_deg": ps.lights,
                "fit_residual": ps.residual,
                "rejected_fraction": ps.rejected,
                "measured_depth_mm": ps.measured_depth_mm,
                "shifts_px": self.shots.iter().map(|s| s.shift).collect::<Vec<_>>(),
            })),
        })
    }

    fn export(&mut self) {
        if let Some(dir) = rfd::FileDialog::new().set_title("Choose export folder").pick_folder() {
            self.export_to(dir);
        }
    }

    fn export_to(&mut self, dir: PathBuf) {
        self.exporting = true;
        self.status = format!("Exporting {}px…", self.res);
        self.worker.send(Req::Export {
            p: self.p.clone(), props: self.m.clone(), view: self.view.clone(), dir,
            opt: Options { name: self.name.clone(), png: self.opt_png, u3m: self.opt_u3m, glb: self.opt_glb,
                           mtlx: self.opt_mtlx, u3m_displacement: self.opt_disp },
            res: self.res, settings: self.settings_json(),
        });
    }
}

fn sanitize(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    if t.is_empty() { "material".into() } else { t }
}

fn map_textures(ctx: &egui::Context, m: &Maps, props: &Props) -> Vec<(&'static str, TextureHandle)> {
    let t = crate::export::textures(m, props);
    let n = m.n;
    let gray = |g: &image::GrayImage| {
        let rgb: Vec<u8> = g.as_raw().iter().flat_map(|&v| [v, v, v]).collect();
        ColorImage::from_rgb([n, n], &rgb)
    };
    let h8: Vec<u8> = t.height.as_raw().iter().flat_map(|&v| { let b = (v >> 8) as u8; [b, b, b] }).collect();
    vec![
        ("Base colour", ctx.load_texture("m_base", ColorImage::from_rgb([n, n], t.basecolor.as_raw()), TextureOptions::LINEAR)),
        ("Normal (OpenGL)", ctx.load_texture("m_nrm", ColorImage::from_rgb([n, n], t.normal_gl.as_raw()), TextureOptions::LINEAR)),
        ("Roughness", ctx.load_texture("m_rough", gray(&t.roughness), TextureOptions::LINEAR)),
        ("Height", ctx.load_texture("m_h", ColorImage::from_rgb([n, n], &h8), TextureOptions::LINEAR)),
        ("Ambient occlusion", ctx.load_texture("m_ao", gray(&t.ao), TextureOptions::LINEAR)),
    ]
}

/// Slider row helper: returns true when changed.
fn slider(ui: &mut egui::Ui, label: &str, v: &mut f32, range: std::ops::RangeInclusive<f32>, tip: &str) -> bool {
    ui.horizontal(|ui| {
        let r = ui.add(egui::Slider::new(v, range).text(label));
        if !tip.is_empty() { r.clone().on_hover_text(tip); }
        r.changed()
    }).inner
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        self.autotest_tick(&ctx);
        self.shortcuts(&ctx);

        // drag & drop a photo onto the window
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if dropped.len() > 1 {
            self.open_multi(dropped);
        } else if let Some(p) = dropped.into_iter().next() {
            self.open(p);
        }

        let mut process = false;
        let mut render = false;

        egui::Panel::top("top").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Flextex");
                ui.separator();
                if ui.button(format!("{}  Open photo…", icons::FOLDER_OPEN)).clicked() {
                    self.open_dialog();
                }
                if ui.button(format!("{}  Open multiple photos…", icons::IMAGES))
                    .on_hover_text("Multi-light capture: 3–6 photos of the same spot from a tripod, with the light moved to a different side for each shot. Measures true normals and colour (photometric stereo).")
                    .clicked()
                {
                    self.open_multi_dialog();
                }
                let cmd = if cfg!(target_os = "macos") { "Cmd+" } else { "Ctrl+" };
                if ui.add_enabled(self.can_undo(), egui::Button::new(format!("{}  Undo", icons::UNDO_2))).on_hover_text(format!("{cmd}Z")).clicked() {
                    self.undo();
                }
                if ui.add_enabled(self.can_redo(), egui::Button::new(format!("{}  Redo", icons::REDO_2)))
                    .on_hover_text(if cfg!(target_os = "macos") { "Shift+Cmd+Z" } else { "Ctrl+Y / Ctrl+Shift+Z" }).clicked() {
                    self.redo();
                }
                if !self.shots.is_empty() {
                    ui.label(format!("{} photos", self.shots.len()));
                    if let Some(ps) = &self.info.ps {
                        ps_badge(ui, ps);
                    }
                } else if let Some(ph) = &self.photo {
                    ui.label(ph.path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
                }
                ui.separator();
                if self.processing || self.exporting {
                    ui.spinner();
                }
                ui.label(&self.status);
            });
        });

        egui::Panel::left("controls").resizable(true).default_size(360.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let (p, r) = self.controls(ui);
                process |= p;
                render |= r;
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Preview, "Preview");
                ui.selectable_value(&mut self.tab, Tab::Photo, "Photo & crop");
                if ui.selectable_value(&mut self.tab, Tab::Maps, "Maps").clicked() {
                    self.map_texs_dirty = true;
                }
            });
            ui.separator();
            match self.tab {
                Tab::Preview => {
                    let (p, r) = self.preview_ui(ui);
                    process |= p;
                    render |= r;
                }
                Tab::Photo => {
                    process |= self.photo_ui(ui);
                }
                Tab::Maps => self.maps_ui(ui),
            }
        });

        if self.setup_open {
            process |= self.setup_window(&ctx);
        }

        if process {
            self.request_process();
        } else if render {
            self.request_render();
        }
        self.commit_history(&ctx);
    }
}

impl App {
    /// First-run questions, shown right after a photo is opened.
    fn setup_window(&mut self, ctx: &egui::Context) -> bool {
        let mut changed = false;
        let mut close = false;
        egui::Window::new("New material").collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("A few questions so the defaults fit. Everything can be changed later in the side panel.");
                ui.add_space(8.0);
                ui.strong("What is it?");
                changed |= self.kind_combo(ui, true);
                changed |= self.guess_ui(ui);
                ui.label(egui::RichText::new(self.kind.hint()).weak());
                ui.add_space(8.0);
                ui.strong("What colour is it really?");
                changed |= self.color_ui(ui);
                ui.add_space(8.0);
                ui.strong("How big are the features?");
                changed |= self.scale_ui(ui);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Done").clicked() {
                        close = true;
                    }
                    if self.processing {
                        ui.spinner();
                        ui.label("processing…");
                    }
                });
            });
        if close {
            self.setup_open = false;
        }
        changed
    }

    /// Material type picker. `apply` = load that type's defaults on change (only in the first-run
    /// setup, before anything is tuned); otherwise the type changes and settings are kept.
    fn kind_combo(&mut self, ui: &mut egui::Ui, apply: bool) -> bool {
        let before = self.kind;
        egui::ComboBox::from_id_salt("kind").width(260.0).selected_text(self.kind.label()).show_ui(ui, |ui| {
            for k in Kind::ALL {
                ui.selectable_value(&mut self.kind, k, k.label());
            }
        });
        if self.kind != before {
            self.kind_user_set = true;
        }
        if self.kind != before && apply {
            self.reset_material();
            true
        } else {
            false
        }
    }

    /// "Looks like: Wood" under the type picker: confirms a guess that was pre-selected, or offers
    /// one the user can take with a click. Hidden when the guess isn't confident.
    fn guess_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(g) = &self.guess else { return false };
        if g.confidence < crate::detect::MAYBE {
            return false;
        }
        let (kind, why) = (g.kind, g.why.clone());
        let tip = format!("Guessed from the photo: {why}. Confidence {:.0}%.", g.confidence * 100.0);
        let col = Color32::from_rgb(150, 190, 230);
        let mut take = false;
        ui.horizontal(|ui| {
            if kind == self.kind {
                ui.label(egui::RichText::new(format!("{}  Looks like: {}", icons::SPARKLES, kind.label())).small().color(col))
                    .on_hover_text(tip);
            } else {
                ui.label(egui::RichText::new(format!("{}  Looks like: {}?", icons::SPARKLES, kind.label())).small().color(col))
                    .on_hover_text(tip.clone());
                take = ui.small_button("Use it").on_hover_text(tip).clicked();
            }
        });
        if take {
            self.kind = kind;
            self.kind_user_set = true;
            self.reset_material();
        }
        take
    }

    /// Load the current type's defaults for finish, relief, light transport and colour detail.
    /// Keeps colour, emission colour, scale, crop and light choices; with a multi-light capture
    /// the measured depth is kept too.
    fn reset_material(&mut self) {
        let keep_color = self.p.color;
        let keep_emis = self.m.emission_color;
        let keep_scale = (self.p.grain_mm, self.p.crop_mm);
        material::apply_kind(self.kind, &mut self.p, &mut self.m);
        self.p.color = keep_color;
        self.m.emission_color = keep_emis;
        (self.p.grain_mm, self.p.crop_mm) = keep_scale;
        if let Some(ps) = &self.info.ps {
            if ps.measured_depth_mm > 0.0 {
                self.m.depth_mm = ps.measured_depth_mm.clamp(0.005, 5.0);
            }
        }
        self.kind_applied = self.kind;
    }

    fn color_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let mut custom = self.p.color.is_some();
        ui.horizontal(|ui| {
            changed |= ui.radio_value(&mut custom, false, "Use the photo's colour").changed();
            changed |= ui.radio_value(&mut custom, true, "I know it:").changed();
            if custom {
                let mut c = self.p.color.unwrap_or([156, 175, 136]);
                if ui.color_edit_button_srgb(&mut c).changed() {
                    changed = true;
                }
                let mut hex = format!("{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
                let r = ui.add(egui::TextEdit::singleline(&mut hex).desired_width(96.0).char_limit(7).font(egui::TextStyle::Monospace));
                if r.changed() {
                    if let Some(v) = parse_hex(&hex) {
                        c = v;
                        changed = true;
                    }
                }
                self.p.color = Some(c);
            } else {
                self.p.color = None;
            }
        });
        ui.label(egui::RichText::new("Phone photos shift colour; typing the real value is more faithful.").weak().small());
        changed
    }

    fn scale_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            changed |= ui.radio_value(&mut self.p.scale_mode, ScaleMode::GrainSize, "Grain / feature size").changed();
            changed |= ui.radio_value(&mut self.p.scale_mode, ScaleMode::CropWidth, "Width of crop").changed();
        });
        match self.p.scale_mode {
            ScaleMode::GrainSize => {
                changed |= ui.add(egui::DragValue::new(&mut self.p.grain_mm).range(0.05..=50.0).speed(0.02).suffix(" mm"))
                    .on_hover_text("Typical size of one bump / cell / thread in the texture").changed();
            }
            ScaleMode::CropWidth => {
                changed |= ui.add(egui::DragValue::new(&mut self.p.crop_mm).range(1.0..=2000.0).speed(0.5).suffix(" mm"))
                    .on_hover_text("Real width of the square shown on the Photo & crop tab (measure with a ruler in frame)").changed();
            }
        }
        if self.info.tile_mm > 0.0 {
            ui.label(egui::RichText::new(format!("One texture tile ≈ {:.1} mm", self.info.tile_mm)).weak());
        }
        changed
    }

    /// Side panel. Returns (needs reprocess, needs re-render).
    fn controls(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut pr = false;
        let mut rr = false;
        ui.add_space(4.0);
        egui::CollapsingHeader::new("Material").default_open(true).show(ui, |ui| {
            ui.horizontal(|ui| {
                self.kind_combo(ui, false);
                let stale = self.kind != self.kind_applied;
                let label = if stale { egui::RichText::new(format!("{}  Reset", icons::ROTATE_CCW)).strong() } else { egui::RichText::new(format!("{}  Reset", icons::ROTATE_CCW)) };
                let tip = format!(
                    "Load the {} defaults: roughness, depth, metalness, coat, sheen, transmission, subsurface, emission and colour detail.\nKeeps your colour, scale, crop and light. Undo (Cmd+Z / Ctrl+Z) brings your settings back.",
                    self.kind.label());
                if ui.button(label).on_hover_text(tip).clicked() {
                    self.reset_material();
                    pr = true;
                }
            });
            ui.label(egui::RichText::new(self.kind.hint()).weak());
            if self.kind != self.kind_applied {
                ui.label(egui::RichText::new(format!("{}  Settings are still tuned for {}. Press Reset to load {} defaults.",
                    icons::TRIANGLE_ALERT, self.kind_applied.label(), self.kind.label())).small().color(Color32::from_rgb(230, 190, 90)));
            }
            ui.add_space(4.0);
            pr |= self.color_ui(ui);
        });
        egui::CollapsingHeader::new("Scale").default_open(true).show(ui, |ui| {
            pr |= self.scale_ui(ui);
        });
        if self.focus_repeat {
            ui.scroll_to_cursor(Some(egui::Align::Min));
        }
        egui::CollapsingHeader::new("Repeat & crop").default_open(true).show(ui, |ui| {
            pr |= self.repeat_ui(ui);
        });
        egui::CollapsingHeader::new("Surface relief").default_open(true).show(ui, |ui| {
            pr |= ui.add(egui::Slider::new(&mut self.m.depth_mm, 0.005..=5.0).logarithmic(true).text("Depth (mm)"))
                .on_hover_text("Peak-to-valley height of the texture. Drives the normal map strength and the height/displacement export.").changed();
            if self.info.rms_tilt_deg > 0.0 {
                ui.label(egui::RichText::new(format!("average slope {:.1}°", self.info.rms_tilt_deg)).weak());
            }
            pr |= ui.checkbox(&mut self.p.flip_height, format!("{}  Flip bumps and dents", icons::FLIP_VERTICAL_2)).changed();
            ui.collapsing("Recovery (advanced)", |ui| {
                pr |= slider(ui, "Directional shading", &mut self.p.sfs_mix, 0.0..=1.0,
                    "How much to trust shape-from-shading along the light vs. 'dark = low'.");
                pr |= slider(ui, "Isotropy", &mut self.p.iso, 0.0..=1.0,
                    "Even out detail across directions. Lower for directional textures (weaves, brushed metal, wood).");
                pr |= slider(ui, "Regularisation", &mut self.p.sfs_reg, 0.02..=1.0, "Higher = fewer streaks, softer relief.");
                pr |= slider(ui, "Denoise (px)", &mut self.p.denoise, 0.0..=4.0, "Blur before recovering height. Raise for noisy photos.");
            });
        });
        if !self.shots.is_empty() {
            egui::CollapsingHeader::new("Lights (multi-light capture)").default_open(true).show(ui, |ui| {
                pr |= self.lights_ui(ui);
            });
        } else {
        egui::CollapsingHeader::new("Light in the photo").default_open(false).show(ui, |ui| {
            ui.label(format!(
                "Detected: light from {:.0}°{}",
                self.info.light_from_deg,
                if self.info.detected_light_known { "" } else { " (side uncertain)" }
            ));
            let mut ov = self.p.light_override.is_some();
            if ui.checkbox(&mut ov, "Override").changed() {
                self.p.light_override = if ov { Some(self.info.light_from_deg) } else { None };
                pr = true;
            }
            if let Some(a) = &mut self.p.light_override {
                pr |= ui.add(egui::Slider::new(a, 0.0..=360.0).suffix("°").text("from")).changed();
                ui.label(egui::RichText::new("0° = from the right, 90° = from the bottom (image coords).").weak().small());
            }
            ui.label(egui::RichText::new(format!(
                "Re-render match with photo: {:.2}  ·  directional shading {:.2}  ·  grain {:.1} px  ·  tile {} px from a {} px crop",
                self.info.match_corr, self.info.aniso, self.info.period_px, self.info.t, self.info.crop_px)).weak().small());
        });
        }
        egui::CollapsingHeader::new("Finish").default_open(true).show(ui, |ui| {
            pr |= slider(ui, "Roughness on peaks", &mut self.p.rough_peak, 0.0..=1.0, "");
            pr |= slider(ui, "Roughness in crevices", &mut self.p.rough_crevice, 0.0..=1.0, "");
            rr |= slider(ui, "Metalness", &mut self.m.metalness, 0.0..=1.0, "1 for metals and anodized; 0 for paint, plastic, fabric.");
            rr |= slider(ui, "Specular", &mut self.m.specular_weight, 0.0..=1.0, "");
            rr |= slider(ui, "IOR", &mut self.m.ior, 1.0..=2.5, "1.5 plastic/glass, 1.33 water, 1.6 car clear coat");
            rr |= slider(ui, "Clear coat", &mut self.m.coat_weight, 0.0..=1.0, "Lacquer / glaze / car-paint clear layer");
            rr |= slider(ui, "Coat roughness", &mut self.m.coat_roughness, 0.0..=1.0, "");
            rr |= slider(ui, "Sheen", &mut self.m.sheen_weight, 0.0..=1.0, "Soft rim from fibres (fabric, velvet)");
            rr |= slider(ui, "Sheen roughness", &mut self.m.sheen_roughness, 0.0..=1.0, "");
        });
        egui::CollapsingHeader::new("Light transport").default_open(false).show(ui, |ui| {
            rr |= slider(ui, "Transmission (clear)", &mut self.m.transmission_weight, 0.0..=1.0, "See-through: glass, clear plastic. Base colour tints it.");
            rr |= slider(ui, "Subsurface (translucent)", &mut self.m.subsurface_weight, 0.0..=1.0, "Light scatters inside: frosted plastic, wax, skin, paper.");
            rr |= ui.add(egui::Slider::new(&mut self.m.subsurface_radius_mm, 0.05..=20.0).logarithmic(true).text("Scatter distance (mm)")).changed();
            rr |= ui.add(egui::Slider::new(&mut self.m.emission_strength, 0.0..=20.0).logarithmic(true).text("Emission")).changed();
            ui.horizontal(|ui| {
                ui.label("Emission colour");
                rr |= ui.color_edit_button_srgb(&mut self.m.emission_color).changed();
                rr |= ui.checkbox(&mut self.m.emission_textured, "× texture").changed();
            });
        });
        egui::CollapsingHeader::new("Colour detail").default_open(false).show(ui, |ui| {
            pr |= slider(ui, "Tone from relief", &mut self.p.tone_from_height, 0.0..=1.0, "Lighter peaks, darker crevices in the base colour");
            pr |= slider(ui, "Photo colour variation", &mut self.p.photo_color_var, 0.0..=1.0, "0 = flat colour, 1 = keep the photo's own colour variation (wood, stone)");
            pr |= slider(ui, "Ambient occlusion", &mut self.p.ao, 0.0..=1.0, "");
        });
        if self.focus_grade {
            ui.scroll_to_cursor(Some(egui::Align::Min));
        }
        egui::CollapsingHeader::new("Colour adjust").default_open(false)
            .open(if self.focus_grade { Some(true) } else { None }).show(ui, |ui| {
            pr |= self.grade_ui(ui);
        });
        ui.separator();
        ui.heading("Export");
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.text_edit_singleline(&mut self.name);
        });
        ui.horizontal(|ui| {
            ui.label("Resolution");
            let options: &[usize] = if self.p.synthesized() { &[2048, 4096, 8192] } else { &[1024, 2048, 4096] };
            for &r in options {
                ui.selectable_value(&mut self.res, r, format!("{r}"));
            }
            if !options.contains(&self.res) {
                self.res = options[1];
            }
        });
        ui.checkbox(&mut self.opt_u3m, format!("U3M (KeyShot {} Import Material)", icons::CHEVRON_RIGHT));
        ui.indent("disp", |ui| {
            ui.add_enabled(self.opt_u3m, egui::Checkbox::new(&mut self.opt_disp, "include displacement"));
        });
        ui.checkbox(&mut self.opt_png, "PNG texture set (Material Graph)");
        ui.checkbox(&mut self.opt_glb, format!("glTF .glb (KeyShot {} Import, other apps)", icons::CHEVRON_RIGHT));
        ui.checkbox(&mut self.opt_mtlx, "MaterialX / OpenPBR (.mtlx)");
        let can = self.maps.is_some() && !self.exporting;
        if ui.add_enabled(can, egui::Button::new(format!("{}  Export…", icons::DOWNLOAD))).clicked() {
            self.export();
        }
        if let Some(d) = &self.last_export {
            if ui.link(format!("Show {}", d.display())).clicked() {
                reveal(d);
            }
        }
        if self.m.emission_strength > 0.0 && self.opt_u3m {
            ui.label(egui::RichText::new(format!("{}  U3M has no emission; use the .glb or .mtlx for glow.", icons::TRIANGLE_ALERT)).weak().small());
        }
        (pr, rr)
    }

    /// Viewport. Returns (needs reprocess, needs re-render).
    fn preview_ui(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut pr = false;
        let mut rr = false;
        ui.horizontal_wrapped(|ui| {
            rr |= ui.selectable_value(&mut self.view.shape, Shape::Sphere, "Sphere").changed();
            rr |= ui.selectable_value(&mut self.view.shape, Shape::Cube, "Cube").changed();
            ui.separator();
            let label = if self.view.shape == Shape::Sphere { "Ball Ø (mm)" } else { "Cube edge (mm)" };
            rr |= ui.add(egui::Slider::new(&mut self.view.object_mm, 5.0..=1000.0).logarithmic(true).text(label))
                .on_hover_text("Size of the preview object only. Doesn't change the exported material.").changed();
            ui.separator();
            // texture size = real-world size of one texture tile; this IS exported
            let old = self.info.tile_mm;
            if self.p.synthesized() {
                pr |= ui.add(egui::Slider::new(&mut self.p.coverage_mm, 20.0..=3000.0).logarithmic(true).text("Texture size (mm)"))
                    .on_hover_text("Area the large non-repeating texture covers. Exported.").changed();
            } else if old > 0.0 {
                let mut tile = old;
                let r = ui.add(egui::Slider::new(&mut tile, 1.0..=2000.0).logarithmic(true).text("Texture tile (mm)"))
                    .on_hover_text("Real-world size of one texture repeat. Exported (U3M size, glTF UV repeat). Relief depth scales with it so the bump strength stays the same.");
                if r.changed() && tile > 0.0 {
                    let k = tile / old;
                    match self.p.scale_mode {
                        ScaleMode::GrainSize => self.p.grain_mm *= k,
                        ScaleMode::CropWidth => self.p.crop_mm *= k,
                    }
                    self.m.depth_mm *= k;
                    self.info.tile_mm = tile;
                    pr = true;
                }
            }
            rr |= ui.checkbox(&mut self.view.ruler, "Ruler").changed();
        });
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("lighting").selected_text(self.view.lighting.label()).show_ui(ui, |ui| {
                for l in Lighting::ALL {
                    rr |= ui.selectable_value(&mut self.view.lighting, l, l.label()).changed();
                }
            });
            rr |= ui.add(egui::Slider::new(&mut self.view.light_intensity, 0.1..=4.0).logarithmic(true).text("Lights")).changed();
            rr |= ui.add(egui::Slider::new(&mut self.view.env_intensity, 0.0..=4.0).text("Environment")).changed();
            ui.separator();
            egui::ComboBox::from_id_salt("floor").selected_text(self.view.floor.label()).show_ui(ui, |ui| {
                for f in Floor::ALL {
                    rr |= ui.selectable_value(&mut self.view.floor, f, f.label()).changed();
                }
            });
            ui.separator();
            rr |= ui.add(egui::Slider::new(&mut self.view.exposure, 0.2..=4.0).logarithmic(true).text("Exposure")).changed();
        });
        let avail = ui.available_size();
        let side = avail.x.min(avail.y - 24.0).max(200.0);
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::click_and_drag());
        // render at the screen's pixel density (capped), in steps so resizing doesn't thrash
        let want = (((side * ui.ctx().pixels_per_point()) / 64.0).round() as usize * 64).clamp(256, 1280);
        if want != self.view.size {
            self.view.size = want;
            rr = true;
        }
        if let Some(t) = &self.preview_tex {
            ui.painter().image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            // ruler labels
            let dark_bg = matches!(self.view.floor, Floor::BlackGloss | Floor::Mirror) || self.view.lighting == Lighting::DarkStrips;
            let col = if dark_bg { Color32::from_gray(230) } else { Color32::from_gray(20) };
            for ((x, y), text) in crate::preview::ruler_labels(&self.view) {
                let p = rect.min + Vec2::new(x * rect.width(), y * rect.height());
                ui.painter().text(p, egui::Align2::CENTER_TOP, text, egui::FontId::proportional(13.0), col);
            }
        } else {
            ui.painter().rect_filled(rect, 4.0, Color32::from_gray(40));
            let msg = if self.photo.is_none() { "Open or drop a photo" } else { "Processing…" };
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(18.0), Color32::GRAY);
        }
        // drag to place the key light (past the ring = behind the object)
        if let Some(pos) = resp.interact_pointer_pos() {
            if resp.dragged() || resp.clicked() {
                let x = (pos.x - rect.center().x) / (rect.width() * 0.25);
                let y = -(pos.y - rect.center().y) / (rect.height() * 0.25);
                self.view.light = [x.clamp(-1.98, 1.98), y.clamp(-1.98, 1.98)];
                self.dragging_light = resp.dragged();
                rr = true;
            }
        }
        if resp.drag_stopped() {
            self.dragging_light = false;
            rr = true;
        }
        ui.painter().circle_stroke(rect.center(), rect.width() * 0.25, Stroke::new(1.0, Color32::from_white_alpha(28)));
        let lp = Pos2::new(rect.center().x + self.view.light[0] * rect.width() * 0.25,
                           rect.center().y - self.view.light[1] * rect.height() * 0.25);
        ui.painter().circle_stroke(lp, 7.0, Stroke::new(2.0, Color32::from_rgb(255, 210, 90)));
        ui.label(egui::RichText::new("Drag on the preview to move the key light; past the faint ring = behind the object. The rest of the rig follows it.").weak().small());
        (pr, rr)
    }

    fn photo_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(ph) = &self.photo else {
            ui.label("No photo yet.");
            return false;
        };
        let mut pr = false;
        ui.horizontal(|ui| {
            if ui.button("Auto crop").on_hover_text("Pick the sharpest, most evenly lit square").clicked() {
                self.worker.send(Req::AutoCrop { full: self.p.full_crop() });
            }
            ui.label(egui::RichText::new("Drag to move the square, drag a corner to resize it. Arrow = light direction found in the photo.").weak());
            ui.separator();
            ui.checkbox(&mut self.flat_edges, format!("{}  Grid lines", icons::GRID_2X2))
                .on_hover_text("Lines where the texture repeats, on the tiling preview");
        });
        // photo on the left, flat tiling swatch on the right
        let area = ui.available_rect_before_wrap();
        let gap = 18.0;
        let label_h = 72.0;
        let right_w = ((area.width() - gap) * 0.45).min(area.height() - label_h).max(160.0);
        let left_w = area.width() - gap - right_w;
        let (tw, th) = (ph.w as f32, ph.h as f32);
        let s = (left_w / tw).min((area.height() - 8.0) / th);
        let rect = Rect::from_min_size(area.min, Vec2::new(tw * s, th * s));
        let resp = ui.interact(rect, egui::Id::unique("photo_drag"), Sense::drag());
        ui.painter().image(ph.tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        let full = self.p.full_crop().min(ph.w.min(ph.h));
        if resp.dragged() {
            let d = resp.drag_delta() / s;
            self.p.crop_x = (self.p.crop_x as f32 + d.x).clamp(0.0, (ph.w - full) as f32) as usize;
            self.p.crop_y = (self.p.crop_y as f32 + d.y).clamp(0.0, (ph.h - full) as f32) as usize;
        }
        if resp.drag_stopped() {
            pr = true;
        }
        let r = Rect::from_min_size(
            rect.min + Vec2::new(self.p.crop_x as f32 * s, self.p.crop_y as f32 * s),
            Vec2::splat(full as f32 * s),
        );
        ui.painter().rect_stroke(r, 0.0, Stroke::new(2.0, Color32::from_rgb(255, 210, 90)), egui::StrokeKind::Middle);
        let inner = Rect::from_min_size(r.min, Vec2::splat(self.p.crop as f32 * s));
        ui.painter().rect_stroke(inner, 0.0, Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 210, 90, 120)), egui::StrokeKind::Middle);
        // corner handles: drag to resize the square, the opposite corner stays put
        let max_crop = ph.w.min(ph.h) * 5 / 6;
        let corners = [(r.left_top(), r.right_bottom()), (r.right_top(), r.left_bottom()),
                       (r.right_bottom(), r.left_top()), (r.left_bottom(), r.right_top())];
        for (i, (corner, anchor)) in corners.into_iter().enumerate() {
            let hr = Rect::from_center_size(corner, Vec2::splat(14.0));
            let h = ui.interact(hr, egui::Id::unique(("crop_handle", i)), Sense::drag());
            let hot = h.hovered() || h.dragged();
            ui.painter().rect_filled(Rect::from_center_size(corner, Vec2::splat(if hot { 11.0 } else { 9.0 })), 2.0,
                Color32::from_rgb(255, 210, 90));
            ui.painter().rect_stroke(Rect::from_center_size(corner, Vec2::splat(if hot { 11.0 } else { 9.0 })), 2.0,
                Stroke::new(1.0, Color32::from_gray(30)), egui::StrokeKind::Outside);
            if hot {
                ui.ctx().set_cursor_icon(if i % 2 == 0 { egui::CursorIcon::ResizeNwSe } else { egui::CursorIcon::ResizeNeSw });
            }
            if h.dragged() {
                if let Some(pos) = h.interact_pointer_pos() {
                    let to_px = |q: Pos2| ((q.x - rect.left()) / s, (q.y - rect.top()) / s);
                    let (crop, x, y) = crop_from_handle(to_px(anchor), to_px(pos), (ph.w, ph.h), &self.p, max_crop);
                    self.p.crop = crop;
                    self.p.crop_x = x;
                    self.p.crop_y = y;
                }
            }
            if h.drag_stopped() {
                pr = true;
            }
        }
        if self.p.synthesized() {
            // the wider area the patches come from
            let q = crate::synth::source_params(&self.p, ph.w, ph.h);
            let qf = q.full_crop().min(ph.w.min(ph.h));
            let sr = Rect::from_min_size(rect.min + Vec2::new(q.crop_x as f32 * s, q.crop_y as f32 * s), Vec2::splat(qf as f32 * s));
            dashed_rect(ui.painter(), sr, Color32::from_rgba_unmultiplied(255, 210, 90, 170));
            ui.painter().text(sr.left_top() + Vec2::new(4.0, 4.0), egui::Align2::LEFT_TOP, if self.p.repeat == RepeatMode::Procedural { "learns from" } else { "patch source" },
                egui::FontId::proportional(12.0), Color32::from_rgb(255, 210, 90));
        }
        // light arrow (pointing from where the light comes); one per photo for a multi-light capture
        if let Some(ps) = self.info.ps.as_ref().filter(|_| self.maps.is_some()) {
            let c = r.center();
            for (i, l) in ps.lights.iter().enumerate() {
                let a = l[0].to_radians();
                let from = c + Vec2::new(a.cos(), a.sin()) * r.width() * 0.45;
                ui.painter().arrow(from, (c - from) * 0.45, Stroke::new(2.5, shot_color(i)));
                let label = from + Vec2::new(a.cos(), a.sin()) * 12.0;
                ui.painter().text(label, egui::Align2::CENTER_CENTER, format!("{}", i + 1), egui::FontId::proportional(15.0), shot_color(i));
            }
        } else if self.maps.is_some() {
            let a = self.info.light_from_deg.to_radians();
            let c = r.center();
            let from = c + Vec2::new(a.cos(), a.sin()) * r.width() * 0.45;
            ui.painter().arrow(from, (c - from) * 0.6, Stroke::new(3.0, Color32::from_rgb(255, 240, 120)));
        }

        // flat swatch: scroll / pinch to zoom (up to 6 x 6 copies, down to 4 screen px per map
        // pixel), drag to move, double-click to fit
        let sw = Rect::from_min_size(Pos2::new(area.min.x + left_w + gap, area.min.y), Vec2::splat(right_w));
        self.flat_sw_w = sw.width();
        match &self.flat_tex {
            Some(ft) => {
                let fit = if self.p.synthesized() { 2.0 } else { 3.0 };
                let ppp = ui.ctx().pixels_per_point();
                let one_to_one = sw.width() * ppp / ft.n as f32;
                let (zmin, zmax) = ((one_to_one / 4.0).min(fit), 6.0f32);
                let (mut zoom, mut pan) = self.flat_view.unwrap_or((fit, Vec2::ZERO));
                let mut moved = false;
                let resp = ui.interact(sw, egui::Id::unique("flat_swatch"), Sense::click_and_drag())
                    .on_hover_text("Scroll or pinch to zoom, drag to move, double-click to fit");
                if resp.hovered() {
                    let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
                    let factor = pinch * (scroll * 0.003).exp();
                    if (factor - 1.0).abs() > 1e-4 {
                        let z = (zoom / factor).clamp(zmin, zmax);
                        if let Some(pos) = resp.hover_pos() {
                            // keep the point under the cursor in place
                            let rel = (pos - sw.min) / sw.width();
                            pan += rel * (zoom - z);
                        }
                        zoom = z;
                        moved = true;
                    }
                }
                if resp.dragged() {
                    pan -= resp.drag_delta() / sw.width() * zoom;
                    moved = true;
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                } else if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
                if moved {
                    self.flat_view = Some((zoom, Vec2::new(pan.x.rem_euclid(1.0), pan.y.rem_euclid(1.0))));
                }
                if resp.double_clicked() {
                    self.flat_view = None;
                    (zoom, pan) = (fit, Vec2::ZERO);
                }
                // mip level: about one map pixel (or more) per screen pixel
                let texels_per_px = ft.n as f32 * zoom / (sw.width() * ppp);
                let lvl = (texels_per_px.max(1.0).log2().floor() as usize).min(ft.levels.len() - 1);
                let p = ui.painter_at(sw);
                p.image(ft.levels[lvl].id(), sw, Rect::from_min_size(pan.to_pos2(), Vec2::splat(zoom)), Color32::WHITE);
                if self.flat_edges {
                    let col = Color32::from_rgba_unmultiplied(255, 255, 255, 110);
                    for k in (pan.x.floor() as i32 + 1)..=((pan.x + zoom).ceil() as i32 - 1) {
                        let x = sw.left() + (k as f32 - pan.x) / zoom * sw.width();
                        p.line_segment([Pos2::new(x, sw.top()), Pos2::new(x, sw.bottom())], Stroke::new(1.0, col));
                    }
                    for k in (pan.y.floor() as i32 + 1)..=((pan.y + zoom).ceil() as i32 - 1) {
                        let y = sw.top() + (k as f32 - pan.y) / zoom * sw.height();
                        p.line_segment([Pos2::new(sw.left(), y), Pos2::new(sw.right(), y)], Stroke::new(1.0, col));
                    }
                }
                // zoom presets, top right of the swatch
                let centre = pan + Vec2::splat(zoom / 2.0);
                let set = |z: f32| Some((z, centre - Vec2::splat(z / 2.0)));
                let mut new_view = None;
                let bw = 64.0;
                let mut br = Rect::from_min_size(Pos2::new(sw.right() - 3.0 * (bw + 4.0), sw.top() + 6.0), Vec2::new(bw, 22.0));
                if ui.put(br, egui::Button::new(format!("{}  6 × 6", icons::ZOOM_OUT)).small())
                    .on_hover_text("Zoom out to 6 × 6 copies: repeats and tiling artefacts show up").clicked() {
                    new_view = Some(set(6.0));
                }
                br = br.translate(Vec2::new(bw + 4.0, 0.0));
                if ui.put(br, egui::Button::new(format!("{}  Fit", icons::SCAN)).small())
                    .on_hover_text(format!("Back to {fit} × {fit}")).clicked() {
                    new_view = Some(None);
                }
                br = br.translate(Vec2::new(bw + 4.0, 0.0));
                if ui.put(br, egui::Button::new(format!("{}  1:1", icons::ZOOM_IN)).small())
                    .on_hover_text("One map pixel per screen pixel: the full detail of the texture").clicked() {
                    new_view = Some(set(one_to_one.clamp(zmin, zmax)));
                }
                if let Some(v) = new_view {
                    self.flat_view = v.map(|(z, q)| (z, Vec2::new(q.x.rem_euclid(1.0), q.y.rem_euclid(1.0))));
                }

                let p = ui.painter();
                let mm = ft.mm;
                let shown = mm * zoom;
                let z = trim_num((zoom * 10.0).round() / 10.0);
                let what = if self.p.repeat == RepeatMode::Procedural {
                    format!("Procedural texture: {:.0} mm", mm)
                } else if self.p.synthesized() {
                    format!("Large texture: {:.0} mm", mm)
                } else {
                    format!("Seamless tile: {:.1} mm", mm)
                };
                let text = if zoom < 0.95 {
                    format!("{what}, showing {:.0}% of one copy", zoom * 100.0)
                } else if self.p.synthesized() {
                    format!("{what}, shown {z} × {z} so you can check that its edges wrap")
                } else {
                    format!("{what}, repeated {z} × {z}")
                };
                let ty = sw.bottom() + 8.0;
                p.text(Pos2::new(sw.left(), ty), egui::Align2::LEFT_TOP, text, egui::FontId::proportional(13.0), ui.visuals().text_color());
                // scale bar, for the width actually shown
                let bar_mm = nice_len(shown / 4.0);
                let bar_px = bar_mm / shown * sw.width();
                let by = ty + 26.0;
                let x0 = sw.left();
                let st = Stroke::new(2.0, ui.visuals().text_color());
                p.line_segment([Pos2::new(x0, by), Pos2::new(x0 + bar_px, by)], st);
                p.line_segment([Pos2::new(x0, by - 5.0), Pos2::new(x0, by + 5.0)], st);
                p.line_segment([Pos2::new(x0 + bar_px, by - 5.0), Pos2::new(x0 + bar_px, by + 5.0)], st);
                let lbl = if bar_mm >= 10.0 { format!("{} cm", trim_num(bar_mm / 10.0)) } else { format!("{} mm", trim_num(bar_mm)) };
                p.text(Pos2::new(x0 + bar_px + 8.0, by), egui::Align2::LEFT_CENTER, lbl, egui::FontId::proportional(12.0), ui.visuals().weak_text_color());
                let px_per_texel = one_to_one / zoom;
                let detail = if px_per_texel >= 0.95 {
                    format!("full map resolution ({} px), {} screen px per map px", ft.n, trim_num((px_per_texel * 10.0).round() / 10.0))
                } else {
                    format!("{:.0}% of map resolution ({} px)", px_per_texel * 100.0, ft.n)
                };
                p.text(Pos2::new(x0, by + 12.0), egui::Align2::LEFT_TOP, detail, egui::FontId::proportional(12.0), ui.visuals().weak_text_color());
            }
            None => {
                let p = ui.painter();
                p.rect_filled(sw, 4.0, Color32::from_gray(40));
                p.text(sw.center(), egui::Align2::CENTER_CENTER, "Tiling preview appears after processing",
                    egui::FontId::proportional(14.0), Color32::GRAY);
            }
        }
        ui.allocate_rect(area, Sense::hover());
        pr
    }

    fn maps_ui(&mut self, ui: &mut egui::Ui) {
        if self.map_texs.is_empty() {
            ui.label("Maps appear after processing.");
            return;
        }
        let w = ((ui.available_width() - 24.0) / 3.0).max(120.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("maps").spacing([8.0, 8.0]).show(ui, |ui| {
                for (i, (name, tex)) in self.map_texs.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.label(*name);
                        ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(w)));
                    });
                    if i % 3 == 2 {
                        ui.end_row();
                    }
                }
            });
        });
    }
}

fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn reveal(p: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(p).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(p).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(p).spawn();
}

// ------------------------------------------------------------------ multi-light capture UI

fn shot_color(i: usize) -> Color32 {
    const C: [Color32; 6] = [
        Color32::from_rgb(255, 210, 90), Color32::from_rgb(120, 200, 255), Color32::from_rgb(255, 130, 130),
        Color32::from_rgb(140, 230, 140), Color32::from_rgb(220, 150, 255), Color32::from_rgb(255, 170, 90),
    ];
    C[i % C.len()]
}

/// "PHOTOMETRIC · fit 2.3%" chip: how well one colour + one surface tilt per pixel explains all the photos.
fn ps_badge(ui: &mut egui::Ui, ps: &PsInfo) {
    let (text, col) = match ps.residual {
        Some(r) => {
            let col = if r < 0.06 { Color32::from_rgb(60, 150, 85) } else if r < 0.12 { Color32::from_rgb(180, 140, 30) } else { Color32::from_rgb(185, 65, 55) };
            (format!("PHOTOMETRIC · fit {:.1}%", r * 100.0), col)
        }
        None => ("PHOTOMETRIC · 3 photos, no check".to_string(), Color32::from_rgb(105, 105, 115)),
    };
    let tip = format!(
        "Normals and colour measured from the photos (photometric stereo).\n\
         Fit residual = how far the photos are from one colour + one surface tilt per pixel (relative RMS).\n\
         Under ~6% is a good capture. Higher means a light direction is off, the camera moved, or the surface is glossy.\n\
         {:.1}% of samples were dropped as shadow, highlight or clipped.{}",
        ps.rejected * 100.0,
        if ps.residual.is_none() { "\nWith exactly 3 photos the fit is always exact, so there is nothing to check: add a 4th." } else { "" });
    ui.add(egui::Button::new(egui::RichText::new(text).color(Color32::WHITE).small().strong()).fill(col).sense(Sense::hover()))
        .on_hover_text(tip);
}

impl App {
    /// Per-photo light directions for a multi-light capture. Returns true when the solve must rerun.
    fn lights_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut pr = false;
        let ps = self.info.ps.clone();
        if let Some(ps) = &ps {
            ps_badge(ui, ps);
            ui.label(egui::RichText::new(format!(
                "Re-render match {:.2}  ·  measured depth ≈ {:.3} mm  ·  grain {:.1} px",
                self.info.match_corr, ps.measured_depth_mm, self.info.period_px)).weak().small());
            if ps.measured_depth_mm > 0.0 && (self.m.depth_mm - ps.measured_depth_mm).abs() > 0.002 {
                if ui.small_button(format!("Use measured depth ({:.3} mm)", ps.measured_depth_mm))
                    .on_hover_text("Relief measured from the photos. Depends on the scale (grain size / crop width) and on the light heights being right.")
                    .clicked()
                {
                    self.m.depth_mm = ps.measured_depth_mm.clamp(0.005, 5.0);
                    pr = true;
                }
            }
        }
        let r = ui.add(egui::Slider::new(&mut self.p.ps_elev, 10.0..=80.0).suffix("°").text("Light height"))
            .on_hover_text("Elevation of the lamp above the surface, for photos without an override. 45° = lamp as high as it is far away. Sets the overall relief strength.");
        pr |= r.drag_stopped() || (r.changed() && !r.dragged());
        ui.add_space(4.0);
        let n = self.shots.len();
        if self.p.shot_lights.len() != n {
            self.p.shot_lights.resize(n, None);
        }
        for i in 0..n {
            let used = ps.as_ref().and_then(|p| p.lights.get(i).copied()).unwrap_or([0.0, self.p.ps_elev]);
            let det = ps.as_ref().and_then(|p| p.detected.get(i).copied()).unwrap_or(used);
            let sure = ps.as_ref().and_then(|p| p.sure.get(i).copied()).unwrap_or(false);
            ui.horizontal(|ui| {
                let sv = &self.shots[i];
                let sz = sv.tex.size_vec2();
                let k = 64.0 / sz.x.max(sz.y).max(1.0);
                let (rect, _) = ui.allocate_exact_size(sz * k, Sense::hover());
                ui.painter().image(sv.tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                ui.painter().rect_stroke(rect, 2.0, Stroke::new(2.0, shot_color(i)), egui::StrokeKind::Outside);
                // where the light comes from, drawn on the thumbnail
                let a = used[0].to_radians();
                let c = rect.center();
                let from = c + Vec2::new(a.cos(), a.sin()) * rect.width().min(rect.height()) * 0.45;
                ui.painter().arrow(from, (c - from) * 0.7, Stroke::new(2.0, shot_color(i)));
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(format!("{}  {}", i + 1, sv.name)).strong());
                    let tag = if self.p.shot_lights[i].is_some() { "set by you" } else if sure { "detected" } else { "detected, side from fit" };
                    ui.label(egui::RichText::new(format!("from {:.0}° at {:.0}° height ({tag})", used[0], used[1])).small());
                    let al = if i == 0 {
                        "alignment reference".to_string()
                    } else if n < 4 {
                        "not aligned (needs 4+ photos)".to_string()
                    } else if sv.align_fit <= 0.5 {
                        format!("not aligned (fit {:.2} too low)", sv.align_fit)
                    } else {
                        format!("shift ({:+.1}, {:+.1}) px", sv.shift[0], sv.shift[1])
                    };
                    ui.label(egui::RichText::new(al).weak().small());
                    let mut ov = self.p.shot_lights[i].is_some();
                    if ui.checkbox(&mut ov, "Override").changed() {
                        self.p.shot_lights[i] = if ov { Some(det) } else { None };
                        pr = true;
                    }
                    if let Some(l) = &mut self.p.shot_lights[i] {
                        // rerun only when a drag ends: the solve reprocesses every photo
                        let r1 = ui.add(egui::Slider::new(&mut l[0], 0.0..=360.0).suffix("°").text("from"));
                        let r2 = ui.add(egui::Slider::new(&mut l[1], 10.0..=80.0).suffix("°").text("height"));
                        pr |= r1.drag_stopped() || r2.drag_stopped() || (r1.changed() && !r1.dragged()) || (r2.changed() && !r2.dragged());
                    }
                });
            });
            ui.add_space(2.0);
        }
        ui.label(egui::RichText::new("0° = light from the right, 90° = from the bottom of the photo. Arrows on the Photo & crop tab.").weak().small());
        pr
    }
}

// ------------------------------------------------------------------ colour adjust panel

impl App {
    /// Colour adjustments for the base colour map. Returns true when anything changed.
    fn grade_ui(&mut self, ui: &mut egui::Ui) -> bool {
        use crate::grade::{Grade, BANDS};
        let mut ch = false;
        ui.label(egui::RichText::new("Applies to the base colour map: preview, Maps tab and every export.").weak().small());
        ui.horizontal(|ui| {
            ch |= ui.checkbox(&mut self.p.grade.bypass, format!("{}  Bypass (before/after)", icons::EYE_OFF)).changed();
            if ui.add_enabled(!self.p.grade.is_identity(), egui::Button::new(format!("{}  Reset adjustments", icons::ROTATE_CCW))).clicked() {
                self.p.grade = Grade::default();
                ch = true;
            }
        });
        let g = &mut self.p.grade;
        ui.add_space(4.0);
        ui.strong("Tone & colour");
        ch |= ui.add(egui::Slider::new(&mut g.exposure, -2.0..=2.0).text("Exposure (stops)")).changed();
        ch |= ui.add(egui::Slider::new(&mut g.contrast, -1.0..=1.0).text("Contrast")).changed();
        ch |= ui.add(egui::Slider::new(&mut g.hue_shift, -180.0..=180.0).suffix("°").text("Hue shift")).changed();
        ch |= ui.add(egui::Slider::new(&mut g.saturation, -1.0..=1.0).text("Saturation")).changed();
        ch |= ui.add(egui::Slider::new(&mut g.vibrance, -1.0..=1.0).text("Vibrance"))
            .on_hover_text("Like saturation, but boosts dull colours more than already-vivid ones").changed();

        ui.add_space(6.0);
        ui.strong("Levels");
        if let Some(m) = &self.maps {
            histogram_widget(ui, &m.hist_in, g.in_black, g.in_white, g.gamma);
        }
        ch |= ui.add(egui::Slider::new(&mut g.in_black, 0.0..=0.95).text("Input black")).changed();
        ch |= ui.add(egui::Slider::new(&mut g.gamma, 0.2..=5.0).logarithmic(true).text("Midtones (gamma)")).changed();
        ch |= ui.add(egui::Slider::new(&mut g.in_white, 0.05..=1.0).text("Input white")).changed();
        ch |= ui.add(egui::Slider::new(&mut g.out_black, 0.0..=1.0).text("Output black")).changed();
        ch |= ui.add(egui::Slider::new(&mut g.out_white, 0.0..=1.0).text("Output white")).changed();
        if g.in_white < g.in_black + 0.02 {
            g.in_white = (g.in_black + 0.02).min(1.0);
        }

        ui.add_space(6.0);
        ui.strong("Colour ranges (HSL)");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.hsl_mode, 0, "Hue");
            ui.selectable_value(&mut self.hsl_mode, 1, "Saturation");
            ui.selectable_value(&mut self.hsl_mode, 2, "Luminance");
        });
        for (i, (name, _, rgb)) in BANDS.iter().enumerate() {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 12.0), Sense::hover());
                ui.painter().rect_filled(r, 3.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
                let b = &mut g.bands[i];
                let resp = match self.hsl_mode {
                    0 => ui.add(egui::Slider::new(&mut b.hue, -30.0..=30.0).suffix("°").text(*name)),
                    1 => ui.add(egui::Slider::new(&mut b.sat, -1.0..=1.0).text(*name)),
                    _ => ui.add(egui::Slider::new(&mut b.light, -1.0..=1.0).text(*name)),
                };
                ch |= resp.changed();
            });
        }

        ui.add_space(6.0);
        ui.strong("Colorize");
        ch |= ui.add(egui::Slider::new(&mut g.colorize, 0.0..=1.0).text("Amount"))
            .on_hover_text("Replace the colour with one hue, keeping the light and dark detail").changed();
        ui.add_enabled_ui(g.colorize > 0.0, |ui| {
            ui.horizontal(|ui| {
                ch |= ui.add(egui::Slider::new(&mut g.colorize_hue, 0.0..=360.0).suffix("°").text("Hue")).changed();
                let c = crate::grade::grade_pixel(&Grade { colorize: 1.0, colorize_hue: g.colorize_hue, colorize_sat: g.colorize_sat, ..Grade::default() }, [0.5; 3]);
                let (r, _) = ui.allocate_exact_size(Vec2::new(18.0, 14.0), Sense::hover());
                ui.painter().rect_filled(r, 3.0, Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8));
            });
            hue_bar(ui);
            ch |= ui.add(egui::Slider::new(&mut g.colorize_sat, 0.0..=1.0).text("Saturation")).changed();
        });

        ui.add_space(6.0);
        ui.strong("Detail");
        ch |= ui.add(egui::Slider::new(&mut g.blur_px, 0.0..=24.0).text("Blur (px at 2K)"))
            .on_hover_text("Softens colour noise or blotches. Wraps around the edges so the tile stays seamless.").changed();
        ch |= ui.add(egui::Slider::new(&mut g.sharpen, 0.0..=2.0).text("Sharpen")).changed();
        ch
    }
}

/// Small luminance histogram with the Levels input markers.
fn histogram_widget(ui: &mut egui::Ui, hist: &[f32], black: f32, white: f32, gamma: f32) {
    let w = ui.available_width().min(300.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 54.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, Color32::from_gray(28));
    let bw = rect.width() / hist.len() as f32;
    for (i, &v) in hist.iter().enumerate() {
        let x = rect.left() + i as f32 * bw;
        let h = v.sqrt() * (rect.height() - 4.0);
        p.rect_filled(Rect::from_min_max(Pos2::new(x, rect.bottom() - h), Pos2::new(x + bw, rect.bottom())), 0.0, Color32::from_gray(150));
    }
    let mark = |t: f32, c: Color32| {
        let x = rect.left() + t.clamp(0.0, 1.0) * rect.width();
        p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.5, c));
    };
    mark(black, Color32::from_rgb(90, 160, 255));
    mark(white, Color32::from_rgb(255, 200, 90));
    // midtone point: input value that maps to 50% grey
    mark(black + (white - black) * 0.5f32.powf(gamma), Color32::from_gray(220));
}

/// Rainbow strip under the colorize hue slider.
fn hue_bar(ui: &mut egui::Ui) {
    let w = ui.available_width().min(220.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 6.0), Sense::hover());
    let n = 36;
    for i in 0..n {
        let h = i as f32 / n as f32 * 360.0;
        let c = crate::grade::grade_pixel(&crate::grade::Grade { colorize: 1.0, colorize_hue: h, colorize_sat: 0.9, ..Default::default() }, [0.5; 3]);
        let x0 = rect.left() + i as f32 / n as f32 * rect.width();
        let x1 = rect.left() + (i + 1) as f32 / n as f32 * rect.width();
        ui.painter().rect_filled(Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x1, rect.bottom())), 0.0,
            Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8));
    }
}

/// Text font plus the Lucide icon font. egui's emoji and logo fonts are left out on purpose:
/// no emoji may render anywhere in the app; icons come from Lucide (see icons.rs).
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "lucide".to_owned(),
        Arc::new(egui::FontData::from_static(include_bytes!("../assets/lucide.ttf")).tweak(egui::FontTweak {
            scale: 0.95,
            y_offset_factor: 0.08,
            ..Default::default()
        })),
    );
    for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        if let Some(list) = fonts.families.get_mut(&fam) {
            list.retain(|n| n == "Ubuntu-Light" || n == "Hack");
            list.push("lucide".to_owned());
        }
    }
    ctx.set_fonts(fonts);
}

// ------------------------------------------------------------------ repeat panel

impl App {
    /// How the texture repeats (tile / patches / procedural) plus the crop it comes from.
    /// Returns true when anything changed.
    fn repeat_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut ch = false;
        ch |= ui.radio_value(&mut self.p.repeat, RepeatMode::Tile, format!("{}  Seamless tile", icons::GRID_2X2))
            .on_hover_text("The crop itself, edges blended so it repeats. Most faithful up close; the pattern can show on big surfaces.").changed();
        ch |= ui.radio_value(&mut self.p.repeat, RepeatMode::Patches, format!("{}  Large, from photo patches", icons::MAXIMIZE))
            .on_hover_text("One big texture stitched from patches of the photo along hidden seams. Real detail, no repeats inside it.").changed();
        ch |= ui.radio_value(&mut self.p.repeat, RepeatMode::Procedural, format!("{}  Procedural, from photo statistics", icons::WAVES))
            .on_hover_text("Generated to match the photo's grain size, roughness at every scale, depth distribution and colour. No seams or patches at any size; individual cells are softer than in the photo.").changed();
        ui.add_space(4.0);

        // crop (the source for every mode)
        let max = self.photo.as_ref().map(|p| p.w.min(p.h) * 5 / 6).unwrap_or(4000);
        let mut c = self.p.crop as f32;
        if ui.add(egui::Slider::new(&mut c, 256.0..=max as f32).text("Crop size (px)"))
            .on_hover_text("Size of the square taken from the photo. Drag it, or its corners, on the Photo & crop tab.").changed() {
            self.p.crop = c as usize;
            ch = true;
        }

        match self.p.repeat {
            RepeatMode::Tile => {
                ch |= slider(ui, "Seam blend", &mut self.p.overlap, 0.02..=0.75,
                    "Width of the border blended to hide the seam. Wider = softer seam, but more of the tile is a mix of two areas.");
                if self.info.tile_mm > 0.0 {
                    ui.label(egui::RichText::new(format!("Repeats every {:.1} mm. Big surfaces may show the pattern.", self.info.tile_mm)).weak().small());
                }
            }
            RepeatMode::Patches | RepeatMode::Procedural => {
                let procedural = self.p.repeat == RepeatMode::Procedural;
                let text = if procedural {
                    "Exactly periodic at its size: no seams anywhere. Nothing repeats inside it."
                } else {
                    "Grown from patches of your photo, so nothing repeats inside the area. It still wraps seamlessly at its edges."
                };
                ui.label(egui::RichText::new(text).weak().small());
                ch |= ui.add(egui::Slider::new(&mut self.p.coverage_mm, 20.0..=3000.0).logarithmic(true).text("Size (mm)"))
                    .on_hover_text("Real-world size of the whole texture, e.g. a seat panel or a door card").changed();
                ui.horizontal(|ui| {
                    ch |= ui.add(egui::DragValue::new(&mut self.p.synth_seed).range(1..=99999).prefix("Variation ")).changed();
                    if ui.button(format!("{}  New variation", icons::SHUFFLE)).clicked() {
                        self.p.synth_seed = self.p.synth_seed % 99999 + 1;
                        ch = true;
                    }
                });
                if procedural {
                    let before = self.p.proc_structure;
                    egui::ComboBox::from_id_salt("proc_structure").width(180.0).selected_text(self.p.proc_structure.label())
                        .show_ui(ui, |ui| {
                            for st in crate::synth::Structure::ALL {
                                ui.selectable_value(&mut self.p.proc_structure, st, st.label()).on_hover_text(st.hint());
                            }
                        }).response.on_hover_text(format!("What the generator builds on top of the photo's statistics. Set by the material type; now: {}",
                            self.p.proc_structure.hint()));
                    ch |= self.p.proc_structure != before;
                    ch |= ui.add(egui::Slider::new(&mut self.p.proc_hist, 0.0..=1.0).text("Groove sharpness"))
                        .on_hover_text("How closely the height distribution follows the photo. 1 = deep, narrow grooves like the original; 0 = soft, even bumps.").changed();
                } else {
                    ch |= ui.checkbox(&mut self.p.synth_rotate, "Allow 180° turns")
                        .on_hover_text("More variety. Turn it off for directional materials: wood grain, weaves, brushed metal.").changed();
                }
                ch |= ui.add(egui::Slider::new(&mut self.p.synth_source, 1.0..=3.0).text("Source area (× crop)"))
                    .on_hover_text("How much of the photo around your crop to learn from. Bigger = more variety, but blurry or unevenly lit parts of the photo get used too.").changed();
                let src = self.info.mm_per_src_px;
                if src > 0.0 {
                    let exp = self.p.coverage_mm / self.res as f32;
                    ui.label(egui::RichText::new(format!(
                        "Photo detail {:.3} mm/px · preview {:.3} mm/px · export {} px = {:.3} mm/px",
                        src, self.info.mm_per_map_px, self.res, exp)).weak().small());
                    if exp < src * 0.8 {
                        ui.label(egui::RichText::new(format!("{}  Export is finer than the photo: bigger files, no extra detail. {} px is enough.",
                            icons::TRIANGLE_ALERT, best_res(self.p.coverage_mm / src))).small().color(Color32::from_rgb(230, 190, 90)));
                    } else if exp > src * 2.5 {
                        ui.label(egui::RichText::new(format!("{}  Export is much coarser than the photo; fine grain will soften. Try a higher resolution.",
                            icons::TRIANGLE_ALERT)).small().color(Color32::from_rgb(230, 190, 90)));
                    }
                }
            }
        }
        ch
    }
}

/// Smallest standard export size at or above `px`.
fn best_res(px: f32) -> usize {
    [2048usize, 4096, 8192].into_iter().find(|&r| r as f32 >= px * 0.95).unwrap_or(8192)
}

// ------------------------------------------------------------------ flat tiling swatch

/// Shaded, flat view of one copy of the maps at full map resolution, then halved down to
/// 64 px (2 x 2 box average, which keeps every level seamless).
fn flat_pyramid(m: &Maps) -> Vec<ColorImage> {
    use rayon::prelude::*;
    let n = m.n;
    // raking light from the upper left, like a photo of a swatch on a table
    let l = { let v = [-0.55f32, 0.6, 0.58]; let k = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt(); [v[0] / k, v[1] / k, v[2] / k] };
    let mut lin: Vec<[f32; 3]> = m.base.par_iter().zip(m.normal.par_iter()).map(|(b, nn)| {
        let d = (nn[0] * l[0] + nn[1] * l[1] + nn[2] * l[2]).max(0.0);
        let k = 0.3 + 0.85 * d;
        [b[0] * k, b[1] * k, b[2] * k]
    }).collect();
    let to_img = |v: &[[f32; 3]], s: usize| {
        let rgb: Vec<u8> = v.par_iter().flat_map_iter(|p| p.map(|c| (crate::pipeline::lin_to_srgb(c) * 255.0 + 0.5) as u8)).collect();
        ColorImage::from_rgb([s, s], &rgb)
    };
    let mut out = vec![to_img(&lin, n)];
    let mut s = n;
    while s % 2 == 0 && s / 2 >= 64 {
        let h = s / 2;
        lin = (0..h * h).into_par_iter().map(|i| {
            let (x, y) = (2 * (i % h), 2 * (i / h));
            let q = [lin[y * s + x], lin[y * s + x + 1], lin[(y + 1) * s + x], lin[(y + 1) * s + x + 1]];
            [0, 1, 2].map(|c| 0.25 * (q[0][c] + q[1][c] + q[2][c] + q[3][c]))
        }).collect();
        s = h;
        out.push(to_img(&lin, s));
    }
    out
}

fn dashed_rect(p: &egui::Painter, r: Rect, col: Color32) {
    let st = Stroke::new(1.5, col);
    let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    for w in pts.windows(2) {
        p.extend(egui::Shape::dashed_line(&[w[0], w[1]], st, 6.0, 4.0));
    }
}

/// 1, 2, 2.5 or 5 x 10^k, the largest not above x.
fn nice_len(x: f32) -> f32 {
    let e = 10f32.powf(x.max(1e-3).log10().floor());
    [5.0, 2.5, 2.0, 1.0].into_iter().map(|m| m * e).find(|&v| v <= x).unwrap_or(e)
}

fn trim_num(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Resize the crop square from a corner handle: `anchor` is the opposite (fixed) corner and
/// `pointer` the dragged one, both in photo pixels. Returns (crop, crop_x, crop_y), kept square
/// and inside the photo.
fn crop_from_handle(anchor: (f32, f32), pointer: (f32, f32), photo: (usize, usize), p: &Params, max_crop: usize) -> (usize, usize, usize) {
    let (w, h) = (photo.0 as f32, photo.1 as f32);
    let (dx, dy) = (pointer.0 - anchor.0, pointer.1 - anchor.1);
    let room_x = if dx < 0.0 { anchor.0 } else { w - anchor.0 };
    let room_y = if dy < 0.0 { anchor.1 } else { h - anchor.1 };
    let want = dx.abs().max(dy.abs()).min(room_x).min(room_y);
    let mut q = p.clone();
    q.crop = ((want / (1.0 + p.overlap)) as usize).clamp(256, max_crop);
    let full = q.full_crop().min(photo.0.min(photo.1)) as f32;
    let nx = if dx < 0.0 { anchor.0 - full } else { anchor.0 };
    let ny = if dy < 0.0 { anchor.1 - full } else { anchor.1 };
    (q.crop, nx.clamp(0.0, (w - full).max(0.0)) as usize, ny.clamp(0.0, (h - full).max(0.0)) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_handle_keeps_opposite_corner() {
        let p = Params::new(); // overlap 0.18
        let photo = (3024, 4032);
        let max = 3024 * 5 / 6;
        // drag the top-left corner outwards; bottom-right (2500, 3000) stays fixed
        let (crop, x, y) = crop_from_handle((2500.0, 3000.0), (1100.0, 1700.0), photo, &p, max);
        let full = { let mut q = p.clone(); q.crop = crop; q.full_crop() };
        assert_eq!((x + full, y + full), (2500, 3000), "anchor moved: crop {crop} at ({x},{y})");
        assert!((full as i32 - 1400).abs() <= 2, "size {full}");
        // drag bottom-right past the photo edge: clamped to the room left
        let (crop2, x2, y2) = crop_from_handle((2000.0, 100.0), (5000.0, 9000.0), photo, &p, max);
        let full2 = { let mut q = p.clone(); q.crop = crop2; q.full_crop() };
        assert_eq!((x2, y2), (2000, 100));
        assert!(x2 + full2 <= 3024 + 1, "spills over the right edge: {}", x2 + full2);
        // tiny drag: never below the minimum crop
        let (crop3, _, _) = crop_from_handle((1500.0, 1500.0), (1510.0, 1505.0), photo, &p, max);
        assert_eq!(crop3, 256);
    }
}
