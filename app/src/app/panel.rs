//! Side panel: the few settings that matter for the current material type up front, everything
//! else in one Advanced section. Sections open and close with the tab they belong to, and say
//! what they hold in their header so they can stay collapsed.

use super::{best_res, histogram_widget, hue_slider, parse_hex, reveal, App, Tab};
use crate::icons;
use crate::widgets;
use crate::material::{Knob, Props};
use crate::pipeline::{Params, RepeatMode, ScaleMode};
use crate::synth::Structure;
use eframe::egui::{self, Color32, Sense, Vec2};

/// Linear slider row with a changed dot; clicking the dot goes back to `d`.
fn sl(ui: &mut egui::Ui, label: &str, v: &mut f32, range: std::ops::RangeInclusive<f32>, tip: &str, d: f32) -> bool {
    widgets::slider(ui, v, range, label, tip, Some(d), false, None)
}

fn differs(a: f32, b: f32) -> bool {
    (a - b).abs() > 1e-4
}

/// Colour ranges, levels, recolour and detail are edited (brightness and saturation sit outside).
fn more_colour_edited(g: &crate::grade::Grade) -> bool {
    let mut d = g.clone();
    d.exposure = 0.0;
    d.saturation = 0.0;
    !d.is_identity() || recolor_edited(g)
}

/// Recolor's own settings differ from the defaults (its hue and saturation count even while the
/// amount is 0: their sliders show a reset button then too).
fn recolor_edited(g: &crate::grade::Grade) -> bool {
    let d = crate::grade::Grade::default();
    g.colorize > 0.0 || differs(g.colorize_hue, d.colorize_hue) || differs(g.colorize_sat, d.colorize_sat)
}

/// Settings under Advanced that differ from the type's defaults: (recovery, light, properties, relief).
fn advanced_changes(p: &Params, m: &Props, dp: &Params, dm: &Props, multi: bool) -> [usize; 4] {
    let mut rec = differs(p.denoise, dp.denoise) as usize;
    if !multi {
        rec += [(p.sfs_mix, dp.sfs_mix), (p.sfs_reg, dp.sfs_reg), (p.iso, dp.iso)].iter().filter(|(a, b)| differs(*a, *b)).count();
    }
    let light = (!multi && p.light_override.is_some()) as usize;
    // every property listed there, the type's up-front ones included (they're listed there too)
    let props = Knob::ALL.iter()
        .filter(|k| differs(k.get(m), k.get(dm)))
        .count() + (m.emission_color != dm.emission_color || m.emission_textured != dm.emission_textured) as usize;
    let relief = [
        (p.rough_crevice - p.rough_peak, dp.rough_crevice - dp.rough_peak),
        (p.tone_from_height, dp.tone_from_height),
        (p.ao, dp.ao),
    ].iter().filter(|(a, b)| differs(*a, *b)).count();
    [rec, light, props, relief]
}

/// Which sections hold settings that differ from their defaults (the material type's, or the
/// app's for what the type doesn't set). A section shows a dot when it, or any group inside it,
/// does.
struct Dirty {
    colour: bool,
    size: bool,
    look: bool,
    tiling: bool,
    lights: bool,
    formats: bool,
}

impl App {
    /// Settings that only mean something while another one is on (lacquer roughness, sheen
    /// roughness, scatter distance, IOR, glow color, recolor hue and saturation) go back to their
    /// defaults when that one is switched off, so they come back fresh. Returns (reprocess, re-render).
    pub(super) fn revert_orphans(&mut self) -> (bool, bool) {
        let (_, dm) = self.defaults_for(self.kind_applied);
        let mut rr = false;
        for k in Knob::ALL {
            if !k.active(&self.m) {
                let d = k.get(&dm);
                let v = k.get_mut(&mut self.m);
                if *v != d {
                    *v = d;
                    rr = true;
                }
            }
        }
        if self.m.emission_strength <= 0.0 && (self.m.emission_color != dm.emission_color || self.m.emission_textured != dm.emission_textured) {
            (self.m.emission_color, self.m.emission_textured) = (dm.emission_color, dm.emission_textured);
            rr = true;
        }
        let (g, gd) = (&mut self.p.grade, crate::grade::Grade::default());
        let mut pr = false;
        if g.colorize <= 0.0 && (g.colorize_hue != gd.colorize_hue || g.colorize_sat != gd.colorize_sat) {
            (g.colorize_hue, g.colorize_sat) = (gd.colorize_hue, gd.colorize_sat);
            pr = true;
        }
        (pr, rr)
    }

