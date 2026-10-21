use crate::export::Options;
use crate::icons;
use crate::widgets;
use crate::material::{self, Kind, Props};
use crate::pipeline::{Maps, Params, RepeatMode, ScaleMode};
use crate::preview::{Floor, Lighting, Shape, View};
use crate::worker::{Info, PsInfo, RenderJob, Renderer, Req, Resp, Worker};
use eframe::egui::{self, Color32, ColorImage, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

mod panel;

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
    /// the photo as shown (sRGB), for the white-point picker
    thumb: image::RgbImage,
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
    /// the weave/grid angle has been checked (and the crop straightened) for the current photo
    grid_checked: bool,
    /// type whose defaults the settings were last loaded from (differs from `kind` until Reset)
    kind_applied: Kind,
    hsl_mode: usize, // 0 hue, 1 saturation, 2 luminance (Colour adjust panel)
    focus_grade: bool, // autotest: scroll to and open the Colour adjust panel
    focus_repeat: bool, // autotest: scroll to the Repeat panel
    focus_advanced: bool, // autotest: open the Advanced section and its parts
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
    /// tab the side panel last saw, to open/close the sections that belong to a tab
    panel_tab: Tab,
    /// window wide enough to show the preview and the photo & crop side by side
    wide: bool,
    /// left and right edge of the preview view last frame (the island keeps within them)
    view_x: Option<(f32, f32)>,
    /// width of the tool island's sliders, narrowed when the island would be wider than its room
    island_slider_w: f32,
    /// the island's width last frame (to place it)
    island_w: f32,
    /// too narrow even then: the sliders move into their tools' menus; width they needed inline
    island_compact: bool,
    island_min_w: f32,
    /// the window has been sized to the tool island at launch (`fit_window`), and frames waited
    window_fitted: bool,
    fit_frames: u8,
    /// which preview level the tool island's slider sets: 0 exposure, 1 lights, 2 environment
    level: usize,
    /// next click on the photo sets the white point
    picking_wb: bool,
    /// export resolution was last set for a large (synthesized) texture
    res_synth: bool,
    /// the scale has been turned into a crop width for the current photo
    scale_seeded: bool,
    /// crop width the crop-width scale (`crop_mm`) refers to, in photo px (0 = not yet known)
    scale_full: usize,
    /// mm per photo px the scale started from (the type's grain estimate), for its reset
    scale_seed_mm: f32,
    /// crop size the photo opened with, for its reset
    crop_default: usize,
    /// the crop rotation is being adjusted: draw alignment guides in the crop
    rot_active: bool,
    /// hex colour field while it's being typed
    hex_buf: String,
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
        crate::theme::install(&cc.egui_ctx);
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
            name: "material".into(), res: 4096, opt_png: true, opt_u3m: true, opt_glb: true, opt_mtlx: true,
            opt_disp: false, exporting: false, last_export: None, pending_path: None, autotest: None,
            shots: vec![], pending_multi: vec![], ps_depth_applied: false, grid_checked: false, kind_applied: Kind::Leather, hsl_mode: 1, focus_grade: false, focus_repeat: false, focus_advanced: false, flat_tex: None, flat_view: None, flat_sw_w: 0.0, flat_dirty: false, flat_edges: true,
            last_render_req: std::time::Instant::now(), last_render_recv: std::time::Instant::now(),
            history: vec![], hist_idx: 0, guess: None, kind_user_set: false,
            panel_tab: Tab::Preview, wide: false, view_x: None, island_slider_w: 84.0, island_w: 0.0, island_compact: false, island_min_w: 0.0, window_fitted: false, fit_frames: 0, level: 0, picking_wb: false, res_synth: false, scale_seeded: false, scale_full: 0, scale_seed_mm: 0.0, crop_default: 0, rot_active: false, hex_buf: String::new(),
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
                note += &format!("; after Reset depth {:.4}, rough peak {:.2}, color kept {:?}",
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
            s if s == 19 + 2 * AUTOTEST_SCENES.len() => {
                shot("14_tile_300mm_ball.png");
                // the size's default is the scale the photo opened with, as a grain size here
                let out = at.out.join("size_check.txt");
                let (_, g) = self.scale_defaults();
                let _ = std::fs::write(out, format!(
                    "grain {:.3} mm, its default {:?}; 0.95 mm would show the reset: {}\n",
                    self.p.grain_mm, g, g.is_some_and(|d| (0.95f32 - d).abs() > 1e-3)));
            }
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
            s if s == 27 + 2 * AUTOTEST_SCENES.len() => {
                // panel per type: wood with the photo's own colour, white balanced, lacquer on, Advanced open
                self.tab = Tab::Preview;
                self.p.repeat = RepeatMode::Tile;
                self.focus_repeat = false;
                self.kind = Kind::Wood;
                self.reset_material();
                self.p.color = None;
                self.p.wb = crate::pipeline::wb_gains([0.20, 0.22, 0.17]);
                self.m.coat_weight = 0.4;
                self.p.ao = 0.2;
                self.focus_advanced = true;
                self.request_process();
            }
            s if s == 28 + 2 * AUTOTEST_SCENES.len() => shot("18_wood_photo_advanced.png"),
            s if s == 29 + 2 * AUTOTEST_SCENES.len() => {
                // a dependent setting goes back with its parent; recovery settings have real defaults
                let out = at.out.join("dependent_check.txt");
                self.m.coat_roughness = 0.5;
                self.m.coat_weight = 0.0;
                self.revert_orphans();
                let (dp, _) = self.defaults_for(self.kind_applied);
                let _ = std::fs::write(out, format!("lacquer off -> lacquer roughness {:.2} (wood default 0.15); denoise default {:.2}, regularization default {:.2}\n",
                    self.m.coat_roughness, dp.denoise, dp.sfs_reg));
                self.focus_advanced = false;
                self.kind = Kind::CarPaint;
                self.reset_material();
                self.request_process();
            }
            s if s == 30 + 2 * AUTOTEST_SCENES.len() => shot("19_carpaint_panel.png"),
            s if s == 31 + 2 * AUTOTEST_SCENES.len() => {
                self.kind = Kind::Emissive;
                self.reset_material();
                self.request_process();
            }
            s if s == 32 + 2 * AUTOTEST_SCENES.len() => shot("20_emissive_panel.png"),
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
            2 => {
                shot("s2_procedural_fit.png");
                let _ = std::fs::write(out.join("grid_check.txt"), format!("crop angle {:.2}, grid now {:?}, status {}\ncrop width {:.2} mm, its default {:.2} mm, scale {:?}\n",
                    self.p.crop_angle, self.info.grid, self.status, self.p.crop_mm, self.scale_seed_mm * self.scale_full as f32, self.p.scale_mode));
            }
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
            // the structure's strengths: everything off, then everything pushed
            9 => {
                self.tab = Tab::Photo;
                self.p.proc_tune = crate::synth::ProcTune { grain_lines: 0.0, rings: 0.0, waviness: 0.0, cells: 0.0, weave: 0.0, mottling: 0.0, flecks: 0.25 };
                self.request_process();
            }
            10 => {
                // a turned crop with its alignment guides
                self.p.crop_angle = 6.0;
                self.rot_active = true;
                self.request_process();
            }
            11 => shot("s6_tune_off.png"),
            12 => {
                self.rot_active = false;
                self.p.crop_angle = 0.0;
                self.p.proc_tune = crate::synth::ProcTune { grain_lines: 0.95, rings: 2.0, waviness: 3.0, cells: 0.95, weave: 3.0, mottling: 2.0, flecks: 3.0 };
                self.request_process();
            }
            13 => shot("s7_tune_high.png"),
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
        self.scale_full = 0; // the restored crop width goes with the restored crop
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
                    self.photo = Some(PhotoView { tex, w, h, path, thumb });
                    self.p.wb = [1.0; 3];
                    self.picking_wb = false;
                    self.shots = shots.into_iter().enumerate().map(|(i, s)| {
                        let ci = ColorImage::from_rgb([s.thumb.width() as usize, s.thumb.height() as usize], s.thumb.as_raw());
                        ShotView { name: s.name, tex: ctx.load_texture(format!("shot{i}"), ci, TextureOptions::LINEAR), shift: s.shift, align_fit: s.align_fit }
                    }).collect();
                    self.p.shot_lights = vec![None; self.shots.len()];
                    self.ps_depth_applied = false;
                    self.grid_checked = false;
                    self.scale_seeded = false;
                    self.scale_full = 0;
                    self.p.crop_angle = 0.0;
                    self.p.crop_x = crop.0;
                    self.p.crop_y = crop.1;
                    self.p.crop = self.p.crop.min(w.min(h) * 5 / 6);
                    self.crop_default = self.p.crop;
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
                    // the type's grain size gave the first scale: hand it over as the crop's real width,
                    // the number that can be measured (same size, so nothing to reprocess)
                    if !self.scale_seeded {
                        self.scale_seeded = true;
                        let i = &self.info;
                        // (mm per photo px holds in every mode; the map's tile is the whole texture
                        // when it's synthesized)
                        if self.p.scale_mode == ScaleMode::GrainSize && i.mm_per_src_px > 0.0 {
                            let full = self.photo.as_ref().map(|ph| crate::pipeline::crop_geom(ph.w, ph.h, &self.p).2).unwrap_or(i.crop_px);
                            self.p.crop_mm = i.mm_per_src_px * full as f32;
                            self.scale_seed_mm = i.mm_per_src_px;
                            self.p.scale_mode = ScaleMode::CropWidth;
                            if self.history.len() == 1 {
                                self.reset_history();
                            }
                        }
                    }
                    // a woven fabric: turn the crop onto the weave once per photo (undo turns it back)
                    if !self.grid_checked {
                        self.grid_checked = true;
                        if let Some((off, conf)) = self.info.grid {
                            if self.kind == Kind::Fabric && self.shots.is_empty() && conf >= 0.6 && off.abs() > 0.3 {
                                self.p.crop_angle = ((self.p.crop_angle + off) * 10.0).round() / 10.0;
                                self.status = format!("Turned the crop {off:+.1}° to line up with the weave");
                                self.request_process();
                            }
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
        if self.flat_dirty && (self.tab == Tab::Photo || (self.wide && self.tab == Tab::Preview)) {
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
        ("Base color", ctx.load_texture("m_base", ColorImage::from_rgb([n, n], t.basecolor.as_raw()), TextureOptions::LINEAR)),
        ("Normal (OpenGL)", ctx.load_texture("m_nrm", ColorImage::from_rgb([n, n], t.normal_gl.as_raw()), TextureOptions::LINEAR)),
        ("Roughness", ctx.load_texture("m_rough", gray(&t.roughness), TextureOptions::LINEAR)),
        ("Height", ctx.load_texture("m_h", ColorImage::from_rgb([n, n], &h8), TextureOptions::LINEAR)),
        ("Ambient occlusion", ctx.load_texture("m_ao", gray(&t.ao), TextureOptions::LINEAR)),
    ]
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

        // a floating tool island along the top, settings down the left, the view in the middle
        // the top strip only makes room: the island floats over it, centred on the view
        egui::Panel::top("top").show_separator_line(false).exact_size(54.0)
            .frame(egui::Frame::side_top_panel(ui.style()))
            .show(ui, |_| {});
        let title_right = self.info_islands(&ctx);

        // never narrower than its rows (a narrower drag left a black box over the panel); the
        // scrollbar gets its own lane at the right edge, clear of the section chevrons
        let left = egui::Panel::left("controls").resizable(true).default_size(380.0).size_range(340.0..=620.0)
            .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin { left: 12, right: 2, top: 4, bottom: 12 }))
            .show(ui, |ui| {
                self.open_buttons(ui);
                ui.add_space(4.0);
                // the version, pinned under the settings
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.label(egui::RichText::new(concat!("Flextex ", env!("CARGO_PKG_VERSION"), " · experimental"))
                        .size(11.5).color(crate::theme::of(ui).gray(10)));
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            // the scrollbar's strip is always kept free, so nothing moves when it appears
                            egui::Frame::NONE.inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 0 }).show(ui, |ui| {
                                let (p, r) = self.controls(ui);
                                process |= p;
                                render |= r;
                            });
                        });
                    });
                });
            });

        let central = egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(ui.style()).inner_margin(egui::Margin { left: 12, right: 12, top: 4, bottom: 12 }))
            .show(ui, |ui| {
                let r = ui.available_rect_before_wrap();
                // wide enough: the preview and the photo & crop side by side (never one without the other)
                self.wide = self.tab != Tab::Maps && self.photo.is_some() && r.width() >= r.height() * 1.75;
                match self.tab {
                    Tab::Maps => self.maps_ui(ui),
                    _ if self.wide => {
                        let side = r.height().min(r.width() * 0.5);
                        let vr = Rect::from_min_size(r.min, Vec2::splat(side));
                        let pr_ = Rect::from_min_max(Pos2::new(vr.right() + 14.0, r.top()), r.max);
                        let (p, rr) = ui.scope_builder(egui::UiBuilder::new().max_rect(vr), |ui| self.preview_ui(ui)).inner;
                        process |= p;
                        render |= rr;
                        process |= ui.scope_builder(egui::UiBuilder::new().max_rect(pr_), |ui| self.photo_ui(ui)).inner;
                    }
                    Tab::Preview => {
                        let (p, r) = self.preview_ui(ui);
                        process |= p;
                        render |= r;
                    }
                    Tab::Photo => {
                        process |= self.photo_ui(ui);
                    }
                }
            });
        // the tool island: centred over the view when it fits; otherwise it slides left over the
        // panel, as far as the title plus a small gap, and keeps 12 pt from the window's right
        // edge. Only when even that span is too narrow do its sliders give way.
        let c = central.response.rect;
        let (vlo, vhi) = match self.view_x {
            Some(x) if self.tab == Tab::Preview && !self.wide => x,
            _ => (c.left() + 12.0, c.right() - 12.0),
        };
        let (lo, hi) = (title_right + 12.0, c.right() - 12.0);
        let x0 = ((vlo + vhi) / 2.0 - self.island_w / 2.0).min(hi - self.island_w).max(lo);
        let island = egui::Area::new(egui::Id::unique("tool_island")).pivot(egui::Align2::LEFT_TOP).fixed_pos(Pos2::new(x0, 8.0))
            .order(egui::Order::Foreground)
            .show(&ctx, |ui| {
                let (p, r) = self.tool_island(ui, &ctx);
                process |= p;
                render |= r;
            });
        let (w, room) = (island.response.rect.width(), hi - lo);
        if (w - self.island_w).abs() > 0.5 {
            self.island_w = w;
            ctx.request_repaint();
        }
        if self.island_compact {
            // back to inline sliders once they'd fit again
            if room >= self.island_min_w + 8.0 {
                self.island_compact = false;
                ctx.request_repaint();
            }
        } else {
            let sw = self.island_slider_w;
            let fit = if w > room + 0.5 { (sw - (w - room) / 2.0).max(36.0) } else if w < room - 8.0 { (sw + (room - w) / 2.0).min(84.0) } else { sw };
            if (fit - sw).abs() > 0.5 {
                self.island_slider_w = fit;
                ctx.request_repaint();
            } else if sw <= 36.5 && w > room + 0.5 {
                // even the narrowest sliders don't fit: icons only, sliders in their menus
                self.island_min_w = w;
                self.island_compact = true;
                ctx.request_repaint();
            }
        }
        self.fit_window(&ctx, left.response.rect.width(), w);

        if self.setup_open {
            process |= self.setup_window(&ctx);
        }

        // a crop width is a real width: when the square changes size (resize, seam blend,
        // rotation fit), keep the mm per photo pixel
        if let Some(ph) = &self.photo {
            let full = crate::pipeline::crop_geom(ph.w, ph.h, &self.p).2;
            if self.scale_full != 0 && full != self.scale_full && self.p.scale_mode == ScaleMode::CropWidth {
                self.p.crop_mm *= full as f32 / self.scale_full as f32;
                process = true;
            }
            self.scale_full = full;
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
    /// The tool island: history, views, each shown view's tools, theme. Icon tools in groups;
    /// tools with options open a labelled menu that closes on a pick. Returns (reprocess, re-render).
    fn tool_island(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) -> (bool, bool) {
        let mut rr = false;
        let show_preview = self.tab == Tab::Preview || (self.wide && self.tab == Tab::Photo);
        let show_photo = self.tab == Tab::Photo || (self.wide && self.tab == Tab::Preview);
        widgets::island(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().slider_width = self.island_slider_w;
            let cmd = if cfg!(target_os = "macos") { "Cmd+" } else { "Ctrl+" };
            if widgets::tool(ui, icons::UNDO_2, false, self.can_undo(), &format!("Undo ({cmd}Z)")).clicked() {
                self.undo();
            }
            if widgets::tool(ui, icons::REDO_2, false, self.can_redo(),
                if cfg!(target_os = "macos") { "Redo (Shift+Cmd+Z)" } else { "Redo (Ctrl+Y)" }).clicked() {
                self.redo();
            }
            widgets::divider(ui);
            for (tab, icon, tip, on) in [(Tab::Preview, icons::LENS, "Preview", show_preview), (Tab::Photo, icons::IMAGE, "Photo & crop", show_photo),
                                         (Tab::Maps, icons::LAYOUT_GRID, "Maps", self.tab == Tab::Maps)] {
                if widgets::tool(ui, icon, on, true, tip).clicked() && self.tab != tab {
                    self.tab = tab;
                    self.map_texs_dirty |= tab == Tab::Maps;
                }
            }
            if show_preview {
                widgets::divider(ui);
                for (shape, icon, tip) in [(Shape::Sphere, icons::CIRCLE, "Ball"), (Shape::Cube, icons::BOX, "Cube")] {
                    if widgets::tool(ui, icon, self.view.shape == shape, true, tip).clicked() {
                        self.view.shape = shape;
                        rr = true;
                    }
                }
                let tip = if self.view.shape == Shape::Sphere { "Ball diameter (preview only)" } else { "Cube edge (preview only)" };
                if self.island_compact {
                    // a small window: the slider lives in the tool's menu
                    widgets::tool_panel(ui, icons::MOVE_DIAGONAL, false, tip, |ui| {
                        widgets::menu_title(ui, if self.view.shape == Shape::Sphere { "Ball diameter" } else { "Cube edge" });
                        rr |= widgets::slider(ui, &mut self.view.object_mm, 5.0..=1000.0, "mm", "", Some(View::default().object_mm), true, Some(0));
                    });
                } else {
                    ui.label(egui::RichText::new(icons::MOVE_DIAGONAL).size(16.0).color(crate::theme::of(ui).gray(11))).on_hover_text(tip);
                    rr |= widgets::slider(ui, &mut self.view.object_mm, 5.0..=1000.0, "mm", tip, Some(View::default().object_mm), true, Some(0));
                }
                widgets::divider(ui);
                widgets::tool_menu(ui, lighting_icon(self.view.lighting), false, "Lighting. Drag on the preview to move the key light.", |ui| {
                    widgets::menu_title(ui, "Lighting");
                    for l in Lighting::ALL {
                        if widgets::menu_item(ui, lighting_icon(l), l.label(), self.view.lighting == l) {
                            self.view.lighting = l;
                            rr = true;
                        }
                    }
                });
                widgets::tool_menu(ui, icons::SQUARE, false, "Floor", |ui| {
                    widgets::menu_title(ui, "Floor");
                    for f in Floor::ALL {
                        if widgets::menu_item(ui, "", f.label(), self.view.floor == f) {
                            self.view.floor = f;
                            rr = true;
                        }
                    }
                });
                // levels: pick which one, its slider stays in the island
                const LEVELS: [(&str, &str); 3] = [(icons::APERTURE, "Exposure"), (icons::LIGHTBULB, "Lights"), (icons::TENT_TREE, "Environment")];
                let (icon, name) = LEVELS[self.level];
                let d = View::default();
                let compact = self.island_compact;
                let level_slider = |ui: &mut egui::Ui, level: usize, view: &mut View| match level {
                    0 => widgets::slider(ui, &mut view.exposure, 0.2..=4.0, "", "Exposure", Some(d.exposure), true, Some(2)),
                    1 => widgets::slider(ui, &mut view.light_intensity, 0.1..=4.0, "", "Lights", Some(d.light_intensity), true, Some(2)),
                    _ => widgets::slider(ui, &mut view.env_intensity, 0.0..=4.0, "", "Environment", Some(d.env_intensity), false, Some(2)),
                };
                let tip = format!("{name} level (preview only)");
                if compact {
                    // a small window: the pick and its slider in one menu that stays open while used
                    widgets::tool_panel(ui, icon, false, &tip, |ui| {
                        widgets::menu_title(ui, "Level");
                        for (i, (ic, nm)) in LEVELS.iter().enumerate() {
                            if widgets::menu_item(ui, ic, nm, self.level == i) {
                                self.level = i;
                            }
                        }
                        rr |= level_slider(ui, self.level, &mut self.view);
                    });
                } else {
                    widgets::tool_menu(ui, icon, false, &tip, |ui| {
                        widgets::menu_title(ui, "Level");
                        for (i, (ic, nm)) in LEVELS.iter().enumerate() {
                            if widgets::menu_item(ui, ic, nm, self.level == i) {
                                self.level = i;
                            }
                        }
                    });
                    rr |= level_slider(ui, self.level, &mut self.view);
                }
                if widgets::tool(ui, icons::RULER, self.view.ruler, true, "Ruler").clicked() {
                    self.view.ruler = !self.view.ruler;
                }
            }
            if show_photo {
                widgets::divider(ui);
                if widgets::tool(ui, icons::CROP, false, self.photo.is_some(),
                    "Auto crop: the sharpest, most evenly lit square").clicked() {
                    self.worker.send(Req::AutoCrop { full: self.p.full_crop() });
                }
                if widgets::tool(ui, icons::GRID_2X2, self.flat_edges, true, "Grid lines where the texture repeats").clicked() {
                    self.flat_edges = !self.flat_edges;
                }
                if self.p.color.is_none() && widgets::tool(ui, icons::PIPETTE, self.picking_wb, true,
                    "White point: click something white or gray").clicked() {
                    self.picking_wb = !self.picking_wb;
                    if self.picking_wb && !self.wide {
                        self.tab = Tab::Photo;
                    }
                }
            }
            widgets::divider(ui);
            // the theme in use; click for the other one
            let dark = ui.visuals().dark_mode;
            if widgets::tool(ui, if dark { icons::MOON } else { icons::SUN }, false, true, if dark { "Dark theme. Click for light." } else { "Light theme. Click for dark." }).clicked() {
                ctx.set_theme(if dark { egui::ThemePreference::Light } else { egui::ThemePreference::Dark });
            }
        });
        (false, rr)
    }

    /// Once at launch (after a few frames, so the island has its real width): size the window so
    /// the square view is exactly as wide as the tool island, with the same 12 pt margins around
    /// it. Never bigger than the screen; skipped when FLEXTEX_WINDOW sets the size.
    fn fit_window(&mut self, ctx: &egui::Context, panel_w: f32, island_w: f32) {
        if self.window_fitted || std::env::var("FLEXTEX_WINDOW").is_ok() {
            return;
        }
        self.fit_frames += 1;
        if self.fit_frames < 3 || island_w < 100.0 {
            ctx.request_repaint();
            return;
        }
        self.window_fitted = true;
        // window = side panel + margin + view + margin; height = top strip + margin + view + margin
        let mut size = Vec2::new(panel_w + 12.0 + island_w + 12.0, 54.0 + 4.0 + island_w + 12.0);
        if let Some(m) = ctx.input(|i| i.viewport().monitor_size) {
            size = size.min(m * 0.95);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
    }

    /// The app title, top left.
    /// Returns the title's right edge.
    fn info_islands(&self, ctx: &egui::Context) -> f32 {
        egui::Area::new(egui::Id::unique("info_left")).anchor(egui::Align2::LEFT_TOP, [14.0, 18.0]).interactable(false).show(ctx, |ui| {
            ui.label(egui::RichText::new("Flextex").font(egui::FontId::new(22.0, egui::FontFamily::Name(TITLE_FONT.into())))
                .color(crate::theme::of(ui).title));
        }).response.rect.right()
    }

    /// Open a photo / a multi-light capture: side by side under the title, the panel's width.
    fn open_buttons(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            // end where the section rules do: the scrollbar lane (12 pt) stays clear
            let w = (ui.available_width() - 12.0 - ui.spacing().item_spacing.x) / 2.0;
            if widgets::soft_wide(ui, w, &format!("{}  Open photo", icons::CAMERA), "Open a photo of the material, or drop one here").clicked() {
                self.open_dialog();
            }
            if widgets::soft_wide(ui, w, &format!("{}  Multi-light", icons::IMAGES),
                "Open a multi-light capture: 3–6 photos of the same spot from a tripod, the light moved to a different side for each. Measures true normals and color.").clicked() {
                self.open_multi_dialog();
            }
        });
    }
}

