//! Presentation only: colours, type sizes and the heatmap ramp.

use eframe::egui::{self, Color32, FontId, Frame, Margin, Stroke};

pub const CANVAS: Color32 = Color32::from_rgb(14, 18, 23);
pub const CHROME: Color32 = Color32::from_rgb(21, 27, 34);
pub const STRIP: Color32 = Color32::from_rgb(17, 22, 28);
pub const CONTROL: Color32 = Color32::from_rgb(28, 36, 45);
pub const LINE: Color32 = Color32::from_rgb(42, 52, 65);
pub const TEXT: Color32 = Color32::from_rgb(230, 235, 240);
pub const SOFT: Color32 = Color32::from_rgb(201, 211, 221);
pub const MUTED: Color32 = Color32::from_rgb(154, 167, 180);
pub const ACCENT: Color32 = Color32::from_rgb(255, 184, 77);
pub const ACCENT_TEXT: Color32 = Color32::from_rgb(255, 194, 102);
pub const ACCENT_FILL: Color32 = Color32::from_rgb(58, 44, 18);
pub const GOOD: Color32 = Color32::from_rgb(159, 224, 176);
pub const ERROR: Color32 = Color32::from_rgb(255, 140, 128);
pub const INK: Color32 = Color32::from_rgb(11, 15, 20);

pub fn install(ctx: &egui::Context) {
    let mut style = egui::Style {
        visuals: egui::Visuals::dark(),
        ..Default::default()
    };
    style.text_styles.extend([
        (egui::TextStyle::Heading, FontId::proportional(21.0)),
        (egui::TextStyle::Body, FontId::proportional(13.5)),
        (egui::TextStyle::Button, FontId::proportional(13.5)),
        (egui::TextStyle::Monospace, FontId::monospace(13.0)),
        (egui::TextStyle::Small, FontId::proportional(12.0)),
    ]);
    style.spacing.item_spacing = egui::vec2(8.0, 5.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.interact_size.y = 28.0;
    let visuals = &mut style.visuals;
    visuals.panel_fill = CANVAS;
    visuals.window_fill = CHROME;
    visuals.window_stroke = Stroke::new(1.0, LINE);
    visuals.extreme_bg_color = CANVAS;
    visuals.faint_bg_color = CHROME;
    visuals.selection.bg_fill = ACCENT_FILL;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.hyperlink_color = ACCENT_TEXT;
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.fg_stroke.color = TEXT;
        widget.bg_stroke = Stroke::new(1.0, LINE);
    }
    visuals.widgets.noninteractive.bg_fill = CHROME;
    visuals.widgets.inactive.bg_fill = CONTROL;
    visuals.widgets.inactive.weak_bg_fill = CONTROL;
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(38, 48, 60);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(38, 48, 60);
    visuals.widgets.active.bg_fill = ACCENT_FILL;
    visuals.widgets.active.weak_bg_fill = ACCENT_FILL;
    ctx.set_global_style(style);
}

pub fn bar(fill: Color32) -> Frame {
    Frame::new()
        .fill(fill)
        .inner_margin(Margin::symmetric(12, 6))
}

pub fn side() -> Frame {
    Frame::new().fill(CHROME).inner_margin(Margin::same(10))
}

/// Heatmap colour for a position from 0 (lowest) to 1 (highest). The ramp
/// rises in lightness through the middle so neighbouring values differ by
/// more than hue alone.
pub fn heat(fraction: f32) -> Color32 {
    const STOPS: [(f32, [u8; 3]); 6] = [
        (0.0, [91, 140, 255]),
        (0.25, [53, 200, 232]),
        (0.5, [79, 214, 106]),
        (0.75, [242, 227, 74]),
        (0.9, [247, 162, 59]),
        (1.0, [242, 104, 90]),
    ];
    let t = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };
    for pair in STOPS.windows(2) {
        let ((from, a), (to, b)) = (pair[0], pair[1]);
        if t <= to {
            let u = (t - from) / (to - from);
            let mix = |index: usize| {
                (f32::from(a[index]) + (f32::from(b[index]) - f32::from(a[index])) * u).round()
                    as u8
            };
            return Color32::from_rgb(mix(0), mix(1), mix(2));
        }
    }
    Color32::from_rgb(242, 104, 90)
}
