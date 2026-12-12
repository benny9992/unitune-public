//! One log channel plotted against another, over the time the Logs screen
//! is showing.

use eframe::egui::{
    self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2,
};

use crate::{
    logs::{LogView, Point, clock},
    theme::{ACCENT, CANVAS, ERROR, LINE, MUTED, SOFT, TEXT},
    ui_logs::number,
};

/// Most points drawn at once. More than this adds nothing a screen can show.
const LIMIT: usize = 20_000;
const LEFT: f32 = 64.0;
const BOTTOM: f32 = 24.0;

fn title(log: &LogView, index: Option<usize>) -> Option<String> {
    let channel = log.channels.get(index?)?;
    Some(if channel.unit.is_empty() {
        channel.name.clone()
    } else {
        format!("{} [{}]", channel.name, channel.unit)
    })
}

fn picker(
    ui: &mut egui::Ui,
    log: &LogView,
    label: &str,
    chosen: Option<usize>,
    optional: bool,
) -> Option<Option<usize>> {
    let mut picked = None;
    let text =
        title(log, chosen).unwrap_or_else(|| if optional { "None" } else { "Choose…" }.to_owned());
    let short: String = if text.chars().count() > 27 {
        text.chars().take(26).chain(['…']).collect()
    } else {
        text.clone()
    };
    let colour = if chosen.is_none() && !optional {
        ERROR
    } else {
        MUTED
    };
    ui.label(RichText::new(label).color(colour));
    egui::ComboBox::from_id_salt(("scatter", label))
        .selected_text(short)
        .width(220.0)
        .show_ui(ui, |ui| {
            if optional && ui.selectable_label(chosen.is_none(), "None").clicked() {
                picked = Some(None);
            }
            for (index, channel) in log.channels.iter().enumerate() {
                if ui
                    .selectable_label(chosen == Some(index), &channel.name)
                    .clicked()
                {
                    picked = Some(Some(index));
                }
            }
        })
        .response
        .on_hover_text(text);
    picked
}

/// Lowest and highest of some values, widened a little so points do not sit
/// on the frame.
fn bounds(values: impl Iterator<Item = f32>) -> (f32, f32) {
    let (low, high) = values.fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), value| {
        (low.min(value), high.max(value))
    });
    if !low.is_finite() {
        return (0.0, 1.0);
    }
    let pad = ((high - low) * 0.04)
        .max(low.abs().max(high.abs()) * 1e-4)
        .max(1e-6);
    (low - pad, high + pad)
}

