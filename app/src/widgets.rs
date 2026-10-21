//! Shared controls in the app's style (see theme.rs): a segmented control for picking one of a
//! few options, tabs, and an icon toggle. Soft fills, no borders.

use crate::theme;
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use egui::collapsing_header::CollapsingState;

/// One of a few options, as a row of segments in a tinted track; the picked one is raised.
/// Each option: (value, text or icon, tooltip). Returns true when the pick changed.
pub fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str, &str)]) -> bool {
    let pal = theme::of(ui);
    let dark = ui.visuals().dark_mode;
    let font = egui::TextStyle::Button.resolve(ui.style());
    let pad = Vec2::new(10.0, 4.0);
    let h = ui.spacing().interact_size.y;
    let widths: Vec<f32> = options.iter().map(|(_, t, _)| {
        ui.painter().layout_no_wrap(t.to_string(), font.clone(), pal.gray(12)).size().x + 2.0 * pad.x
    }).collect();
    let total = Vec2::new(widths.iter().sum::<f32>() + 4.0, h);
    let (rect, _) = ui.allocate_exact_size(total, Sense::hover());
    ui.painter().rect_filled(rect, 6.0, pal.gray(3));
    let mut x = rect.left() + 2.0;
    let mut changed = false;
    for (i, (v, text, tip)) in options.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, rect.top() + 2.0), Vec2::new(widths[i], h - 4.0));
        x += widths[i];
        let id = ui.scope_id().with(("seg", rect.min.x as i32, rect.min.y as i32, i));
        let mut resp = ui.interact(r, id, Sense::click());
        if !tip.is_empty() {
            resp = resp.on_hover_text(*tip);
        }
        if resp.clicked() && *value != *v {
            *value = *v;
            changed = true;
        }
        let on = *value == *v;
        if on {
            // raised segment: the lightest surface in light mode, a lifted grey in dark mode
            ui.painter().rect_filled(r, 5.0, if dark { pal.gray(6) } else { pal.gray(1) });
        } else if resp.hovered() {
            ui.painter().rect_filled(r, 5.0, pal.gray(4));
        }
        let col = if on { pal.gray(12) } else { pal.gray(11) };
        ui.painter().text(r.center(), Align2::CENTER_CENTER, *text, font.clone(), col);
    }
    changed
}

/// A soft toggle button showing an icon (or short text); the accent tint when on.
pub fn toggle(ui: &mut egui::Ui, on: &mut bool, icon: &str, tip: &str) -> bool {
    let r = ui.add(egui::Button::selectable(*on, icon)).on_hover_text(tip);
    if r.clicked() {
        *on = !*on;
        true
    } else {
        false
    }
}

/// Ghost button: just its text or icon until hovered, then a soft fill. For secondary actions.
pub fn ghost(ui: &mut egui::Ui, text: &str, tip: &str) -> egui::Response {
    ghost_enabled(ui, true, text, tip)
}

pub fn ghost_enabled(ui: &mut egui::Ui, enabled: bool, text: &str, tip: &str) -> egui::Response {
    let pal = theme::of(ui);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, pal.gray(12));
    let size = Vec2::new(galley.size().x + 16.0, ui.spacing().interact_size.y);
    let (rect, mut resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, if resp.is_pointer_button_down_on() { pal.gray(5) } else { pal.gray(4) });
    }
    let col = if !enabled { pal.gray(8) } else if resp.hovered() { pal.gray(12) } else { pal.gray(11) };
    ui.painter().galley_with_override_text_color(rect.center() - galley.size() / 2.0, galley, col);
    if !tip.is_empty() {
        resp = resp.on_hover_text(tip);
    }
    resp
}

/// The one primary action on screen: a solid accent button.
pub fn primary(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    filled(ui, enabled, text, "", true, 0.0)
}

/// Soft button: a light accent tint that deepens on hover and press. For actions in the panel.
pub fn soft(ui: &mut egui::Ui, text: &str, tip: &str) -> egui::Response {
    filled(ui, true, text, tip, false, 0.0)
}