    /// Defaults of the two ways to give the size: the scale the photo opened with (mm per photo
    /// px), as a width for the crop as it is now and as the grain size it implies. None until
    /// that scale is known.
    pub(super) fn scale_defaults(&self) -> (Option<f32>, Option<f32>) {
        let s = self.scale_seed_mm;
        if s <= 0.0 {
            return (None, None);
        }
        let crop = (self.scale_full > 0).then(|| s * self.scale_full as f32);
        let grain = (self.info.period_px > 0.0).then(|| s * self.info.period_px);
        (crop, grain)
    }

    fn dirty(&self) -> Dirty {
        let (dp, dm) = self.defaults_for(self.kind_applied);
        let fresh = Params::new();
        let (p, m) = (&self.p, &self.m);
        let g = &p.grade;
        let colour = p.color.is_some() || p.wb != [1.0; 3] || differs(p.photo_color_var, dp.photo_color_var)
            || differs(g.exposure, 0.0) || differs(g.saturation, 0.0) || more_colour_edited(g);
        let mean = |p: &Params| (p.rough_peak + p.rough_crevice) * 0.5;
        let look = (m.depth_mm - dm.depth_mm).abs() > 0.005 * dm.depth_mm || p.flip_height != dp.flip_height
            || differs(mean(p), mean(&dp))
            || self.kind.knobs().iter().any(|(k, _)| differs(k.get(m), k.get(&dm)));
        let tiling = p.repeat != fresh.repeat || differs(p.overlap, fresh.overlap) || p.crop_angle != 0.0
            || differs(p.coverage_mm, fresh.coverage_mm) || p.synth_seed != fresh.synth_seed
            || differs(p.synth_source, fresh.synth_source) || differs(p.proc_hist, fresh.proc_hist)
            || p.synth_rotate != dp.synth_rotate || p.proc_structure != dp.proc_structure || p.proc_tune != dp.proc_tune;
        let lights = p.shot_lights.iter().any(|l| l.is_some()) || differs(p.ps_elev, fresh.ps_elev);
        let formats = !(self.opt_png && self.opt_u3m && self.opt_glb && self.opt_mtlx) || self.opt_disp;
        // the scale's own default follows the crop (resizing the crop keeps the scale)
        let (crop_d, grain_d) = self.scale_defaults();
        let off = |v: f32, d: Option<f32>| d.is_some_and(|d| (v - d).abs() > 1e-3 * v.max(1.0));
        let size = match p.scale_mode {
            ScaleMode::CropWidth => off(p.crop_mm, crop_d),
            ScaleMode::GrainSize => off(p.grain_mm, grain_d),
        };
        Dirty { colour, size, look, tiling, lights, formats }
    }

    /// Side panel. Returns (needs reprocess, needs re-render).
    pub(super) fn controls(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut pr = false;
        let mut rr = false;
        // sections that belong to a tab open when it's selected and fold away when it's left
        let on_photo = self.tab == Tab::Photo;
        let entered_photo = on_photo && self.panel_tab != Tab::Photo;
        let left_photo = !on_photo && self.panel_tab == Tab::Photo;
        self.panel_tab = self.tab;
        if self.autotest.is_none() {
            self.rot_active = false; // set again below while the Rotation slider is in use
        }
        let photo_force = if entered_photo || self.focus_repeat { Some(true) } else if left_photo { Some(false) } else { None };
        let (p0, r0) = self.revert_orphans();
        pr |= p0;
        rr |= r0;
        let dirty = self.dirty();

        ui.add_space(4.0);
        pr |= self.material_row(ui);
        ui.add_space(6.0);

        widgets::card(ui, "sec_color", "Color", "", dirty.colour, true, None, |ui| {
            pr |= self.colour_ui(ui);
        });
        widgets::card(ui, "sec_size", "Size", "", dirty.size, true, None, |ui| {
            pr |= self.scale_ui(ui);
        });
        widgets::card(ui, "sec_look", "Texture", "", dirty.look, true, None, |ui| {
            let (p, r) = self.look_ui(ui);
            pr |= p;
            rr |= r;
        });

        // tiling & crop: the Photo & crop tab's settings
        if entered_photo || self.focus_repeat {
            ui.scroll_to_cursor(Some(egui::Align::Min));
        }
        widgets::card(ui, "sec_tiling", "Tiling & crop", "", dirty.tiling, false, photo_force, |ui| {
            pr |= self.repeat_ui(ui);
        });
        if !self.shots.is_empty() {
            widgets::card(ui, "sec_lights", "Lights", "", dirty.lights, false, photo_force, |ui| {
                pr |= self.lights_ui(ui);
            });
        }

        let (p, r) = self.advanced_ui(ui);
        pr |= p;
        rr |= r;

        self.export_ui(ui, dirty.formats);
        (pr, rr)
    }