pub fn panel(log: &mut LogView, ui: &mut egui::Ui, height: f32) {
    ui.horizontal(|ui| {
        if let Some(picked) = picker(ui, log, "Across", log.scatter.x, false) {
            log.scatter.x = picked;
        }
        ui.add_space(8.0);
        if let Some(picked) = picker(ui, log, "Up", log.scatter.y, false) {
            log.scatter.y = picked;
        }
        ui.add_space(8.0);
        if let Some(picked) = picker(ui, log, "Colour by", log.scatter.colour, true) {
            log.scatter.colour = picked;
        }
    });
    let points = log.scatter_points(LIMIT);
    let size = vec2(ui.available_width(), (height - 30.0).max(100.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter_at(rect);
    let plot = Rect::from_min_max(
        pos2(rect.left() + LEFT, rect.top() + 6.0),
        pos2(rect.right() - 8.0, rect.bottom() - BOTTOM),
    );
    painter.rect_filled(plot, 0.0, CANVAS);
    painter.rect_stroke(plot, 0.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
    if points.is_empty() {
        let words = if log.scatter.x.is_none() || log.scatter.y.is_none() {
            "Choose a channel for across and one for up."
        } else {
            "Those two channels have no readings together in the time shown."
        };
        painter.text(
            plot.center(),
            Align2::CENTER_CENTER,
            words,
            FontId::proportional(14.0),
            MUTED,
        );
        return;
    }
    let (x_low, x_high) = bounds(points.iter().map(|point| point.x));
    let (y_low, y_high) = bounds(points.iter().map(|point| point.y));
    let shades = points.iter().filter_map(|point| point.colour);
    let (c_low, c_high) = shades.fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), value| {
        (low.min(value), high.max(value))
    });
    let place = |point: &Point| {
        pos2(
            plot.left() + (point.x - x_low) / (x_high - x_low) * plot.width(),
            plot.bottom() - (point.y - y_low) / (y_high - y_low) * plot.height(),
        )
    };
    let font = FontId::proportional(11.0);
    const LINES: usize = 5;
    for line in 0..=LINES {
        let fraction = line as f32 / LINES as f32;
        let x = plot.left() + fraction * plot.width();
        let y = plot.bottom() - fraction * plot.height();
        if line > 0 && line < LINES {
            painter.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], (1.0, LINE));
            painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], (1.0, LINE));
        }
        painter.text(
            pos2(x, plot.bottom() + 4.0),
            match line {
                0 => Align2::LEFT_TOP,
                LINES => Align2::RIGHT_TOP,
                _ => Align2::CENTER_TOP,
            },
            number(x_low + fraction * (x_high - x_low)),
            font.clone(),
            SOFT,
        );
        painter.text(
            pos2(plot.left() - 6.0, y),
            match line {
                0 => Align2::RIGHT_BOTTOM,
                LINES => Align2::RIGHT_TOP,
                _ => Align2::RIGHT_CENTER,
            },
            number(y_low + fraction * (y_high - y_low)),
            font.clone(),
            SOFT,
        );
    }
    let dots = ui.painter_at(plot);
    let plain = Color32::from_rgba_unmultiplied(ACCENT.r(), ACCENT.g(), ACCENT.b(), 150);
    let side = if points.len() > 5000 { 2.0 } else { 3.0 };
    for point in &points {
        let colour = match point.colour {
            Some(value) if c_high > c_low => crate::theme::heat((value - c_low) / (c_high - c_low)),
            Some(_) => crate::theme::heat(0.5),
            None => plain,
        };
        dots.rect_filled(
            Rect::from_center_size(place(point), vec2(side, side)),
            0.0,
            colour,
        );
    }
    if c_low.is_finite() {
        // The colour scale, inside the top right corner.
        let bar = Rect::from_min_size(
            pos2(plot.right() - 190.0, plot.top() + 8.0),
            vec2(120.0, 8.0),
        );
        let steps = 30;
        for step in 0..steps {
            let width = bar.width() / steps as f32;
            painter.rect_filled(
                Rect::from_min_size(
                    pos2(bar.left() + width * step as f32, bar.top()),
                    vec2(width + 0.5, bar.height()),
                ),
                0.0,
                crate::theme::heat(step as f32 / (steps - 1) as f32),
            );
        }
        painter.text(
            bar.left_center() - vec2(5.0, 0.0),
            Align2::RIGHT_CENTER,
            number(c_low),
            font.clone(),
            SOFT,
        );
        painter.text(
            bar.right_center() + vec2(5.0, 0.0),
            Align2::LEFT_CENTER,
            number(c_high),
            font.clone(),
            SOFT,
        );
    }
    // The moment the cursor is on, so the plot and the graphs agree.
    let ring = |point: &Point, colour: Color32| {
        dots.circle_stroke(place(point), 6.0, Stroke::new(2.0, colour));
    };
    if let Some(time) = log.cursor
        && let Some(point) = points
            .iter()
            .min_by(|a, b| {
                (a.seconds - time)
                    .abs()
                    .total_cmp(&(b.seconds - time).abs())
            })
            .filter(|point| (point.seconds - time).abs() < (log.view.1 - log.view.0) / 200.0 + 0.2)
    {
        ring(point, Color32::WHITE);
    }
    let Some(pointer) = response.hover_pos().filter(|at| plot.contains(*at)) else {
        return;
    };
    let near = points
        .iter()
        .map(|point| (place(point).distance_sq(pointer), point))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(distance, _)| *distance < 14.0 * 14.0);
    let Some((_, point)) = near else {
        return;
    };
    ring(point, TEXT);
    let name = |index: Option<usize>| title(log, index).unwrap_or_default();
    let mut lines = vec![
        format!("At {}", clock(point.seconds, true)),
        format!("{}: {}", name(log.scatter.x), number(point.x)),
        format!("{}: {}", name(log.scatter.y), number(point.y)),
    ];
    if let Some(value) = point.colour {
        lines.push(format!("{}: {}", name(log.scatter.colour), number(value)));
    }
    lines.push("Click to put the cursor on this moment.".to_owned());
    let seconds = point.seconds;
    if response.clicked() {
        log.cursor = Some(seconds);
    }
    response.on_hover_text_at_pointer(lines.join("\n"));
}