pub fn soft_enabled(ui: &mut egui::Ui, enabled: bool, text: &str, tip: &str) -> egui::Response {
    filled(ui, enabled, text, tip, false, 0.0)
}

/// Soft button at least `width` wide (text centred), e.g. two side by side across a panel.
pub fn soft_wide(ui: &mut egui::Ui, width: f32, text: &str, tip: &str) -> egui::Response {
    filled(ui, true, text, tip, false, width)
}

fn filled(ui: &mut egui::Ui, enabled: bool, text: &str, tip: &str, solid: bool, min_w: f32) -> egui::Response {
    let pal = theme::of(ui);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, pal.gray(12));
    let size = Vec2::new((galley.size().x + 20.0).max(min_w), ui.spacing().interact_size.y + 4.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let down = resp.is_pointer_button_down_on();
    let (fill, col) = match (enabled, solid) {
        (false, _) => (pal.gray(3), pal.gray(8)),
        (true, true) => (if down { pal.accent(11) } else if resp.hovered() { pal.accent(10) } else { pal.accent(9) }, pal.on_solid),
        (true, false) => (if down { pal.accent(5) } else if resp.hovered() { pal.accent(4) } else { pal.accent(3) }, pal.accent(11)),
    };
    ui.painter().rect_filled(rect, 5.0, fill);
    ui.painter().galley_with_override_text_color(rect.center() - galley.size() / 2.0, galley, col);
    if !tip.is_empty() {
        resp = resp.on_hover_text(tip);
    }
    resp
}

/// Frame of the floating tool island: the surface colour, rounded, a soft shadow, no border.
pub fn island_frame(ui: &egui::Ui, margin: egui::Margin) -> egui::Frame {
    let dark = ui.visuals().dark_mode;
    egui::Frame::new()
        .fill(theme::surface(dark))
        .corner_radius(10)
        .inner_margin(margin)
        .shadow(egui::Shadow { offset: [0, 2], blur: 10, spread: 0, color: egui::Color32::from_black_alpha(if dark { 70 } else { 22 }) })
}

/// A tool island: a floating, rounded row of controls.
pub fn island<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    island_frame(ui, egui::Margin { left: 8, right: 12, top: 5, bottom: 5 }).show(ui, |ui| ui.horizontal(add).inner).inner
}

/// A panel section: header (title, change dot, summary, chevron) that opens and closes the body,
/// then a thin rule. Returns the header (for a tooltip). `force` opens or closes it this frame (a tab switching to its settings).
pub fn card<R>(ui: &mut egui::Ui, id: &str, title: &str, summary: &str, dot: bool, default_open: bool,
               force: Option<bool>, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::Response {
    let out = fold(ui, id, title, summary, dot, default_open, force, false, add);
    let pal = theme::of(ui);
    let y = ui.cursor().top() + 1.0;
    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, pal.gray(4)));
    ui.add_space(4.0);
    out
}

/// A group inside a card: a small uppercase header row that opens and closes its part.
pub fn group<R>(ui: &mut egui::Ui, id: &str, title: &str, dot: bool, default_open: bool,
                force: Option<bool>, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::Response {
    ui.add_space(2.0);
    let pal = theme::of(ui);
    let y = ui.cursor().top();
    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, pal.gray(4)));
    ui.add_space(2.0);
    fold(ui, id, title, "", dot, default_open, force, true, add)
}

