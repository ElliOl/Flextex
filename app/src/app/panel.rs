//! Side panel: the few settings that matter for the current material type up front, everything
//! else in one Advanced section. Sections open and close with the tab they belong to, and say
//! what they hold in their header so they can stay collapsed.

use super::{best_res, histogram_widget, hue_bar, parse_hex, reveal, slider, App, Tab};
use crate::icons;
use crate::material::{Knob, Props};
use crate::pipeline::{Params, RepeatMode, ScaleMode};
use crate::synth::Structure;
use eframe::egui::{self, Color32, Sense, Vec2};

/// Header text: title, then a dimmer summary of what's inside.
fn head(ui: &egui::Ui, title: &str, summary: &str) -> egui::WidgetText {
    use egui::text::{LayoutJob, TextFormat};
    let font = egui::TextStyle::Button.resolve(ui.style());
    let mut job = LayoutJob::default();
    job.append(title, 0.0, TextFormat { font_id: font.clone(), color: ui.visuals().strong_text_color(), ..Default::default() });
    if !summary.is_empty() {
        job.append(summary, 10.0, TextFormat { font_id: font, color: ui.visuals().weak_text_color(), ..Default::default() });
    }
    job.into()
}

fn differs(a: f32, b: f32) -> bool {
    (a - b).abs() > 1e-4
}

fn changed_note(n: usize) -> String {
    if n == 0 { String::new() } else { format!("{n} changed") }
}

/// Colour ranges, levels, recolour and detail are edited (brightness and saturation sit outside).
fn more_colour_edited(g: &crate::grade::Grade) -> bool {
    let mut d = g.clone();
    d.exposure = 0.0;
    d.saturation = 0.0;
    !d.is_identity()
}

/// Settings under Advanced that differ from the type's defaults: (recovery, light, properties, relief).
fn advanced_changes(p: &Params, m: &Props, dp: &Params, dm: &Props, multi: bool, kind: crate::material::Kind) -> [usize; 4] {
    let mut rec = differs(p.denoise, dp.denoise) as usize;
    if !multi {
        rec += [(p.sfs_mix, dp.sfs_mix), (p.sfs_reg, dp.sfs_reg), (p.iso, dp.iso)].iter().filter(|(a, b)| differs(*a, *b)).count();
    }
    let light = (!multi && p.light_override.is_some()) as usize;
    let props = Knob::ALL.iter()
        .filter(|k| !kind.knobs().iter().any(|(q, _)| q == *k))
        .filter(|k| differs(k.get(m), k.get(dm)))
        .count() + (m.emission_color != dm.emission_color || m.emission_textured != dm.emission_textured) as usize;
    let relief = [
        (p.rough_crevice - p.rough_peak, dp.rough_crevice - dp.rough_peak),
        (p.tone_from_height, dp.tone_from_height),
        (p.ao, dp.ao),
    ].iter().filter(|(a, b)| differs(*a, *b)).count();
    [rec, light, props, relief]
}