/// Toolbar icon of a lighting setup.
fn lighting_icon(l: Lighting) -> &'static str {
    match l {
        Lighting::Studio => icons::CONE,
        Lighting::ThreePoint => icons::SPOTLIGHT,
        Lighting::Overcast => icons::CLOUD_SUN,
        Lighting::Sun => icons::SUN_DIM,
        Lighting::Rim => icons::FLASHLIGHT,
        Lighting::DarkStrips => icons::LAMP_DESK,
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
                ui.strong("What is it?");
                changed |= self.kind_combo(ui, true);
                changed |= self.guess_ui(ui);
                ui.add_space(8.0);
                ui.strong("Color");
                changed |= self.colour_source_ui(ui);
                ui.add_space(8.0);
                ui.strong("Size");
                changed |= self.scale_ui(ui);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if widgets::primary(ui, true, "Done").clicked() {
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
        egui::ComboBox::from_id_salt("kind").width(240.0).selected_text(self.kind.label()).show_ui(ui, |ui| {
            for k in Kind::ALL {
                ui.selectable_value(&mut self.kind, k, k.label()).on_hover_text(k.hint());
            }
        }).response.on_hover_text(self.kind.hint());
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
        let tip = format!("Guessed from the photo: {why} ({:.0}%)", g.confidence * 100.0);
        let col = crate::theme::of(ui).accent(11);
        let mut take = false;
        ui.horizontal(|ui| {
            if kind == self.kind {
                ui.label(egui::RichText::new(format!("{}  Looks like: {}", icons::SPARKLES, kind.label())).small().color(col))
                    .on_hover_text(tip);
            } else {
                ui.label(egui::RichText::new(format!("{}  Looks like: {}?", icons::SPARKLES, kind.label())).small().color(col))
                    .on_hover_text(tip.clone());
                take = widgets::soft(ui, "Use it", &tip).clicked();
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
        (self.p, self.m) = self.defaults_for(self.kind);
        self.kind_applied = self.kind;
    }

    /// The current settings with `kind`'s defaults loaded, the way Reset does it.
    fn defaults_for(&self, kind: Kind) -> (Params, Props) {
        let (mut p, mut m) = (self.p.clone(), self.m.clone());
        material::apply_kind(kind, &mut p, &mut m);
        // recovery settings the type doesn't set have the app's defaults (not "whatever they are now",
        // which would never show as changed)
        let fresh = Params::new();
        (p.denoise, p.sfs_reg, p.flip_height) = (fresh.denoise, fresh.sfs_reg, fresh.flip_height);
        p.color = self.p.color;
        m.emission_color = self.m.emission_color;
        (p.grain_mm, p.crop_mm) = (self.p.grain_mm, self.p.crop_mm);
        if let Some(ps) = &self.info.ps {
            if ps.measured_depth_mm > 0.0 {
                m.depth_mm = ps.measured_depth_mm.clamp(0.005, 5.0);
            }
        }
        (p, m)
    }

    /// Viewport. Returns (needs reprocess, needs re-render).
    fn preview_ui(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let pr = false;
        let mut rr = false;
        let avail = ui.available_rect_before_wrap();
        let side = avail.width().min(avail.height()).max(200.0);
        let rect = Rect::from_min_size(Pos2::new(avail.center().x - side / 2.0, avail.top()), Vec2::splat(side));
        self.view_x = Some((rect.left(), rect.right()));
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        // render at the screen's pixel density (capped), in steps so resizing doesn't thrash
        let want = (((side * ui.ctx().pixels_per_point()) / 64.0).round() as usize * 64).clamp(256, 1280);
        if want != self.view.size {
            self.view.size = want;
            rr = true;
        }
        let dark_bg = matches!(self.view.floor, Floor::BlackGloss | Floor::Mirror) || self.view.lighting == Lighting::DarkStrips;
        let ink = if dark_bg { Color32::from_gray(200) } else { Color32::from_gray(55) };
        if let Some(t) = &self.preview_tex {
            egui::Image::from_texture((t.id(), rect.size())).corner_radius(10).paint_at(ui, rect);
            // the ruler, flat over the image: dark gray lines on the floor's front edge
            if self.view.ruler {
                let (lines, labels) = crate::preview::ruler_overlay(&self.view);
                let at = |(x, y): (f32, f32)| rect.min + Vec2::new(x * rect.width(), y * rect.height());
                for [a, b] in lines {
                    ui.painter().line_segment([at(a), at(b)], Stroke::new(1.25, ink));
                }
                for (p, text) in labels {
                    ui.painter().text(at(p), egui::Align2::CENTER_TOP, text, egui::FontId::proportional(12.0), ink);
                }
            }
        } else {
            let pal = crate::theme::of(ui);
            ui.painter().rect_filled(rect, 10.0, pal.gray(3));
            let msg = if self.photo.is_none() { "Open or drop a photo" } else { "Processing…" };
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(18.0), pal.gray(10));
        }
        // what's loaded, over the bottom-left of the view
        let name = if !self.shots.is_empty() {
            Some(format!("{} photos", self.shots.len()))
        } else {
            self.photo.as_ref().map(|ph| ph.path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default())
        };
        if let Some(n) = name {
            let g = ui.painter().layout_no_wrap(n, egui::FontId::proportional(13.0), ink);
            let at = Pos2::new(rect.left() + 12.0, rect.bottom() - 10.0 - g.size().y);
            let w = g.size().x;
            ui.painter().galley(at, g, ink);
            if let Some(ps) = &self.info.ps {
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(at + Vec2::new(w + 8.0, -2.0), Vec2::new(260.0, 22.0))));
                ps_badge(&mut child, ps);
            }
        }
        // what's happening, over the bottom-right of the view
        let st = ui.painter().layout_no_wrap(self.status.clone(), egui::FontId::proportional(12.0), ink.gamma_multiply(0.8));
        let sp = Pos2::new(rect.right() - 12.0 - st.size().x, rect.bottom() - 11.0 - st.size().y);
        ui.painter().galley(sp, st, ink);
        if self.processing || self.exporting {
            let r = Rect::from_center_size(sp - Vec2::new(12.0, -7.0), Vec2::splat(12.0));
            ui.put(r, egui::Spinner::new().size(12.0).color(ink));
        }
        // drag to place the key light (towards the edge = behind the object)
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
        let lp = Pos2::new(rect.center().x + self.view.light[0] * rect.width() * 0.25,
                           rect.center().y - self.view.light[1] * rect.height() * 0.25);
        ui.painter().circle_stroke(lp, 7.0, Stroke::new(2.0, crate::theme::ON_PHOTO));
        (pr, rr)
    }

    fn photo_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(ph) = &self.photo else {
            ui.label("No photo yet.");
            return false;
        };
        let mut pr = false;
        if self.picking_wb && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.picking_wb = false;
        }
        if self.picking_wb {
            ui.vertical_centered(|ui| {
                widgets::island(ui, |ui| {
                    ui.label(format!("{}  Click something on the photo that should be white or gray", icons::PIPETTE));
                    if widgets::ghost(ui, "Cancel", "Esc").clicked() {
                        self.picking_wb = false;
                    }
                });
            });
            ui.add_space(6.0);
        }
        // photo on the left, flat tiling swatch on the right
        let area = ui.available_rect_before_wrap();
        let gap = 18.0;
        let label_h = 58.0;
        let left_w = (area.width() - gap) * 0.55;
        let (tw, th) = (ph.w as f32, ph.h as f32);
        let s = (left_w / tw).min((area.height() - 8.0) / th);
        let rect = Rect::from_min_size(area.min, Vec2::new(tw * s, th * s));
        let resp = ui.interact(rect, egui::Id::unique("photo_drag"), if self.picking_wb { Sense::click() } else { Sense::drag() });
        ui.painter().image(ph.tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        if self.picking_wb {
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            }
            if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked()) {
                let k = ph.thumb.width() as f32 / tw;
                let (x, y) = (((pos.x - rect.left()) / s * k) as i64, ((pos.y - rect.top()) / s * k) as i64);
                self.p.wb = crate::pipeline::wb_gains(sample_lin(&ph.thumb, x, y, 3));
                self.picking_wb = false;
                pr = true;
            }
        }
        if resp.dragged() {
            let d = resp.drag_delta() / s;
            let full = self.p.full_crop().min(ph.w.min(ph.h));
            self.p.crop_x = (self.p.crop_x as f32 + d.x).clamp(0.0, (ph.w - full) as f32) as usize;
            self.p.crop_y = (self.p.crop_y as f32 + d.y).clamp(0.0, (ph.h - full) as f32) as usize;
        }
        // draw what will be processed: the square as the pipeline places it (turned about its
        // centre by the crop angle, kept inside the photo)
        let (tile, _, full, x0, y0) = crate::pipeline::crop_geom(ph.w, ph.h, &self.p);
        if resp.drag_stopped() {
            (self.p.crop_x, self.p.crop_y) = (x0, y0);
            pr = true;
        }
        let ang = self.p.crop_angle.to_radians();
        let (ca, sa) = (ang.cos(), ang.sin());
        let half = full as f32 / 2.0;
        let (cx, cy) = (x0 as f32 + half, y0 as f32 + half);
        // crop-frame offset (u, v) from the centre -> screen
        let scr = |u: f32, v: f32| rect.min + Vec2::new((cx + ca * u - sa * v) * s, (cy + sa * u + ca * v) * s);
        let quad = |u0: f32, v0: f32, u1: f32, v1: f32| vec![scr(u0, v0), scr(u1, v0), scr(u1, v1), scr(u0, v1)];
        let gold = crate::theme::ON_PHOTO;
        let outer = quad(-half, -half, half, half);
        ui.painter().add(egui::Shape::closed_line(outer.clone(), Stroke::new(2.0, gold)));
        let t = tile as f32;
        ui.painter().add(egui::Shape::closed_line(quad(-half, -half, -half + t, -half + t),
            Stroke::new(1.0, gold.gamma_multiply(0.5))));
        if self.rot_active {
            // guides to line the weave or grid up with while turning the crop
            let g = Stroke::new(1.0, Color32::from_white_alpha(110));
            for k in 1..12 {
                let o = -half + full as f32 * k as f32 / 12.0;
                ui.painter().line_segment([scr(o, -half), scr(o, half)], g);
                ui.painter().line_segment([scr(-half, o), scr(half, o)], g);
            }
        }
        // corner handles: drag to resize the square, the opposite corner stays put (worked out in
        // the square's own, unturned frame)
        let max_crop = ph.w.min(ph.h) * 5 / 6;
        let to_px = |q: Pos2| ((q.x - rect.left()) / s, (q.y - rect.top()) / s);
        let unturn = |q: (f32, f32)| { let (dx, dy) = (q.0 - cx, q.1 - cy); (cx + ca * dx + sa * dy, cy - sa * dx + ca * dy) };
        for i in 0..4 {
            let (corner, anchor) = (outer[i], outer[(i + 2) % 4]);
            let hr = Rect::from_center_size(corner, Vec2::splat(14.0));
            let h = ui.interact(hr, egui::Id::unique(("crop_handle", i)), Sense::drag());
            let hot = h.hovered() || h.dragged();
            ui.painter().rect_filled(Rect::from_center_size(corner, Vec2::splat(if hot { 11.0 } else { 9.0 })), 2.0, gold);
            ui.painter().rect_stroke(Rect::from_center_size(corner, Vec2::splat(if hot { 11.0 } else { 9.0 })), 2.0,
                Stroke::new(1.0, Color32::from_gray(30)), egui::StrokeKind::Outside);
            if hot {
                ui.ctx().set_cursor_icon(if i % 2 == 0 { egui::CursorIcon::ResizeNwSe } else { egui::CursorIcon::ResizeNeSw });
            }
            if h.dragged() {
                if let Some(pos) = h.interact_pointer_pos() {
                    let (crop, x, y) = crop_from_handle(unturn(to_px(anchor)), unturn(to_px(pos)), (ph.w, ph.h), &self.p, max_crop);
                    // the new square's centre, turned back into the photo
                    let nf = { let mut q = self.p.clone(); q.crop = crop; q.full_crop() } as f32;
                    let (ux, uy) = (x as f32 + nf / 2.0 - cx, y as f32 + nf / 2.0 - cy);
                    let (ncx, ncy) = (cx + ca * ux - sa * uy, cy + sa * ux + ca * uy);
                    self.p.crop = crop;
                    self.p.crop_x = (ncx - nf / 2.0).max(0.0) as usize;
                    self.p.crop_y = (ncy - nf / 2.0).max(0.0) as usize;
                }
            }
            if h.drag_stopped() {
                pr = true;
            }
        }
        if self.p.synthesized() {
            // the wider area the patches come from
            let q = crate::synth::source_params(&self.p, ph.w, ph.h);
            let (_, _, qf, qx, qy) = crate::pipeline::crop_geom(ph.w, ph.h, &q);
            let qh = qf as f32 / 2.0;
            let (qcx, qcy) = (qx as f32 + qh - cx, qy as f32 + qh - cy);
            // its centre in the crop frame, so the same turn applies
            let (qu, qv) = (ca * qcx + sa * qcy, -sa * qcx + ca * qcy);
            let pts = quad(qu - qh, qv - qh, qu + qh, qv + qh);
            dashed_poly(ui.painter(), &pts, gold.gamma_multiply(0.7));
            ui.painter().text(pts[0] + Vec2::new(4.0, 4.0), egui::Align2::LEFT_TOP, if self.p.repeat == RepeatMode::Procedural { "learns from" } else { "patch source" },
                egui::FontId::proportional(12.0), gold);
        }
        // light arrow (pointing from where the light comes); one per photo for a multi-light capture
        let c = scr(0.0, 0.0);
        let rw = full as f32 * s;
        if let Some(ps) = self.info.ps.as_ref().filter(|_| self.maps.is_some()) {
            for (i, l) in ps.lights.iter().enumerate() {
                let a = l[0].to_radians();
                let from = c + Vec2::new(a.cos(), a.sin()) * rw * 0.45;
                ui.painter().arrow(from, (c - from) * 0.45, Stroke::new(2.5, shot_color(i)));
                let label = from + Vec2::new(a.cos(), a.sin()) * 12.0;
                ui.painter().text(label, egui::Align2::CENTER_CENTER, format!("{}", i + 1), egui::FontId::proportional(15.0), shot_color(i));
            }
        } else if self.maps.is_some() {
            let a = self.info.light_from_deg.to_radians();
            let from = c + Vec2::new(a.cos(), a.sin()) * rw * 0.45;
            ui.painter().arrow(from, (c - from) * 0.6, Stroke::new(3.0, gold));
        }

        // flat swatch: scroll / pinch to zoom (up to 6 x 6 copies, down to 4 screen px per map
        // pixel), drag to move, double-click to fit
        // it takes all the room the photo leaves, so a wider window shows more copies side by side
        let sw_x = rect.right() + gap;
        let sw_w = (area.right() - sw_x).max(160.0);
        let sw = Rect::from_min_size(Pos2::new(sw_x, area.min.y), Vec2::new(sw_w, (area.height() - label_h).min(sw_w).max(160.0)));
        let aspect = sw.height() / sw.width(); // the view is `zoom` copies wide and `zoom * aspect` tall
        self.flat_sw_w = sw.width();
        match &self.flat_tex {
            Some(ft) => {
                let fit = if self.p.synthesized() { 2.0 } else { 3.0 };
                let ppp = ui.ctx().pixels_per_point();
                let one_to_one = sw.width() * ppp / ft.n as f32;
                let (zmin, zmax) = ((one_to_one / 4.0).min(fit), 6.0f32);
                let (mut zoom, mut pan) = self.flat_view.unwrap_or((fit, Vec2::ZERO));
                let mut moved = false;
                let px_per_texel = one_to_one / zoom;
                let detail = if px_per_texel >= 0.95 {
                    format!("Showing the preview map at full resolution ({} px), {} screen px per map px.", ft.n, trim_num((px_per_texel * 10.0).round() / 10.0))
                } else {
                    format!("Showing {:.0}% of the preview map's resolution ({} px).", px_per_texel * 100.0, ft.n)
                };
                let wrap = if self.p.synthesized() { " Shown 2 × 2 to check the edges wrap." } else { "" };
                let resp = ui.interact(sw, egui::Id::unique("flat_swatch"), Sense::click_and_drag())
                    .on_hover_text(format!("Scroll to zoom, drag to move, double-click to fit.{wrap}\n{detail}"));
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
                p.image(ft.levels[lvl].id(), sw, Rect::from_min_size(pan.to_pos2(), Vec2::new(zoom, zoom * aspect)), Color32::WHITE);
                if self.flat_edges {
                    let col = Color32::from_rgba_unmultiplied(255, 255, 255, 110);
                    for k in (pan.x.floor() as i32 + 1)..=((pan.x + zoom).ceil() as i32 - 1) {
                        let x = sw.left() + (k as f32 - pan.x) / zoom * sw.width();
                        p.line_segment([Pos2::new(x, sw.top()), Pos2::new(x, sw.bottom())], Stroke::new(1.0, col));
                    }
                    for k in (pan.y.floor() as i32 + 1)..=((pan.y + zoom * aspect).ceil() as i32 - 1) {
                        let y = sw.top() + (k as f32 - pan.y) / zoom * sw.width();
                        p.line_segment([Pos2::new(sw.left(), y), Pos2::new(sw.right(), y)], Stroke::new(1.0, col));
                    }
                }
                // zoom presets, top right of the swatch
                let centre = pan + Vec2::new(zoom, zoom * aspect) / 2.0;
                let set = |z: f32| Some((z, centre - Vec2::new(z, z * aspect) / 2.0));
                let mut new_view = None;
                let bw = 64.0;
                let mut br = Rect::from_min_size(Pos2::new(sw.right() - 3.0 * (bw + 4.0), sw.top() + 6.0), Vec2::new(bw, 22.0));
                if ui.put(br, egui::Button::new(format!("{}  6 × 6", icons::ZOOM_OUT)).small())
                    .on_hover_text("Zoom out to 6 × 6 copies to spot repeats").clicked() {
                    new_view = Some(set(6.0));
                }
                br = br.translate(Vec2::new(bw + 4.0, 0.0));
                if ui.put(br, egui::Button::new(format!("{}  Fit", icons::SCAN)).small())
                    .on_hover_text(format!("Back to {fit} × {fit}")).clicked() {
                    new_view = Some(None);
                }
                br = br.translate(Vec2::new(bw + 4.0, 0.0));
                if ui.put(br, egui::Button::new(format!("{}  1:1", icons::ZOOM_IN)).small())
                    .on_hover_text("One map pixel per screen pixel").clicked() {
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
                    format!("{what}, {:.0}% of one copy", zoom * 100.0)
                } else {
                    format!("{what}, {z} × {}", trim_num((zoom * aspect * 10.0).round() / 10.0))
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
            }
            None => {
                let p = ui.painter();
                let pal = crate::theme::of(ui);
                p.rect_filled(sw, 4.0, pal.gray(3));
                p.text(sw.center(), egui::Align2::CENTER_CENTER, "Tiling preview appears after processing",
                    egui::FontId::proportional(14.0), pal.gray(10));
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

/// Mean linear colour of the (2r+1)^2 block around (x, y) in an sRGB image.
fn sample_lin(img: &image::RgbImage, x: i64, y: i64, r: i64) -> [f32; 3] {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let mut sum = [0f32; 3];
    let mut n = 0.0;
    for yy in (y - r).max(0)..=(y + r).min(h - 1) {
        for xx in (x - r).max(0)..=(x + r).min(w - 1) {
            let px = img.get_pixel(xx as u32, yy as u32);
            for c in 0..3 {
                sum[c] += crate::pipeline::srgb_to_lin(px[c] as f32 / 255.0);
            }
            n += 1.0;
        }
    }
    sum.map(|v| v / f32::max(n, 1.0))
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
fn ps_badge(ui: &mut egui::Ui, ps: &PsInfo) -> egui::Response {
    let pal = crate::theme::of(ui);
    let (text, col) = match ps.residual {
        Some(r) => {
            let col = if r < 0.06 { pal.good } else if r < 0.12 { pal.warn } else { pal.bad };
            (format!("PHOTOMETRIC · fit {:.1}%", r * 100.0), col)
        }
        None => ("PHOTOMETRIC · 3 photos, no check".to_string(), pal.gray(9)),
    };
    // amber is light: dark text on it, white on the others
    let text_col = if col == pal.warn { Color32::from_gray(20) } else { pal.on_solid };
    let tip = format!(
        "Fit residual: how far the photos are from one color and tilt per pixel. Under ~6% is a good capture.\n\
         {:.1}% of samples dropped as shadow or highlight.{}",
        ps.rejected * 100.0,
        if ps.residual.is_none() { "\nExact with 3 photos, so nothing to check: add a 4th." } else { "" });
    ui.add(egui::Button::new(egui::RichText::new(text).color(text_col).small().strong()).fill(col).sense(Sense::hover()))
        .on_hover_text(tip)
}

impl App {
    /// Per-photo light directions for a multi-light capture. Returns true when the solve must rerun.
    fn lights_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut pr = false;
        let ps = self.info.ps.clone();
        if let Some(ps) = &ps {
            ps_badge(ui, ps).on_hover_text(format!(
                "Re-render match {:.2} · measured depth {:.3} mm · grain {:.1} px",
                self.info.match_corr, ps.measured_depth_mm, self.info.period_px));
            if ps.measured_depth_mm > 0.0 && (self.m.depth_mm - ps.measured_depth_mm).abs() > 0.002 {
                if widgets::soft(ui, &format!("Use measured depth ({:.3} mm)", ps.measured_depth_mm),
                    "Relief measured from the photos.")
                    .clicked()
                {
                    self.m.depth_mm = ps.measured_depth_mm.clamp(0.005, 5.0);
                    pr = true;
                }
            }
        }
        ui.horizontal(|ui| {
            let tip = "Lamp elevation above the surface, for photos without an override. 45° = as high as it is far.";
            let r = ui.add(egui::Slider::new(&mut self.p.ps_elev, 10.0..=80.0).suffix("°")).on_hover_text(tip);
            ui.label("Light height").on_hover_text(tip);
            pr |= r.drag_stopped() || (r.changed() && !r.dragged());
            let d = Params::new().ps_elev;
            if widgets::pip(ui, (self.p.ps_elev - d).abs() > 1e-3) {
                self.p.ps_elev = d;
                pr = true;
            }
        });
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
                    let al = if i == 0 {
                        "Alignment reference".to_string()
                    } else if n < 4 {
                        "Not aligned (needs 4+ photos)".to_string()
                    } else if sv.align_fit <= 0.5 {
                        format!("Not aligned (fit {:.2} too low)", sv.align_fit)
                    } else {
                        format!("Aligned: shift ({:+.1}, {:+.1}) px", sv.shift[0], sv.shift[1])
                    };
                    ui.label(egui::RichText::new(format!("{}  {}", i + 1, sv.name)).strong()).on_hover_text(al);
                    let tag = if self.p.shot_lights[i].is_some() { "set by you" } else if sure { "detected" } else { "detected, side from fit" };
                    ui.label(egui::RichText::new(format!("from {:.0}° at {:.0}° height ({tag})", used[0], used[1])).small());
                    let mut ov = self.p.shot_lights[i].is_some();
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut ov, "Override").changed() {
                            self.p.shot_lights[i] = if ov { Some(det) } else { None };
                            pr = true;
                        }
                        // reset = back to the detected light
                        if widgets::pip(ui, self.p.shot_lights[i].is_some()) {
                            self.p.shot_lights[i] = None;
                            pr = true;
                        }
                    });
                    if let Some(l) = &mut self.p.shot_lights[i] {
                        // rerun only when a drag ends: the solve reprocesses every photo
                        let r1 = ui.add(egui::Slider::new(&mut l[0], 0.0..=360.0).suffix("°").text("from"))
                            .on_hover_text("0° = right, 90° = bottom of the photo");
                        let r2 = ui.add(egui::Slider::new(&mut l[1], 10.0..=80.0).suffix("°").text("height"));
                        pr |= r1.drag_stopped() || r2.drag_stopped() || (r1.changed() && !r1.dragged()) || (r2.changed() && !r2.dragged());
                    }
                });
            });
            ui.add_space(2.0);
        }
        pr
    }
}