#[allow(clippy::too_many_arguments)]
fn fold<R>(ui: &mut egui::Ui, id: &str, title: &str, summary: &str, dot: bool, default_open: bool,
           force: Option<bool>, small: bool, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::Response {
    let pal = theme::of(ui);
    let id = ui.make_persistent_id(id);
    let mut st = CollapsingState::load_with_default_open(ui.ctx(), id, default_open);
    if let Some(f) = force {
        st.set_open(f);
    }
    let h = if small { 24.0 } else { 28.0 };
    let (rect, header) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::click());
    if header.clicked() {
        st.toggle(ui);
    }
    let p = ui.painter_at(rect);
    let hot = header.hovered();
    let (font, text, col) = if small {
        (FontId::proportional(11.5), title.to_uppercase(), if hot { pal.gray(12) } else { pal.gray(10) })
    } else {
        (FontId::proportional(14.5), title.to_string(), pal.gray(12))
    };
    let g = p.layout_no_wrap(text, font, col);
    let mut x = rect.left();
    let cy = rect.center().y;
    let gw = g.size().x;
    p.galley(Pos2::new(x, cy - g.size().y / 2.0), g, col);
    x += gw + 6.0;
    if dot {
        p.circle_filled(Pos2::new(x + 2.5, cy), 3.0, pal.changed);
        x += 12.0;
    }
    if !summary.is_empty() {
        let s = p.layout_no_wrap(summary.to_string(), FontId::proportional(13.0), pal.gray(10));
        p.galley(Pos2::new(x + 2.0, cy - s.size().y / 2.0), s, pal.gray(10));
    }
    let chev = if st.is_open() { crate::icons::CHEVRON_DOWN } else { crate::icons::CHEVRON_RIGHT };
    // a scrim behind the chevron so a long summary never runs under it
    let cr = Rect::from_min_max(Pos2::new(rect.right() - 22.0, rect.top()), rect.max);
    p.rect_filled(cr, 0.0, ui.visuals().panel_fill);
    p.text(Pos2::new(rect.right() - 2.0, cy), Align2::RIGHT_CENTER, chev, FontId::proportional(14.0), if hot { pal.gray(12) } else { pal.gray(10) });
    st.show_body_unindented(ui, |ui| {
        ui.add_space(2.0);
        add(ui);
        ui.add_space(4.0);
    });
    st.store(ui.ctx());
    header
}

// ------------------------------------------------------------------ tool island (Rayon-style)

const TOOL: f32 = 30.0;

/// An icon tool: ghost until hovered; the soft accent tint while `on` (the active tool or view).
pub fn tool(ui: &mut egui::Ui, icon: &str, on: bool, enabled: bool, tip: &str) -> egui::Response {
    let pal = theme::of(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(TOOL), if enabled { Sense::click() } else { Sense::hover() });
    let fill = if on { Some(pal.accent(if resp.hovered() { 4 } else { 3 })) } else if enabled && resp.hovered() { Some(pal.gray(4)) } else { None };
    if let Some(f) = fill {
        ui.painter().rect_filled(rect, 7.0, f);
    }
    let col = if !enabled { pal.gray(8) } else if on { pal.accent(11) } else if resp.hovered() { pal.gray(12) } else { pal.gray(11) };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, FontId::proportional(17.0), col);
    if tip.is_empty() { resp } else { resp.on_hover_text(tip) }
}

/// A tool with options: the icon with a small corner mark; clicking it opens a labelled menu
/// below the island. `on` tints it like an active tool.
pub fn tool_menu(ui: &mut egui::Ui, icon: &str, on: bool, tip: &str, add: impl FnOnce(&mut egui::Ui)) {
    tool_popup(ui, icon, on, tip, egui::PopupCloseBehavior::CloseOnClick, add);
}

/// Like `tool_menu`, but for a slider: it stays open while it's used, until a click outside.
pub fn tool_panel(ui: &mut egui::Ui, icon: &str, on: bool, tip: &str, add: impl FnOnce(&mut egui::Ui)) {
    tool_popup(ui, icon, on, tip, egui::PopupCloseBehavior::CloseOnClickOutside, add);
}