impl App {
    /// Side panel. Returns (needs reprocess, needs re-render).
    pub(super) fn controls(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut pr = false;
        let mut rr = false;
        // sections that belong to a tab open when it's selected and fold away when it's left
        let on_photo = self.tab == Tab::Photo;
        let entered_photo = on_photo && self.panel_tab != Tab::Photo;
        let left_photo = !on_photo && self.panel_tab == Tab::Photo;
        self.panel_tab = self.tab;
        let photo_force = if entered_photo || self.focus_repeat { Some(true) } else if left_photo { Some(false) } else { None };

        ui.add_space(6.0);
        pr |= self.material_row(ui);
        ui.add_space(4.0);

        // colour
        let summary = match self.p.color {
            Some(c) => format!("match #{:02X}{:02X}{:02X}", c[0], c[1], c[2]),
            None if self.p.wb != [1.0; 3] => "from photo, white balanced".into(),
            None => "from photo".into(),
        };
        egui::CollapsingHeader::new(head(ui, "Colour", &summary)).id_salt("sec_colour").default_open(true).show(ui, |ui| {
            pr |= self.colour_ui(ui);
        });

        // size
        let summary = if !self.p.synthesized() && self.info.tile_mm > 0.0 { format!("tile {:.1} mm", self.info.tile_mm) } else { String::new() };
        egui::CollapsingHeader::new(head(ui, "Size", &summary)).id_salt("sec_size").default_open(true).show(ui, |ui| {
            pr |= self.scale_ui(ui);
        });

        egui::CollapsingHeader::new(head(ui, "Look", "")).id_salt("sec_look").default_open(true).show(ui, |ui| {
            let (p, r) = self.look_ui(ui);
            pr |= p;
            rr |= r;
        });

        // tiling & crop: the Photo & crop tab's settings
        if entered_photo || self.focus_repeat {
            ui.scroll_to_cursor(Some(egui::Align::Min));
        }
        let summary = match self.p.repeat {
            RepeatMode::Tile if self.info.tile_mm > 0.0 => format!("seamless tile, {:.1} mm", self.info.tile_mm),
            RepeatMode::Tile => "seamless tile".into(),
            RepeatMode::Patches => format!("large from patches, {:.0} mm", self.p.coverage_mm),
            RepeatMode::Procedural if self.p.proc_structure != Structure::Plain => {
                let st = match self.p.proc_structure {
                    Structure::Grain => "wood grain",
                    Structure::Weave => "weave",
                    Structure::Cells => "cells",
                    _ => "flecks",
                };
                format!("procedural {st}, {:.0} mm", self.p.coverage_mm)
            }
            RepeatMode::Procedural => format!("procedural, {:.0} mm", self.p.coverage_mm),
        };
        egui::CollapsingHeader::new(head(ui, "Tiling & crop", &summary)).id_salt("sec_tiling")
            .default_open(false).open(photo_force).show(ui, |ui| {
            pr |= self.repeat_ui(ui);
        });
        if !self.shots.is_empty() {
            let summary = match self.info.ps.as_ref().and_then(|ps| ps.residual) {
                Some(r) => format!("{} photos, fit {:.1}%", self.shots.len(), r * 100.0),
                None => format!("{} photos", self.shots.len()),
            };
            egui::CollapsingHeader::new(head(ui, "Lights", &summary)).id_salt("sec_lights")
                .default_open(false).open(photo_force).show(ui, |ui| {
                pr |= self.lights_ui(ui);
            });
        }

        let (p, r) = self.advanced_ui(ui);
        pr |= p;
        rr |= r;

        ui.add_space(6.0);
        self.export_ui(ui);
        (pr, rr)
    }

    /// Type picker, Reset (highlighted when the settings are for another type) and the guess.
    fn material_row(&mut self, ui: &mut egui::Ui) -> bool {
        let mut pr = false;
        // nothing tuned since the last type was applied: switching type takes the new defaults
        let untouched = { let (p, m) = self.defaults_for(self.kind_applied); p == self.p && m == self.m };
        ui.horizontal(|ui| {
            pr |= self.kind_combo(ui, untouched);
            let stale = self.kind != self.kind_applied;
            let mut b = egui::Button::new(format!("{}  Reset", icons::ROTATE_CCW));
            if stale {
                b = b.fill(ui.visuals().selection.bg_fill);
            }
            let tip = if stale {
                format!("Settings are still tuned for {}. Load the {} defaults; your colour, size, crop and light are kept. Undo brings your settings back.",
                    self.kind_applied.label(), self.kind.label())
            } else {
                format!("Load the {} defaults; your colour, size, crop and light are kept. Undo brings your settings back.", self.kind.label())
            };
            if ui.add(b).on_hover_text(tip).clicked() {
                self.reset_material();
                pr = true;
            }
        });
        pr |= self.guess_ui(ui);
        pr
    }