/// Small luminance histogram with the Levels input markers.
fn histogram_widget(ui: &mut egui::Ui, hist: &[f32], black: f32, white: f32, gamma: f32) {
    let w = ui.available_width().min(300.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 54.0), Sense::hover());
    let p = ui.painter();
    let pal = crate::theme::of(ui);
    p.rect_filled(rect, 3.0, pal.gray(3));
    let bw = rect.width() / hist.len() as f32;
    for (i, &v) in hist.iter().enumerate() {
        let x = rect.left() + i as f32 * bw;
        let h = v.sqrt() * (rect.height() - 4.0);
        p.rect_filled(Rect::from_min_max(Pos2::new(x, rect.bottom() - h), Pos2::new(x + bw, rect.bottom())), 0.0, pal.gray(8));
    }
    let mark = |t: f32, c: Color32| {
        let x = rect.left() + t.clamp(0.0, 1.0) * rect.width();
        p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.5, c));
    };
    mark(black, pal.gray(12));
    mark(white, pal.accent(9));
    // midtone point: input value that maps to 50% gray
    mark(black + (white - black) * 0.5f32.powf(gamma), pal.gray(11));
}

/// Hue picker: a slider whose track is the spectrum and whose handle shows the chosen color at
/// `sat`, with the number and label beside it like the other sliders. Returns true when changed.
fn hue_slider(ui: &mut egui::Ui, hue: &mut f32, sat: f32, label: &str, default: f32) -> bool {
    let col = |h: f32, s: f32| {
        let c = crate::grade::grade_pixel(&crate::grade::Grade { colorize: 1.0, colorize_hue: h, colorize_sat: s, ..Default::default() }, [0.5; 3]);
        Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8)
    };
    let mut changed = false;
    ui.horizontal(|ui| {
        let size = Vec2::new(ui.spacing().slider_width, ui.spacing().interact_size.y);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let r = ui.spacing().slider_rail_height.max(6.0) * 0.5 + 1.0;
        let track = rect.shrink2(Vec2::new(r, 0.0));
        if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked()) {
            *hue = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0) * 360.0;
            changed = true;
        }
        let rail = Rect::from_center_size(track.center(), Vec2::new(track.width(), 2.0 * r));
        let p = ui.painter();
        let n = 48;
        for i in 0..n {
            let x0 = rail.left() + i as f32 / n as f32 * rail.width();
            let x1 = rail.left() + (i + 1) as f32 / n as f32 * rail.width() + 0.5;
            p.rect_filled(Rect::from_min_max(Pos2::new(x0, rail.top()), Pos2::new(x1, rail.bottom())), 0.0, col((i as f32 + 0.5) / n as f32 * 360.0, 0.9));
        }
        let x = track.left() + *hue / 360.0 * track.width();
        let w = ui.style().interact(&resp);
        let hr = size.y * 0.42;
        p.circle(Pos2::new(x, rect.center().y), hr, col(*hue, sat.max(0.15)), Stroke::new(w.fg_stroke.width.max(1.5), w.fg_stroke.color));
        changed |= ui.add(egui::DragValue::new(hue).range(0.0..=360.0).suffix("°").max_decimals(0)).changed();
        ui.label(label);
        if widgets::pip(ui, (*hue - default).abs() > 0.05) {
            *hue = default;
            changed = true;
        }
    });
    changed
}

/// Font family of the app title.
const TITLE_FONT: &str = "title";

/// Text font plus the Lucide icon font, and Archivo Black for the app title. egui's emoji and
/// logo fonts are left out on purpose: no emoji may render anywhere in the app; icons come from
/// Lucide (see icons.rs).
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
    // Archivo Black (SIL Open Font License, assets/ARCHIVO_BLACK_LICENSE)
    fonts.font_data.insert("archivo-black".to_owned(),
        Arc::new(egui::FontData::from_static(include_bytes!("../assets/ArchivoBlack-Regular.ttf"))));
    fonts.families.insert(egui::FontFamily::Name(TITLE_FONT.into()), vec!["archivo-black".to_owned()]);
    ctx.set_fonts(fonts);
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

/// Dashed closed outline through `pts`.
fn dashed_poly(p: &egui::Painter, pts: &[Pos2], col: Color32) {
    let st = Stroke::new(1.5, col);
    for i in 0..pts.len() {
        p.extend(egui::Shape::dashed_line(&[pts[i], pts[(i + 1) % pts.len()]], st, 6.0, 4.0));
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