fn tool_popup(ui: &mut egui::Ui, icon: &str, on: bool, tip: &str, close: egui::PopupCloseBehavior, add: impl FnOnce(&mut egui::Ui)) {
    let pal = theme::of(ui);
    let resp = tool(ui, icon, on, true, tip);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    if open && !on {
        ui.painter().rect_filled(resp.rect, 7.0, pal.gray(4));
        ui.painter().text(resp.rect.center(), Align2::CENTER_CENTER, icon, FontId::proportional(17.0), pal.gray(12));
    }
    // corner mark: this tool has options
    let c = resp.rect.right_bottom() - Vec2::new(6.0, 6.0);
    ui.painter().add(egui::Shape::convex_polygon(vec![c + Vec2::new(3.0, -3.0), c + Vec2::new(3.0, 3.0), c + Vec2::new(-3.0, 3.0)],
        if on { pal.accent(11) } else { pal.gray(10) }, Stroke::NONE));
    // narrow; a picking menu closes once something is picked
    egui::Popup::menu(&resp)
        .close_behavior(close)
        .gap(10.0)
        .show(|ui| {
            ui.set_width(190.0);
            add(ui);
        });
}

/// Thin divider between tool groups.
pub fn divider(ui: &mut egui::Ui) {
    let pal = theme::of(ui);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(9.0, TOOL), Sense::hover());
    ui.painter().vline(rect.center().x, (rect.top() + 6.0)..=(rect.bottom() - 6.0), Stroke::new(1.0, pal.gray(5)));
}

/// Heading at the top of a tool menu.
pub fn menu_title(ui: &mut egui::Ui, title: &str) {
    ui.label(egui::RichText::new(title).color(theme::of(ui).gray(10)));
}

/// A row in a tool menu: icon (or blank), label, picked state. Returns true when clicked.
pub fn menu_item(ui: &mut egui::Ui, icon: &str, label: &str, on: bool) -> bool {
    let pal = theme::of(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
    if on || resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, if on { pal.accent(3) } else { pal.gray(4) });
    }
    let col = if on { pal.accent(11) } else { pal.gray(12) };
    ui.painter().text(Pos2::new(rect.left() + 10.0, rect.center().y), Align2::LEFT_CENTER, icon, FontId::proportional(15.0), col);
    ui.painter().text(Pos2::new(rect.left() + 34.0, rect.center().y), Align2::LEFT_CENTER, label, FontId::proportional(14.0), col);
    resp.clicked()
}

// ------------------------------------------------------------------ changed dots

/// Slot for a small ghost reset button after a changed control's label (the changed dot sits on
/// the section title). Always takes the same room, so it appearing never moves the row. Returns
/// true when clicked (reset that value).
pub fn pip(ui: &mut egui::Ui, changed: bool) -> bool {
    let pal = theme::of(ui);
    let h = ui.spacing().interact_size.y;
    let (btn, bresp) = ui.allocate_exact_size(Vec2::new(20.0, h), if changed { Sense::click() } else { Sense::hover() });
    if !changed {
        return false;
    }
    if bresp.hovered() {
        ui.painter().rect_filled(btn.shrink2(Vec2::new(0.0, 2.0)), 5.0, pal.gray(4));
    }
    ui.painter().text(btn.center(), Align2::CENTER_CENTER, crate::icons::ROTATE_CCW, FontId::proportional(12.0),
        if bresp.hovered() { pal.gray(12) } else { pal.gray(10) });
    bresp.on_hover_text("Changed from the default. Click to reset.").clicked()
}

/// A two-way slider from the middle: `-max..max`, a tick at 0, the fill running from the middle
/// to the handle, a word at each end. Then the label and the changed dot. Returns true when changed.
#[allow(clippy::too_many_arguments)]
pub fn balance(ui: &mut egui::Ui, v: &mut f32, max: f32, left: &str, right: &str, label: &str, tip: &str, default: f32) -> bool {
    ends(ui, v, -max..=max, left, right, label, tip, default)
}