    /// "From the photo" or "Match a known colour", with the hex field. Also used by the setup window.
    pub(super) fn colour_source_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let mut known = self.p.color.is_some();
        ui.horizontal(|ui| {
            changed |= ui.radio_value(&mut known, false, "From the photo")
                .on_hover_text("Keeps every colour in the photo (terrazzo, wood, prints). Fix a colour cast with Pick white point.").changed();
            changed |= ui.radio_value(&mut known, true, "Match a known colour")
                .on_hover_text("Locks the average colour to a value you know, from a swatch or spec sheet. The photo's variation is kept around it.").changed();
        });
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
        let mut pr = self.colour_source_ui(ui);
        let from_photo = self.p.color.is_none();
        if from_photo {
            ui.horizontal(|ui| {
                let r = ui.selectable_label(self.picking_wb, "Pick white point")
                    .on_hover_text("Then click something on the photo that should be white or grey. Removes the photo's colour cast from every colour at once. Esc cancels.");
                if r.clicked() {
                    self.picking_wb = !self.picking_wb;
                    if self.picking_wb {
                        self.tab = Tab::Photo;
                    }
                }
                if self.p.wb != [1.0; 3] && ui.small_button(icons::ROTATE_CCW).on_hover_text("Undo the white balance").clicked() {
                    self.p.wb = [1.0; 3];
                    pr = true;
                }
            });
        }
        pr |= slider(ui, "Colour variation", &mut self.p.photo_color_var, 0.0..=1.0,
            "0 = one flat colour; 1 = all of the photo's own colour variation (wood, stone, terrazzo).");
        if from_photo {
            pr |= slider(ui, "Brightness", &mut self.p.grade.exposure, -2.0..=2.0, "In stops. Baked into the base colour.");
        }
        pr |= slider(ui, "Saturation", &mut self.p.grade.saturation, -1.0..=1.0, "");
        let summary = if more_colour_edited(&self.p.grade) { "edited" } else { "" };
        egui::CollapsingHeader::new(head(ui, "More colour", summary)).id_salt("sec_more_colour")
            .default_open(false).open(if self.focus_grade { Some(true) } else { None }).show(ui, |ui| {
            pr |= self.grade_ui(ui);
        });
        pr
    }

    pub(super) fn scale_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            changed |= ui.radio_value(&mut self.p.scale_mode, ScaleMode::GrainSize, "Grain size").changed();
            changed |= ui.radio_value(&mut self.p.scale_mode, ScaleMode::CropWidth, "Crop width").changed();
            match self.p.scale_mode {
                ScaleMode::GrainSize => {
                    changed |= ui.add(egui::DragValue::new(&mut self.p.grain_mm).range(0.05..=50.0).speed(0.02).suffix(" mm"))
                        .on_hover_text("Typical size of one bump, cell or thread in the texture").changed();
                }
                ScaleMode::CropWidth => {
                    changed |= ui.add(egui::DragValue::new(&mut self.p.crop_mm).range(1.0..=2000.0).speed(0.5).suffix(" mm"))
                        .on_hover_text("Real width of the square on the Photo & crop tab (measure with a ruler in frame)").changed();
                }
            }
        });
        changed
    }

    /// Relief, roughness and the material properties that matter for this type.
    fn look_ui(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut pr = false;
        let mut rr = false;
        let slope = if self.info.rms_tilt_deg > 0.0 { format!(" Average slope now {:.1}°.", self.info.rms_tilt_deg) } else { String::new() };
        pr |= ui.add(egui::Slider::new(&mut self.m.depth_mm, 0.005..=5.0).logarithmic(true).text("Depth (mm)"))
            .on_hover_text(format!("Peak-to-valley height of the texture. Sets the normal map strength and the height/displacement range.{slope}")).changed();
        pr |= ui.checkbox(&mut self.p.flip_height, format!("{}  Flip bumps and dents", icons::FLIP_VERTICAL_2)).changed();
        let (pk, cr) = (self.p.rough_peak, self.p.rough_crevice);
        let (mut mean, spread) = ((pk + cr) * 0.5, cr - pk);
        if slider(ui, "Roughness", &mut mean, 0.0..=1.0, "0 = glossy, 1 = matte. Crevices are a little rougher than peaks; set how much under Advanced.") {
            self.p.rough_peak = (mean - spread * 0.5).clamp(0.0, 1.0);
            self.p.rough_crevice = (mean + spread * 0.5).clamp(0.0, 1.0);
            pr = true;
        }
        for &(k, label) in self.kind.knobs() {
            if k.active(&self.m) {
                rr |= knob_ui(ui, &mut self.m, k, label);
            }
        }
        (pr, rr)
    }

    fn advanced_ui(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut pr = false;
        let mut rr = false;
        let multi = !self.shots.is_empty();
        let (dp, dm) = self.defaults_for(self.kind_applied);
        let n = advanced_changes(&self.p, &self.m, &dp, &dm, multi, self.kind);
        let total: usize = n.iter().sum();
        let force = if self.focus_advanced { Some(true) } else { None };
        egui::CollapsingHeader::new(head(ui, "Advanced", &changed_note(total))).id_salt("sec_advanced").default_open(false).open(force).show(ui, |ui| {
            egui::CollapsingHeader::new(head(ui, "Shape recovery", &changed_note(n[0]))).id_salt("adv_recovery").open(force).show(ui, |ui| {
                pr |= slider(ui, "Denoise (px)", &mut self.p.denoise, 0.0..=4.0, "Blur before recovering height. Raise for noisy photos.");
                if !multi {
                    // a multi-light capture measures the slopes, so these single-photo estimates don't apply
                    pr |= slider(ui, "Directional shading", &mut self.p.sfs_mix, 0.0..=1.0,
                        "How much to trust shading along the light, versus 'darker = lower'.");
                    pr |= slider(ui, "Isotropy", &mut self.p.iso, 0.0..=1.0,
                        "Even out detail across directions. Lower for directional textures (weaves, brushed metal, wood).");
                    pr |= slider(ui, "Regularisation", &mut self.p.sfs_reg, 0.02..=1.0, "Higher = fewer streaks, softer relief.");
                }
            });
            if !multi {
                egui::CollapsingHeader::new(head(ui, "Light in the photo", &changed_note(n[1]))).id_salt("adv_light").open(force).show(ui, |ui| {
                    pr |= self.photo_light_ui(ui);
                });
            }
            egui::CollapsingHeader::new(head(ui, "Material properties", &changed_note(n[2]))).id_salt("adv_props").open(force).show(ui, |ui| {
                for k in Knob::ALL {
                    let on = k.active(&self.m);
                    rr |= ui.add_enabled_ui(on, |ui| knob_ui(ui, &mut self.m, k, k.label())).inner;
                }
            });
            egui::CollapsingHeader::new(head(ui, "Relief in colour", &changed_note(n[3]))).id_salt("adv_relief").open(force).show(ui, |ui| {
                let mut spread = self.p.rough_crevice - self.p.rough_peak;
                if slider(ui, "Roughness variation", &mut spread, -0.5..=0.5, "How much rougher the crevices are than the peaks.") {
                    let mean = (self.p.rough_peak + self.p.rough_crevice) * 0.5;
                    self.p.rough_peak = (mean - spread * 0.5).clamp(0.0, 1.0);
                    self.p.rough_crevice = (mean + spread * 0.5).clamp(0.0, 1.0);
                    pr = true;
                }
                pr |= slider(ui, "Tone from relief", &mut self.p.tone_from_height, 0.0..=1.0, "Lighter peaks and darker crevices in the base colour.");
                pr |= slider(ui, "Ambient occlusion", &mut self.p.ao, 0.0..=1.0, "Strength of the AO map.");
            });
        });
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
        });
        pr
    }

    /// Colour adjustments beyond brightness and saturation.
    fn grade_ui(&mut self, ui: &mut egui::Ui) -> bool {
        use crate::grade::{Grade, BANDS};
        let mut ch = false;
        let from_photo = self.p.color.is_none();
        ui.horizontal(|ui| {
            ch |= ui.toggle_value(&mut self.p.grade.bypass, format!("{}  Before", icons::EYE_OFF))
                .on_hover_text("Show the colour without any adjustments").changed();
            if ui.add_enabled(!self.p.grade.is_identity(), egui::Button::new(format!("{}  Reset colour", icons::ROTATE_CCW)))
                .on_hover_text("Clear every colour adjustment, brightness and saturation included").clicked() {
                self.p.grade = Grade::default();
                ch = true;
            }
        });
        let g = &mut self.p.grade;
        ch |= ui.add(egui::Slider::new(&mut g.contrast, -1.0..=1.0).text("Contrast")).changed();
        if from_photo {
            ch |= ui.add(egui::Slider::new(&mut g.hue_shift, -180.0..=180.0).suffix("°").text("Hue")).changed();
        }

        ui.add_space(4.0);
        if let Some(m) = &self.maps {
            histogram_widget(ui, &m.hist_in, g.in_black, g.in_white, g.gamma);
        }
        ch |= ui.add(egui::Slider::new(&mut g.in_black, 0.0..=0.95).text("Black point")).changed();
        ch |= ui.add(egui::Slider::new(&mut g.gamma, 0.2..=5.0).logarithmic(true).text("Midtones")).changed();
        ch |= ui.add(egui::Slider::new(&mut g.in_white, 0.05..=1.0).text("White point")).changed();
        if g.in_white < g.in_black + 0.02 {
            g.in_white = (g.in_black + 0.02).min(1.0);
        }

        let bands_edited = g.bands.iter().any(|b| *b != Default::default());
        egui::CollapsingHeader::new(head(ui, "Colour ranges", if bands_edited { "edited" } else { "" })).id_salt("grade_bands").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.hsl_mode, 0, "Hue");
                ui.selectable_value(&mut self.hsl_mode, 1, "Saturation");
                ui.selectable_value(&mut self.hsl_mode, 2, "Luminance");
            }).response.on_hover_text("Adjust one family of colours, e.g. only the red chips in a terrazzo");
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
        });

        if from_photo {
            egui::CollapsingHeader::new(head(ui, "Recolour", if g.colorize > 0.0 { "on" } else { "" })).id_salt("grade_recolour").show(ui, |ui| {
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
            });
        }

        ch |= ui.add(egui::Slider::new(&mut g.blur_px, 0.0..=24.0).text("Blur"))
            .on_hover_text("Softens colour noise or blotches (px at 2K). Wraps around the edges so the tile stays seamless.").changed();
        ch |= ui.add(egui::Slider::new(&mut g.sharpen, 0.0..=2.0).text("Sharpen")).changed();
        ch
    }

    /// How the texture repeats (tile / patches / procedural) plus the crop it comes from.
    fn repeat_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut ch = false;
        ch |= ui.radio_value(&mut self.p.repeat, RepeatMode::Tile, format!("{}  Seamless tile", icons::GRID_2X2))
            .on_hover_text("The crop itself, edges blended so it repeats. Most faithful up close; the repeat can show on big surfaces.").changed();
        ch |= ui.radio_value(&mut self.p.repeat, RepeatMode::Patches, format!("{}  Large, from photo patches", icons::MAXIMIZE))
            .on_hover_text("One big texture stitched from patches of the photo along hidden seams. Real detail, nothing repeats inside it; it still wraps at its edges.").changed();
        ch |= ui.radio_value(&mut self.p.repeat, RepeatMode::Procedural, format!("{}  Procedural, from photo statistics", icons::WAVES))
            .on_hover_text("Generated to match the photo's grain size, roughness, depth distribution and colour. No seams or patches at any size; individual cells are softer than in the photo.").changed();
        ui.add_space(4.0);

        let max = self.photo.as_ref().map(|p| p.w.min(p.h) * 5 / 6).unwrap_or(4000);
        let mut c = self.p.crop as f32;
        if ui.add(egui::Slider::new(&mut c, 256.0..=max as f32).text("Crop (px)"))
            .on_hover_text("Size of the square taken from the photo. You can also drag it, or its corners, on the photo.").changed() {
            self.p.crop = c as usize;
            ch = true;
        }
        match self.p.repeat {
            RepeatMode::Tile => {
                ch |= slider(ui, "Seam blend", &mut self.p.overlap, 0.02..=0.75,
                    "Width of the border blended to hide the seam. Wider = softer seam, but more of the tile is a mix of two areas.");
            }
            RepeatMode::Patches | RepeatMode::Procedural => {
                ch |= ui.add(egui::Slider::new(&mut self.p.coverage_mm, 20.0..=3000.0).logarithmic(true).text("Size (mm)"))
                    .on_hover_text("Real-world size of the whole texture, e.g. a seat panel or a door card").changed();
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
                            ch |= slider(ui, "Grain lines", &mut t.grain_lines, 0.0..=0.95, "Thin dark fibre lines in the wood. 0 = none, only the photo's own fibre detail.");
                            ch |= slider(ui, "Growth rings", &mut t.rings, 0.0..=2.0, "Strength of the growth-ring bands, taken from the photo's own banding. 1 = as in the photo.");
                            ch |= slider(ui, "Ring waviness", &mut t.waviness, 0.0..=3.0, "How far the rings meander. 0 = straight, quarter-sawn look; higher = wavier, flat-sawn look.");
                        }
                        Structure::Cells => {
                            ch |= slider(ui, "Cell strength", &mut t.cells, 0.0..=0.95, "How pronounced the pebbled cells are. 0 = only the photo's statistics.");
                        }
                        _ => {}
                    }
                    let (label, tip) = match st {
                        Structure::Grain => ("Grain sharpness", "How closely the grain lines and the height follow the photo. 1 = crisp dark grain like the original; 0 = soft, even streaks."),
                        Structure::Cells => ("Groove sharpness", "How closely the cells, grooves and tone follow the photo. 1 = deep, narrow grooves like the original; 0 = soft, even bumps."),
                        Structure::Flecks => ("Fleck sharpness", "How closely the flecks follow the photo. 1 = crisp chips with the photo's contrast; 0 = soft, blended speckle."),
                        _ => ("Groove sharpness", "How closely the height distribution follows the photo. 1 = deep, narrow grooves like the original; 0 = soft, even bumps."),
                    };
                    ch |= ui.add(egui::Slider::new(&mut self.p.proc_hist, 0.0..=1.0).text(label)).on_hover_text(tip).changed();
                } else {
                    ch |= ui.checkbox(&mut self.p.synth_rotate, "Allow 180° turns")
                        .on_hover_text("More variety. Off for directional materials: wood grain, weaves, brushed metal.").changed();
                }
                ui.horizontal(|ui| {
                    if ui.button(format!("{}  New variation", icons::SHUFFLE)).clicked() {
                        self.p.synth_seed = self.p.synth_seed % 99999 + 1;
                        ch = true;
                    }
                    ch |= ui.add(egui::DragValue::new(&mut self.p.synth_seed).range(1..=99999))
                        .on_hover_text("Variation number: the same number gives the same arrangement").changed();
                });
                ch |= ui.add(egui::Slider::new(&mut self.p.synth_source, 1.0..=3.0).text("Source area (× crop)"))
                    .on_hover_text("How much of the photo around the crop to learn from. Bigger = more variety, but blurry or unevenly lit parts get used too.").changed();
            }
        }
        ch
    }

    fn export_ui(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.strong("Export");
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.text_edit_singleline(&mut self.name);
        });
        // a large texture: the resolution that matches the photo's detail is highlighted
        let src = self.info.mm_per_src_px;
        let best = (self.p.synthesized() && src > 0.0).then(|| best_res(self.p.coverage_mm / src));
        ui.horizontal(|ui| {
            ui.label("Resolution");
            let options: &[usize] = if self.p.synthesized() { &[2048, 4096, 8192] } else { &[1024, 2048, 4096] };
            for &r in options {
                let text = if best == Some(r) { egui::RichText::new(format!("{r}")).strong() } else { egui::RichText::new(format!("{r}")) };
                let resp = ui.selectable_value(&mut self.res, r, text);
                if let Some(b) = best {
                    resp.on_hover_text(format!("Photo detail {:.3} mm/px; {r} px = {:.3} mm/px.{}",
                        src, self.p.coverage_mm / r as f32,
                        if r == b { " Matches the photo's detail." } else if r > b { " Finer than the photo: bigger files, no extra detail." } else { " Coarser than the photo: fine grain will soften." }));
                }
            }
            if !options.contains(&self.res) {
                self.res = options[1];
            }
        });
        ui.horizontal(|ui| {
            let can = self.maps.is_some() && !self.exporting;
            if ui.add_enabled(can, egui::Button::new(format!("{}  Export…", icons::DOWNLOAD))).clicked() {
                self.export();
            }
            if let Some(d) = &self.last_export {
                if ui.link("Show folder").on_hover_text(d.display().to_string()).clicked() {
                    reveal(d);
                }
            }
        });
        let mut formats = vec![];
        for (on, name) in [(self.opt_u3m, "U3M"), (self.opt_png, "PNG"), (self.opt_glb, "glb"), (self.opt_mtlx, "mtlx")] {
            if on {
                formats.push(name);
            }
        }
        egui::CollapsingHeader::new(head(ui, "Formats", &formats.join(", "))).id_salt("sec_formats").show(ui, |ui| {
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
fn knob_ui(ui: &mut egui::Ui, m: &mut Props, k: Knob, label: &str) -> bool {
    let mut ch = false;
    let v = k.get_mut(m);
    let s = match k {
        Knob::Ior => egui::Slider::new(v, 1.0..=2.5),
        Knob::Scatter => egui::Slider::new(v, 0.05..=20.0).logarithmic(true).max_decimals(2),
        Knob::Emission => egui::Slider::new(v, 0.0..=20.0).logarithmic(true).max_decimals(2),
        _ => egui::Slider::new(v, 0.0..=1.0),
    };
    ch |= ui.add(s.text(label)).on_hover_text(k.tip()).changed();
    if k == Knob::Emission && m.emission_strength > 0.0 {
        ui.horizontal(|ui| {
            ch |= ui.color_edit_button_srgb(&mut m.emission_color).on_hover_text("Glow colour").changed();
            ch |= ui.checkbox(&mut m.emission_textured, "× texture").on_hover_text("Let the base colour texture mask the glow").changed();
        });
    }
    ch
}
