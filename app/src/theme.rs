//! Colour system, from Radix Colors (radix-ui.com/colors): Gray for every surface, border and
//! text step, a sage green as the one accent (selection, active controls, change dots, links;
//! Radix Grass with its saturation brought down, same 12 steps), and Grass / Amber / Tomato only
//! for good / so-so / bad readouts. Light and dark scales; the app follows the
//! system theme unless the user picks one.
//!
//! Radix steps: 1-2 backgrounds, 3-5 component fills (normal, hover, pressed), 6-8 borders,
//! 9-10 solid colour, 11 low-contrast text, 12 high-contrast text.

use eframe::egui::{self, Color32, Stroke, Theme, Visuals};

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

const fn scale(v: [u32; 12]) -> [Color32; 12] {
    let mut out = [Color32::BLACK; 12];
    let mut i = 0;
    while i < 12 {
        out[i] = hex(v[i]);
        i += 1;
    }
    out
}

// dark: the top step is held at step 11 (Radix's 12 reads as pure white); only the title keeps it
const GRAY_DARK: [Color32; 12] = scale([0x111111, 0x191919, 0x222222, 0x2a2a2a, 0x313131, 0x3a3a3a, 0x484848, 0x606060, 0x6e6e6e, 0x7b7b7b, 0xb4b4b4, 0xb4b4b4]);
const TITLE_DARK: Color32 = hex(0xeeeeee);
const GRAY_LIGHT: [Color32; 12] = scale([0xfcfcfc, 0xf9f9f9, 0xf0f0f0, 0xe8e8e8, 0xe0e0e0, 0xd9d9d9, 0xcecece, 0xbbbbbb, 0x8d8d8d, 0x838383, 0x646464, 0x202020]);
const SAGE_DARK: [Color32; 12] = scale([0x101311, 0x161816, 0x1f2620, 0x253227, 0x2f3e30, 0x394b3a, 0x435a45, 0x4e6950, 0x618c64, 0x6d9971, 0x8bb68e, 0xd0e3cf]);
const SAGE_LIGHT: [Color32; 12] = scale([0xfcfdfc, 0xf7f9f7, 0xedf2ed, 0xe1ebe0, 0xd2dfd2, 0xbed1be, 0xa4bea4, 0x7ca37f, 0x618c64, 0x58815a, 0x416744, 0x283429]);

/// The colours for one theme. `gray(n)` / `accent(n)` take a Radix step, 1..=12.
#[derive(Clone, Copy)]
pub struct Palette {
    gray: [Color32; 12],
    accent: [Color32; 12],
    /// solid good / so-so / bad (Grass 9 / Amber 9 / Tomato 9), for badges; `warn` takes dark text
    pub good: Color32,
    pub warn: Color32,
    pub bad: Color32,
    /// "differs from the default" dots: a muted brick (Radix Tomato, half the saturation)
    pub changed: Color32,
    /// the app title, the one thing in full white in dark mode
    pub title: Color32,
    /// text on solid fills (primary buttons, badges)
    pub on_solid: Color32,
}

impl Palette {
    pub fn gray(&self, step: usize) -> Color32 {
        self.gray[step.clamp(1, 12) - 1]
    }
    pub fn accent(&self, step: usize) -> Color32 {
        self.accent[step.clamp(1, 12) - 1]
    }
}

pub fn palette(dark: bool) -> Palette {
    Palette {
        gray: if dark { GRAY_DARK } else { GRAY_LIGHT },
        accent: if dark { SAGE_DARK } else { SAGE_LIGHT },
        good: hex(0x46a758),
        warn: hex(0xffc53d),
        changed: hex(if dark { 0xb7665c } else { 0xa24e44 }),
        title: if dark { TITLE_DARK } else { GRAY_LIGHT[11] },
        on_solid: if dark { GRAY_DARK[11] } else { Color32::WHITE },
        bad: hex(0xe54d2e),
    }
}

/// The palette for whatever theme `ui` is drawn in.
pub fn of(ui: &egui::Ui) -> Palette {
    palette(ui.visuals().dark_mode)
}