/// A slider between two named ends, with no number: a word at each end, the fill running from 0
/// to the handle (from the middle, with a tick there, when the range spans 0). Then the label and
/// the changed dot. Returns true when changed.
#[allow(clippy::too_many_arguments)]
pub fn ends(ui: &mut egui::Ui, v: &mut f32, range: std::ops::RangeInclusive<f32>, left: &str, right: &str,
            label: &str, tip: &str, default: f32) -> bool {
    let pal = theme::of(ui);
    let (lo, hi) = (*range.start(), *range.end());
    ui.horizontal(|ui| {
        let mut ch = false;
        let small = FontId::proportional(11.5);
        // as wide as a slider with its number box, so the label lines up with the sliders' labels;
        // the end words sit inside that span, the track between them
        let s = ui.spacing();
        let size = Vec2::new(s.slider_width + s.item_spacing.x + s.interact_size.x, s.interact_size.y);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let (lg, rg) = (ui.painter().layout_no_wrap(left.to_string(), small.clone(), pal.gray(10)),
                        ui.painter().layout_no_wrap(right.to_string(), small, pal.gray(10)));
        let track = Rect::from_min_max(Pos2::new(rect.left() + lg.size().x + 6.0 + 7.0, rect.top()),
                                       Pos2::new(rect.right() - rg.size().x - 6.0 - 7.0, rect.bottom()));
        if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked()) {
            let t = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0);
            *v = ((lo + t * (hi - lo)) * 100.0).round() / 100.0;
            ch = true;
        }
        let p = ui.painter();
        let cy = rect.center().y;
        let at = |v: f32| track.left() + ((v - lo) / (hi - lo)).clamp(0.0, 1.0) * track.width();
        let rail = Rect::from_min_max(Pos2::new(track.left(), cy - 2.5), Pos2::new(track.right(), cy + 2.5));
        p.rect_filled(rail, 2.5, pal.gray(4));
        let (x, x0) = (at(*v), at(0.0));
        let fill = Rect::from_min_max(Pos2::new(x.min(x0), cy - 2.5), Pos2::new(x.max(x0), cy + 2.5));
        p.rect_filled(fill, 2.5, pal.accent(8));
        if lo < 0.0 && hi > 0.0 {
            p.vline(x0, (cy - 6.0)..=(cy + 6.0), Stroke::new(1.0, pal.gray(8)));
        }
        let w = ui.style().interact(&resp);
        p.circle(Pos2::new(x, cy), size.y * 0.32, w.bg_fill, Stroke::new(1.5, pal.gray(11)));
        p.galley(Pos2::new(rect.left(), cy - lg.size().y / 2.0), lg, pal.gray(10));
        p.galley(Pos2::new(rect.right() - rg.size().x, cy - rg.size().y / 2.0), rg, pal.gray(10));
        let lr = ui.label(label);
        if !tip.is_empty() {
            resp.on_hover_text(tip);
            lr.on_hover_text(tip);
        }
        if pip(ui, (*v - default).abs() > 1e-4) {
            *v = default;
            ch = true;
        }
        ch
    }).inner
}

/// A slider row: track, value, label, then the changed dot (click it to go back to `default`).
/// `log` for ranges spanning orders of magnitude. Returns true when the value changed.
#[allow(clippy::too_many_arguments)]
pub fn slider(ui: &mut egui::Ui, v: &mut f32, range: std::ops::RangeInclusive<f32>, label: &str, tip: &str,
              default: Option<f32>, log: bool, decimals: Option<usize>) -> bool {
    ui.horizontal(|ui| {
        let mut s = egui::Slider::new(v, range).logarithmic(log);
        if let Some(d) = decimals {
            s = s.max_decimals(d);
        }
        let mut r = ui.add(s);
        let mut lr = ui.label(label);
        if !tip.is_empty() {
            r = r.on_hover_text(tip);
            lr = lr.on_hover_text(tip);
        }
        let _ = lr;
        let mut ch = r.changed();
        if let Some(d) = default {
            // log ranges get a looser match (their values come from scaling, not typing)
            let off = (*v - d).abs() > if log { 1e-3 } else { 1e-4 } * d.abs().max(1.0);
            if pip(ui, off) {
                *v = d;
                ch = true;
            }
        }
        ch
    }).inner
}