    /// Reset: every setting a changed dot can mark goes back to its default (the type's, or the
    /// app's). The color source and known color, the size, the crop and its turn, and the
    /// tiling mode are kept: they describe the photo and the job, not a tweak.
    fn reset_all(&mut self) {
        self.reset_material();
        let fresh = Params::new();
        let p = &mut self.p;
        p.grade = crate::grade::Grade::default();
        p.wb = [1.0; 3];
        p.denoise = fresh.denoise;
        p.sfs_reg = fresh.sfs_reg;
        p.flip_height = fresh.flip_height;
        p.light_override = None;
        p.overlap = fresh.overlap;
        p.coverage_mm = fresh.coverage_mm;
        p.synth_seed = fresh.synth_seed;
        p.synth_source = fresh.synth_source;
        p.proc_hist = fresh.proc_hist;
        p.shot_lights.iter_mut().for_each(|l| *l = None);
        p.ps_elev = fresh.ps_elev;
        self.m.emission_color = Props::default().emission_color;
    }

    /// Type picker, Reset (highlighted when the settings are for another type) and the guess.
    fn material_row(&mut self, ui: &mut egui::Ui) -> bool {
        let mut pr = false;
        // nothing tuned since the last type was applied: switching type takes the new defaults
        let untouched = { let (p, m) = self.defaults_for(self.kind_applied); p == self.p && m == self.m };
        ui.horizontal(|ui| {
            pr |= self.kind_combo(ui, untouched);
            let stale = self.kind != self.kind_applied;
            let text = format!("{}  Reset", icons::ROTATE_CCW);
            let tip = if stale {
                format!("Settings are still tuned for {}. Load the {} defaults; your color, size, crop and light are kept. Undo brings your settings back.",
                    self.kind_applied.label(), self.kind.label())
            } else {
                format!("Load the {} defaults; your color, size, crop and light are kept. Undo brings your settings back.", self.kind.label())
            };
            // solid while the settings belong to another type, soft otherwise
            let r = if stale { widgets::primary(ui, true, &text).on_hover_text(tip) } else { widgets::soft(ui, &text, &tip) };
            if r.clicked() {
                self.reset_all();
                pr = true;
            }
        });
        pr |= self.guess_ui(ui);
        pr
    }