/// Accent on the photo itself (crop square, handles, light marker): the same in both themes,
/// since it sits on the image rather than on the UI.
pub const ON_PHOTO: Color32 = hex(0xa8d4a4);

fn visuals(dark: bool) -> Visuals {
    let p = palette(dark);
    let g = |s| p.gray(s);
    let a = |s| p.accent(s);
    let mut v = if dark { Visuals::dark() } else { Visuals::light() };
    // panels in step 2; the tool island and popups float on them one step up (dark) or white (light)
    v.panel_fill = g(2);
    v.window_fill = surface(dark);
    v.window_stroke = Stroke::new(1.0, g(6));
    v.extreme_bg_color = g(1);
    v.faint_bg_color = g(3);
    v.code_bg_color = g(3);
    v.weak_text_color = Some(g(10));
    v.hyperlink_color = a(11);
    v.warn_fg_color = hex(if dark { 0xffca16 } else { 0xab6400 });
    v.error_fg_color = hex(if dark { 0xff977d } else { 0xd13415 });
    // selected buttons, radio dots, text selection: a subtle sage fill with sage text
    v.selection.bg_fill = a(if dark { 5 } else { 4 });
    v.selection.stroke = Stroke::new(1.0, a(11));
    v.text_cursor.stroke = Stroke::new(2.0, a(11));
    v.text_edit_bg_color = Some(g(3));
    v.window_corner_radius = egui::CornerRadius::same(8);
    v.menu_corner_radius = egui::CornerRadius::same(6);
    // soft controls (Radix "soft" variant): a tinted fill that deepens on hover and press, no borders
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = g(2);
    w.noninteractive.weak_bg_fill = g(2);
    w.noninteractive.bg_stroke = Stroke::new(1.0, g(4)); // separators, indent lines: barely there
    w.noninteractive.fg_stroke = Stroke::new(1.0, g(11)); // body text
    w.inactive.bg_fill = g(4); // slider rails, checkbox boxes
    w.inactive.weak_bg_fill = g(3); // buttons
    w.inactive.fg_stroke = Stroke::new(1.0, g(12));
    w.hovered.bg_fill = g(5);
    w.hovered.weak_bg_fill = g(4);
    w.hovered.fg_stroke = Stroke::new(1.5, g(12));
    w.active.bg_fill = g(6);
    w.active.weak_bg_fill = g(5);
    w.active.fg_stroke = Stroke::new(2.0, g(12)); // also strong text
    w.open.bg_fill = g(4);
    w.open.weak_bg_fill = g(4);
    w.open.fg_stroke = Stroke::new(1.0, g(12));
    for s in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        s.bg_stroke = Stroke::NONE;
        s.corner_radius = egui::CornerRadius::same(5);
        s.expansion = 0.0;
    }
    v
}

/// Fill of the floating tool island and popups.
pub fn surface(dark: bool) -> Color32 {
    let p = palette(dark);
    if dark { p.gray(3) } else { p.gray(1) }
}

/// Register both themes with egui. FLEXTEX_THEME=light|dark forces one (screenshots, tests).
pub fn install(ctx: &egui::Context) {
    ctx.set_visuals_of(Theme::Dark, visuals(true));
    ctx.set_visuals_of(Theme::Light, visuals(false));
    // thin floating scrollbars in the grays (egui's foreground option paints them in the text
    // colour, which shows as a big white bar); they widen only a little on hover
    ctx.all_styles_mut(|s| {
        let sc = &mut s.spacing.scroll;
        *sc = egui::style::ScrollStyle::floating();
        sc.bar_width = 6.0;
        sc.floating_width = 3.0;
        sc.floating_allocated_width = 0.0; // the panel keeps a strip free for it instead (see app.rs)
        sc.foreground_color = false;
        sc.bar_inner_margin = 2.0;
        sc.bar_outer_margin = 0.0;
    });
    match std::env::var("FLEXTEX_THEME").as_deref() {
        Ok("light") => ctx.set_theme(egui::ThemePreference::Light),
        Ok("dark") => ctx.set_theme(egui::ThemePreference::Dark),
        _ => {}
    }
}