    /// "From the photo" or "Match a known color", with the hex field. Also used by the setup window.
    pub(super) fn colour_source_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let mut known = self.p.color.is_some();
        changed |= widgets::segmented(ui, &mut known, &[
            (false, "From photo", "Keeps every color in the photo (terrazzo, wood, prints). Fix a color cast with the white point picker."),
            (true, "Known color", "Locks the average color to a value you know, from a swatch or spec sheet. The photo's variation is kept around it."),
        ]);
        if known {
            let mut c = self.p.color.unwrap_or([156, 175, 136]);
            ui.horizontal(|ui| {
                changed |= ui.color_edit_button_srgb(&mut c).changed();
                // keep what's being typed until it's a full hex value
                let id = ui.make_persistent_id("hex");
                let focused = ui.memory(|m| m.has_focus(id));
                let mut hex = if focused { self.hex_buf.clone() } else { format!("{:02X}{:02X}{:02X}", c[0], c[1], c[2]) };
                let r = ui.add(egui::TextEdit::singleline(&mut hex).id(id).desired_width(80.0).char_limit(7).font(egui::TextStyle::Monospace));
                if r.changed() {
                    if let Some(v) = parse_hex(&hex) {
                        c = v;
                        changed = true;
                    }
                }
                self.hex_buf = hex;
            });
            self.p.color = Some(c);
        } else {
            self.p.color = None;
        }
        changed
    }

    fn colour_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let (dp, _) = self.defaults_for(self.kind_applied);
        let mut pr = self.colour_source_ui(ui);
        let from_photo = self.p.color.is_none();
        if from_photo {
            ui.horizontal(|ui| {
                let text = format!("{}  White point", icons::PIPETTE);
                let tip = "Then click something on the photo that should be white or gray. Removes the photo's color cast from every color at once. Esc cancels.";
                let r = if self.picking_wb { widgets::primary(ui, true, &text).on_hover_text(tip) } else { widgets::soft(ui, &text, tip) };
                if r.clicked() {
                    self.picking_wb = !self.picking_wb;
                    if self.picking_wb {
                        self.tab = Tab::Photo;
                    }
                }
                if self.p.wb != [1.0; 3] && widgets::ghost(ui, icons::ROTATE_CCW, "Undo the white balance").clicked() {
                    self.p.wb = [1.0; 3];
                    pr = true;
                }
            });
        }
        pr |= sl(ui, "Color variation", &mut self.p.photo_color_var, 0.0..=1.0,
            "0 = one flat color; 1 = all of the photo's own color variation (wood, stone, terrazzo).", dp.photo_color_var);
        if from_photo {
            pr |= sl(ui, "Brightness", &mut self.p.grade.exposure, -2.0..=2.0, "In stops. Baked into the base color.", 0.0);
        }
        pr |= sl(ui, "Saturation", &mut self.p.grade.saturation, -1.0..=1.0, "", 0.0);
        let edited = more_colour_edited(&self.p.grade);
        widgets::group(ui, "sec_more_color", "Advanced", edited, false, if self.focus_grade { Some(true) } else { None }, |ui| {
            pr |= self.grade_ui(ui);
        });
        pr
    }

    pub(super) fn scale_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let before = self.p.scale_mode;
        widgets::segmented(ui, &mut self.p.scale_mode, &[
            (ScaleMode::CropWidth, "Crop width", "Give the real width of the square on the photo"),
            (ScaleMode::GrainSize, "Grain size", "Give the size of one bump, cell or thread instead"),
        ]);
        if self.p.scale_mode != before {
            // switch what's given without changing the size: convert from the current tile
            let i = &self.info;
            if i.mm_per_src_px > 0.0 {
                match self.p.scale_mode {
                    ScaleMode::CropWidth => self.p.crop_mm = i.mm_per_src_px * i.crop_px as f32,
                    ScaleMode::GrainSize => self.p.grain_mm = i.mm_per_src_px * i.period_px,
                }
            }
            changed = true;
        }
        let (crop_default, grain_default) = self.scale_defaults();
        changed |= match self.p.scale_mode {
            ScaleMode::CropWidth => widgets::slider(ui, &mut self.p.crop_mm, 2.0..=2000.0, "mm",
                "Real width of the square on the Photo & crop tab. Easiest with a ruler in the photo. Resizing the square keeps the scale.",
                crop_default, true, Some(1)),
            ScaleMode::GrainSize => widgets::slider(ui, &mut self.p.grain_mm, 0.05..=50.0, "mm",
                "Typical size of one bump, cell or thread in the texture", grain_default, true, Some(2)),
        };
        changed
    }

    /// Relief, roughness and the material properties that matter for this type.
    fn look_ui(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let (dp, dm) = self.defaults_for(self.kind_applied);
        let mut pr = false;
        let mut rr = false;
        let slope = if self.info.rms_tilt_deg > 0.0 { format!(" Average slope now {:.1}°.", self.info.rms_tilt_deg) } else { String::new() };
        pr |= widgets::slider(ui, &mut self.m.depth_mm, 0.005..=5.0, "Depth (mm)",
            &format!("Peak-to-valley height of the texture. Sets the normal map strength and the height/displacement range.{slope}"), Some(dm.depth_mm), true, None);
        pr |= ui.checkbox(&mut self.p.flip_height, format!("{}  Flip bumps and dents", icons::FLIP_VERTICAL_2)).changed();
        let (pk, cr) = (self.p.rough_peak, self.p.rough_crevice);
        let (mut mean, spread) = ((pk + cr) * 0.5, cr - pk);
        if sl(ui, "Roughness", &mut mean, 0.0..=1.0, "0 = glossy, 1 = matte. Crevices are a little rougher than peaks; set how much under Advanced.", (dp.rough_peak + dp.rough_crevice) * 0.5) {
            self.p.rough_peak = (mean - spread * 0.5).clamp(0.0, 1.0);
            self.p.rough_crevice = (mean + spread * 0.5).clamp(0.0, 1.0);
            pr = true;
        }
        for &(k, label) in self.kind.knobs() {
            if k.active(&self.m) {
                rr |= knob_ui(ui, &mut self.m, k, label, k.get(&dm));
            }
        }
        (pr, rr)
    }

    fn advanced_ui(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut pr = false;
        let mut rr = false;
        let multi = !self.shots.is_empty();
        let (dp, dm) = self.defaults_for(self.kind_applied);
        let n = advanced_changes(&self.p, &self.m, &dp, &dm, multi);
        let total: usize = n.iter().sum();
        let force = if self.focus_advanced { Some(true) } else { None };
        let resp = widgets::card(ui, "sec_advanced", "Advanced properties", "", total > 0, false, force, |ui| {
            widgets::group(ui, "adv_recovery", "Shape recovery", n[0] > 0, false, force, |ui| {
                pr |= sl(ui, "Denoise (px)", &mut self.p.denoise, 0.0..=4.0, "Blur before recovering height. Raise for noisy photos.", dp.denoise);
                if !multi {
                    // a multi-light capture measures the slopes, so these single-photo estimates don't apply
                    pr |= sl(ui, "Directional shading", &mut self.p.sfs_mix, 0.0..=1.0,
                        "How much to trust shading along the light, versus 'darker = lower'.", dp.sfs_mix);
                    pr |= sl(ui, "Isotropy", &mut self.p.iso, 0.0..=1.0,
                        "Even out detail across directions. Lower for directional textures (weaves, brushed metal, wood).", dp.iso);
                    pr |= sl(ui, "Regularization", &mut self.p.sfs_reg, 0.02..=1.0, "Higher = fewer streaks, softer relief.", dp.sfs_reg);
                }
            });
            if !multi {
                widgets::group(ui, "adv_light", "Light in the photo", n[1] > 0, false, force, |ui| {
                    pr |= self.photo_light_ui(ui);
                });
            }
            widgets::group(ui, "adv_props", "Material properties", n[2] > 0, false, force, |ui| {
                // a property that depends on another one shows only while that one is on
                for k in Knob::ALL {
                    if k.active(&self.m) {
                        rr |= knob_ui(ui, &mut self.m, k, k.label(), k.get(&dm));
                    }
                }
            });
            widgets::group(ui, "adv_relief", "Relief in color", n[3] > 0, false, force, |ui| {
                let mut spread = self.p.rough_crevice - self.p.rough_peak;
                if widgets::balance(ui, &mut spread, 0.5, "Peaks", "Crevices", "Rougher",
                    "Which is rougher, and by how much: towards Crevices for dust and wear in the grooves, towards Peaks for worn-down, shinier grooves. The middle is even.",
                    dp.rough_crevice - dp.rough_peak) {
                    let mean = (self.p.rough_peak + self.p.rough_crevice) * 0.5;
                    self.p.rough_peak = (mean - spread * 0.5).clamp(0.0, 1.0);
                    self.p.rough_crevice = (mean + spread * 0.5).clamp(0.0, 1.0);
                    pr = true;
                }
                pr |= sl(ui, "Tone from relief", &mut self.p.tone_from_height, 0.0..=1.0, "Lighter peaks and darker crevices in the base color.", dp.tone_from_height);
                pr |= sl(ui, "Ambient occlusion", &mut self.p.ao, 0.0..=1.0, "Strength of the AO map.", dp.ao);
            });
        });
        if total > 0 {
            resp.on_hover_text(format!("{total} setting{} here differ from the {} defaults. Reset (next to the type) loads them.",
                if total == 1 { "" } else { "s" }, self.kind_applied.label()));
        }
        (pr, rr)
    }

    /// Single photo: where the light came from, with an override.
    fn photo_light_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut pr = false;
        let stats = format!(
            "Re-render match with the photo {:.2} · light-axis strength {:.2} · grain {:.1} px · tile {} px from a {} px crop",
            self.info.match_corr, self.info.aniso, self.info.period_px, self.info.t, self.info.crop_px);
        ui.label(format!("Light from {:.0}°{}", self.info.light_from_deg,
            if self.info.detected_light_known { "" } else { " (side uncertain)" })).on_hover_text(stats);
        ui.horizontal(|ui| {
            let mut ov = self.p.light_override.is_some();
            if ui.checkbox(&mut ov, "Override").changed() {
                self.p.light_override = if ov { Some(self.info.light_from_deg) } else { None };
                pr = true;
            }
            if let Some(a) = &mut self.p.light_override {
                pr |= ui.add(egui::Slider::new(a, 0.0..=360.0).suffix("°"))
                    .on_hover_text("Direction the light comes from: 0° = right, 90° = bottom of the photo.").changed();
            }
            // an override is a change from what was detected: reset = back to the detected light
            if widgets::pip(ui, self.p.light_override.is_some()) {
                self.p.light_override = None;
                pr = true;
            }
        });
        pr
    }

    /// Colour adjustments beyond brightness and saturation.
    fn grade_ui(&mut self, ui: &mut egui::Ui) -> bool {
        use crate::grade::{Grade, BANDS};
        let mut ch = false;
        let from_photo = self.p.color.is_none();
        ui.horizontal(|ui| {
            ch |= widgets::toggle(ui, &mut self.p.grade.bypass, &format!("{}  Before", icons::EYE_OFF), "Show the color without any adjustments");
            if widgets::soft_enabled(ui, !self.p.grade.is_identity(), &format!("{}  Reset color", icons::ROTATE_CCW),
                "Clear every color adjustment, brightness and saturation included").clicked() {
                self.p.grade = Grade::default();
                ch = true;
            }
        });
        let g = &mut self.p.grade;
        ch |= sl(ui, "Contrast", &mut g.contrast, -1.0..=1.0, "", 0.0);
        if from_photo {
            ch |= sl(ui, "Hue", &mut g.hue_shift, -180.0..=180.0, "Turn every color around the color wheel (degrees)", 0.0);
        }

        ui.add_space(4.0);
        if let Some(m) = &self.maps {
            histogram_widget(ui, &m.hist_in, g.in_black, g.in_white, g.gamma);
        }
        ch |= sl(ui, "Black point", &mut g.in_black, 0.0..=0.95, "", 0.0);
        ch |= widgets::slider(ui, &mut g.gamma, 0.2..=5.0, "Midtones", "", Some(1.0), true, Some(2));
        ch |= sl(ui, "White point", &mut g.in_white, 0.05..=1.0, "", 1.0);
        if g.in_white < g.in_black + 0.02 {
            g.in_white = (g.in_black + 0.02).min(1.0);
        }

        let bands_edited = g.bands.iter().any(|b| *b != Default::default());
        widgets::group(ui, "grade_bands", "Color ranges", bands_edited, false, None, |ui| {
            let tip = "Adjust one family of colors, e.g. only the red chips in a terrazzo";
            widgets::segmented(ui, &mut self.hsl_mode, &[(0, "Hue", tip), (1, "Saturation", tip), (2, "Luminance", tip)]);
            for (i, (name, _, rgb)) in BANDS.iter().enumerate() {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 12.0), Sense::hover());
                    ui.painter().rect_filled(r, 3.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
                    let b = &mut g.bands[i];
                    ch |= match self.hsl_mode {
                        0 => sl(ui, name, &mut b.hue, -30.0..=30.0, "Degrees", 0.0),
                        1 => sl(ui, name, &mut b.sat, -1.0..=1.0, "", 0.0),
                        _ => sl(ui, name, &mut b.light, -1.0..=1.0, "", 0.0),
                    };
                });
            }
        });

        if from_photo {
            widgets::group(ui, "grade_recolor", "Recolor", recolor_edited(g), false, None, |ui| {
                ch |= sl(ui, "Amount", &mut g.colorize, 0.0..=1.0, "Replace the color with one hue, keeping the light and dark detail", 0.0);
                if g.colorize > 0.0 {
                    ch |= hue_slider(ui, &mut g.colorize_hue, g.colorize_sat, "Hue", Grade::default().colorize_hue);
                    ch |= sl(ui, "Saturation", &mut g.colorize_sat, 0.0..=1.0, "", Grade::default().colorize_sat);
                }
            });
        }

        ch |= sl(ui, "Blur", &mut g.blur_px, 0.0..=24.0, "Softens color noise or blotches (px at 2K). Wraps around the edges so the tile stays seamless.", 0.0);
        ch |= sl(ui, "Sharpen", &mut g.sharpen, 0.0..=2.0, "", 0.0);
        ch
    }

    /// How the texture repeats (tile / patches / procedural) plus the crop it comes from.
    fn repeat_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let (dp, _) = self.defaults_for(self.kind_applied);
        let fresh = Params::new();
        let mut ch = false;
        ch |= widgets::segmented(ui, &mut self.p.repeat, &[
            (RepeatMode::Tile, icons::GRID_2X2, "Seamless tile: the crop itself, edges blended so it repeats. Most faithful up close; the repeat can show on big surfaces."),
            (RepeatMode::Patches, icons::MAXIMIZE, "Large, from photo patches: one big texture stitched from patches of the photo along hidden seams. Real detail, nothing repeats inside it; it still wraps at its edges."),
            (RepeatMode::Procedural, icons::WAVES, "Procedural, from photo statistics: generated to match the photo's grain size, roughness, depth distribution and color. No seams or patches at any size; individual cells are softer than in the photo."),
        ]);
        ui.add_space(4.0);

        let max = self.photo.as_ref().map(|p| p.w.min(p.h) * 5 / 6).unwrap_or(4000);
        let mut c = self.p.crop as f32;
        if widgets::slider(ui, &mut c, 256.0..=max as f32, "Crop (px)",
            "Size of the square taken from the photo. You can also drag it, or its corners, on the photo.",
            (self.crop_default > 0).then_some(self.crop_default as f32), false, Some(0)) {
            self.p.crop = c as usize;
            ch = true;
        }
        // turn the crop onto the weave / grid (single photo; a multi-light stack stays unturned)
        if self.shots.is_empty() {
            ui.horizontal(|ui| {
                let tip = "Turns the crop about its center. Line a weave or grid up with the square so the texture repeats straight.";
                let r = ui.add(egui::Slider::new(&mut self.p.crop_angle, -45.0..=45.0).suffix("°").max_decimals(1)).on_hover_text(tip);
                ui.label("Rotation").on_hover_text(tip);
                // reprocess when the drag ends; the square on the photo follows live, with guides
                ch |= r.drag_stopped() || (r.changed() && !r.dragged());
                if widgets::pip(ui, self.p.crop_angle != 0.0) {
                    self.p.crop_angle = 0.0;
                    ch = true;
                }
                if self.autotest.is_none() {
                    self.rot_active = r.hovered() || r.dragged();
                }
                if let Some((off, conf)) = self.info.grid.filter(|g| g.1 >= 0.5) {
                    if widgets::soft_enabled(ui, off.abs() > 0.05, "Straighten",
                        &format!("Turn the crop {off:+.1}° so the weave or grid in the photo runs straight (measured; confidence {:.0}%).", conf * 100.0))
                        .clicked()
                    {
                        self.p.crop_angle = ((self.p.crop_angle + off) * 10.0).round() / 10.0;
                        ch = true;
                    }
                }
            });
        }
        match self.p.repeat {
            RepeatMode::Tile => {
                ch |= sl(ui, "Seam blend", &mut self.p.overlap, 0.02..=0.75,
                    "Width of the border blended to hide the seam. Wider = softer seam, but more of the tile is a mix of two areas.", Params::new().overlap);
            }
            RepeatMode::Patches | RepeatMode::Procedural => {
                ch |= widgets::slider(ui, &mut self.p.coverage_mm, 20.0..=3000.0, "Size (mm)",
                    "Real-world size of the whole texture, e.g. a seat panel or a door card", Some(fresh.coverage_mm), true, Some(0));
                if self.p.repeat == RepeatMode::Procedural {
                    // what the engine builds on top of the photo's statistics; the type picks it
                    let st = self.p.proc_structure;
                    ui.horizontal(|ui| {
                        ui.label("Structure");
                        egui::ComboBox::from_id_salt("structure").selected_text(st.label()).show_ui(ui, |ui| {
                            for s in Structure::ALL {
                                ch |= ui.selectable_value(&mut self.p.proc_structure, s, s.label()).on_hover_text(s.hint()).changed();
                            }
                        }).response.on_hover_text(format!("{}\nSet by the material type; Reset brings it back.", st.hint()));
                    });
                    // the structure's own strengths
                    let t = &mut self.p.proc_tune;
                    match st {
                        Structure::Grain => {
                            ch |= sl(ui, "Grain lines", &mut t.grain_lines, 0.0..=0.95, "Thin dark fiber lines in the wood. 0 = none, only the photo's own fiber detail.", dp.proc_tune.grain_lines);
                            ch |= sl(ui, "Growth rings", &mut t.rings, 0.0..=2.0, "Strength of the growth-ring bands, taken from the photo's own banding. 1 = as in the photo.", dp.proc_tune.rings);
                            ch |= sl(ui, "Ring waviness", &mut t.waviness, 0.0..=3.0, "How far the rings meander. 0 = straight, quarter-sawn look; higher = wavier, flat-sawn look.", dp.proc_tune.waviness);
                        }
                        Structure::Cells => {
                            ch |= sl(ui, "Cell strength", &mut t.cells, 0.0..=0.95, "How pronounced the pebbled cells are. 0 = only the photo's statistics.", dp.proc_tune.cells);
                        }
                        Structure::Weave => {
                            ch |= sl(ui, "Weave regularity", &mut t.weave, 0.0..=3.0, "How strongly the weave's repeat shows. 1 = as in the photo; higher = crisper, more even threads; 0 = no visible repeat.", dp.proc_tune.weave);
                            ch |= sl(ui, "Mottling", &mut t.mottling, 0.0..=2.0, "Blotchy color and height across several threads (heathered or slubbed yarn). 0 = even.", dp.proc_tune.mottling);
                        }
                        Structure::Flecks => {
                            ch |= sl(ui, "Fleck amount", &mut t.flecks, 0.25..=3.0, "How many chips cover the surface. 1 = as in the photo; higher = more and bigger chips, lower = fewer.", dp.proc_tune.flecks);
                        }
                        _ => {}
                    }
                    let (label, tip) = match st {
                        Structure::Grain => ("Grain sharpness", "How closely the grain lines and the height follow the photo. 1 = crisp dark grain like the original; 0 = soft, even streaks."),
                        Structure::Cells => ("Groove sharpness", "How closely the cells, grooves and tone follow the photo. 1 = deep, narrow grooves like the original; 0 = soft, even bumps."),
                        Structure::Flecks => ("Fleck sharpness", "How closely the flecks follow the photo. 1 = crisp chips with the photo's contrast; 0 = soft, blended speckle."),
                        _ => ("Groove sharpness", "How closely the height distribution follows the photo. 1 = deep, narrow grooves like the original; 0 = soft, even bumps."),
                    };
                    ch |= sl(ui, label, &mut self.p.proc_hist, 0.0..=1.0, tip, fresh.proc_hist);
                } else {
                    ch |= ui.checkbox(&mut self.p.synth_rotate, "Allow 180° turns")
                        .on_hover_text("More variety. Off for directional materials: wood grain, weaves, brushed metal.").changed();
                }
                ui.horizontal(|ui| {
                    if widgets::soft(ui, &format!("{}  New variation", icons::SHUFFLE), "A different arrangement").clicked() {
                        self.p.synth_seed = self.p.synth_seed % 99999 + 1;
                        ch = true;
                    }
                    ch |= ui.add(egui::DragValue::new(&mut self.p.synth_seed).range(1..=99999))
                        .on_hover_text("Variation number: the same number gives the same arrangement").changed();
                });
                ch |= sl(ui, "Source area (× crop)", &mut self.p.synth_source, 1.0..=3.0,
                    "How much of the photo around the crop to learn from. Bigger = more variety, but blurry or unevenly lit parts get used too.", fresh.synth_source);
            }
        }
        ch
    }

    fn export_ui(&mut self, ui: &mut egui::Ui, formats_dirty: bool) {
        widgets::card(ui, "sec_export", "Export", "", formats_dirty, true, None, |ui| self.export_body(ui, formats_dirty));
    }

    fn export_body(&mut self, ui: &mut egui::Ui, formats_dirty: bool) {
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.text_edit_singleline(&mut self.name);
        });
        // a large texture: the resolution that matches the photo's detail is highlighted
        let src = self.info.mm_per_src_px;
        let best = (self.p.synthesized() && src > 0.0).then(|| best_res(self.p.coverage_mm / src));
        let options: [usize; 3] = if self.p.synthesized() { [2048, 4096, 8192] } else { [1024, 2048, 4096] };
        // highest by default, and again whenever the kind of texture changes
        if !options.contains(&self.res) || self.res_synth != self.p.synthesized() {
            self.res = options[2];
            self.res_synth = self.p.synthesized();
        }
        let labels = options.map(|r| format!("{}K", r / 1024));
        let tips = options.map(|r| match best {
            Some(b) => format!("{r} px. Photo detail {:.3} mm/px; this is {:.3} mm/px.{}", src, self.p.coverage_mm / r as f32,
                if r == b { " Matches the photo's detail." } else if r > b { " Finer than the photo: bigger files, no extra detail." } else { " Coarser than the photo: fine grain will soften." }),
            None => format!("{r} × {r} px"),
        });
        ui.horizontal(|ui| {
            ui.label("Resolution");
            widgets::segmented(ui, &mut self.res, &[
                (options[0], labels[0].as_str(), tips[0].as_str()),
                (options[1], labels[1].as_str(), tips[1].as_str()),
                (options[2], labels[2].as_str(), tips[2].as_str()),
            ]);
        });
        ui.horizontal(|ui| {
            let can = self.maps.is_some() && !self.exporting;
            if widgets::primary(ui, can, &format!("{}  Export…", icons::DOWNLOAD)).clicked() {
                self.export();
            }
            if let Some(d) = &self.last_export {
                if widgets::ghost(ui, "Show folder", &d.display().to_string()).clicked() {
                    reveal(d);
                }
            }
        });
        widgets::group(ui, "sec_formats", "Formats", formats_dirty, false, None, |ui| {
            let u3m_tip = if self.m.emission_strength > 0.0 {
                "KeyShot: Library › Materials › Import. U3M has no emission: use the .glb or .mtlx for glow."
            } else {
                "KeyShot: Library › Materials › Import."
            };
            ui.checkbox(&mut self.opt_u3m, "U3M").on_hover_text(u3m_tip);
            ui.indent("disp", |ui| {
                ui.add_enabled(self.opt_u3m, egui::Checkbox::new(&mut self.opt_disp, "with displacement"));
            });
            ui.checkbox(&mut self.opt_png, "PNG texture set").on_hover_text("For KeyShot's Material Graph or any other renderer");
            ui.checkbox(&mut self.opt_glb, "glTF .glb").on_hover_text("KeyShot: File › Import. Also for other apps.");
            ui.checkbox(&mut self.opt_mtlx, "MaterialX / OpenPBR (.mtlx)");
        });
    }
}

/// One material property slider, with its child controls (emission colour) where it has them.
fn knob_ui(ui: &mut egui::Ui, m: &mut Props, k: Knob, label: &str, default: f32) -> bool {
    let mut ch = false;
    let v = k.get_mut(m);
    let (range, log) = match k {
        Knob::Ior => (1.0..=2.5, false),
        Knob::Scatter => (0.05..=20.0, true),
        Knob::Emission => (0.0..=20.0, true),
        _ => (0.0..=1.0, false),
    };
    ch |= widgets::slider(ui, v, range, label, k.tip(), Some(default), log, Some(2));
    if k == Knob::Emission && m.emission_strength > 0.0 {
        ui.horizontal(|ui| {
            ch |= ui.color_edit_button_srgb(&mut m.emission_color).on_hover_text("Glow color").changed();
            ch |= ui.checkbox(&mut m.emission_textured, "× texture").on_hover_text("Let the base color texture mask the glow").changed();
        });
    }
    ch
}
