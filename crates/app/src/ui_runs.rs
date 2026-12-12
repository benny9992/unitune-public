//! Two pulls laid over each other against engine speed: the run that was
//! kept, and the time the Logs screen is showing now.

use eframe::egui::{
    self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, pos2, vec2,
};

use crate::{
    logs::{LogView, Run, clock},
    theme::{LINE, MUTED, SOFT, STRIP, TEXT},
    ui_logs::{INFO, colour, number},
};

/// The kept run is drawn in this, under the present one in its own colour.
const KEPT: Color32 = Color32::from_rgb(196, 202, 210);

fn ends(values: impl Iterator<Item = f32>) -> Option<(f32, f32)> {
    values.fold(None, |ends, value| match ends {
        None => Some((value, value)),
        Some((low, high)) => Some((low.min(value), high.max(value))),
    })
}

/// The reading nearest an engine speed.
fn nearest(points: &[(f32, f32)], speed: f32) -> Option<(f32, f32)> {
    points
        .iter()
        .copied()
        .min_by(|a, b| (a.0 - speed).abs().total_cmp(&(b.0 - speed).abs()))
}

pub fn lanes(log: &mut LogView, kept: &Run, ui: &mut egui::Ui) {
    let Some(speed) = log.find(&["engine", "speed"]) else {
        ui.add_space(20.0);
        ui.label(
            RichText::new(
                "Runs are compared against engine speed, and this log has no engine speed channel.",
            )
            .color(MUTED),
        );
        return;
    };
    let shown: Vec<usize> = log
        .shown
        .iter()
        .copied()
        .filter(|channel| *channel != speed)
        .collect();
    let shown_pull = log.pull_window().unwrap_or(log.view);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Now").strong().color(TEXT));
        ui.label(
            RichText::new(format!(
                "{}, {} to {}",
                log.name,
                clock(shown_pull.0, true),
                clock(shown_pull.1, true)
            ))
            .color(SOFT),
        );
        ui.add_space(12.0);
        ui.label(RichText::new("Kept").strong().color(KEPT));
        ui.label(RichText::new(&kept.label).color(SOFT));
        ui.add_space(12.0);
        ui.label(
            RichText::new(
                "Each is the biggest climb in engine speed in its stretch, one reading per 50 rpm.",
            )
            .small()
            .color(MUTED),
        );
    });
    if shown.is_empty() {
        ui.add_space(12.0);
        ui.label(RichText::new("Tick a channel on the left to compare it.").color(MUTED));
        return;
    }
    let Some(window) = log.pull_window() else {
        ui.add_space(12.0);
        ui.label(
            RichText::new("Engine speed does not climb in the time shown. Zoom to a pull.")
                .color(MUTED),
        );
        return;
    };
    let now: Vec<Vec<(f32, f32)>> = shown
        .iter()
        .map(|channel| log.pull_points(*channel, window))
        .collect();
    // One engine speed scale for every lane, wide enough for both runs.
    let speeds = now.iter().flatten().map(|point| point.0).chain(
        kept.channels
            .iter()
            .flat_map(|c| c.points.iter().map(|p| p.0)),
    );
    let Some((slow, fast)) = ends(speeds).filter(|(slow, fast)| fast > slow) else {
        ui.add_space(12.0);
        ui.label(
            RichText::new("Engine speed does not change in the time shown. Zoom to a pull.")
                .color(MUTED),
        );
        return;
    };
    let pointer = ui.input(|input| input.pointer.hover_pos());
    let font = FontId::proportional(11.0);
    let mut last_plot = None;
    for (channel, points) in shown.iter().zip(&now) {
        let info = log.channels[*channel].clone();
        let other = kept.channel(&info.name);
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(width, log.height(*channel)), Sense::hover());
        let plot = Rect::from_min_max(pos2(rect.left() + INFO, rect.top()), rect.max);
        last_plot = Some(plot);
        let painter = ui.painter_at(rect);
        painter.rect_filled(plot, 4.0, STRIP);
        painter.rect_stroke(plot, 4.0, Stroke::new(1.0, LINE), egui::StrokeKind::Inside);
        let values = points
            .iter()
            .map(|point| point.1)
            .chain(other.iter().flat_map(|c| c.points.iter().map(|p| p.1)));
        let (low, high) = match ends(values) {
            Some((low, high)) if high > low => (low, high),
            Some((low, _)) => (low - 1.0, low + 1.0),
            None => (0.0, 1.0),
        };
        let place = |point: (f32, f32)| -> Pos2 {
            pos2(
                plot.left() + 4.0 + (point.0 - slow) / (fast - slow) * (plot.width() - 8.0),
                plot.bottom() - 6.0 - (point.1 - low) / (high - low) * (plot.height() - 12.0),
            )
        };
        let own = colour(log, *channel);
        let inside = ui.painter_at(plot);
        // A line through the readings in order of time. Readings that land
        // on the same spot as the one before are dropped: a line cannot be
        // drawn between a point and itself.
        let line = |points: &[(f32, f32)], stroke: Stroke| {
            let mut path: Vec<Pos2> = Vec::with_capacity(points.len());
            for point in points {
                let at = place(*point);
                if path.last().is_none_or(|last| last.distance_sq(at) > 0.04) {
                    path.push(at);
                }
            }
            match path.as_slice() {
                [] => {}
                [only] => {
                    inside.circle_filled(*only, 2.0, stroke.color);
                }
                _ => {
                    inside.add(egui::Shape::line(path, stroke));
                }
            }
        };
        if let Some(other) = other {
            line(&other.points, Stroke::new(1.6, KEPT));
        }
        line(points, Stroke::new(1.6, own));
        inside.text(
            plot.left_top() + vec2(5.0, 3.0),
            Align2::LEFT_TOP,
            number(high),
            font.clone(),
            SOFT,
        );
        inside.text(
            plot.left_bottom() + vec2(5.0, -3.0),
            Align2::LEFT_BOTTOM,
            number(low),
            font.clone(),
            SOFT,
        );
        // Left column: the name, and both readings at the pointer's speed.
        let text = ui.painter_at(Rect::from_min_max(
            rect.min,
            pos2(plot.left() - 6.0, rect.bottom()),
        ));
        let left = rect.left() + 4.0;
        text.text(
            pos2(left, rect.top() + 6.0),
            Align2::LEFT_TOP,
            &info.name,
            FontId::proportional(13.0),
            own,
        );
        let at_speed = pointer
            .filter(|at| at.x >= plot.left() && at.x <= plot.right())
            .map(|at| slow + (at.x - plot.left() - 4.0) / (plot.width() - 8.0) * (fast - slow));
        let read = |points: &[(f32, f32)]| {
            at_speed
                .and_then(|speed| nearest(points, speed))
                // No reading within 150 rpm is no reading at that speed.
                .filter(|point| at_speed.is_some_and(|speed| (point.0 - speed).abs() < 150.0))
                .map(|point| number(point.1))
        };
        let (mine, theirs) = (read(points), other.and_then(|other| read(&other.points)));
        text.text(
            pos2(left, rect.top() + 24.0),
            Align2::LEFT_TOP,
            format!("now {}", mine.unwrap_or_else(|| "–".to_owned())),
            FontId::proportional(13.0),
            TEXT,
        );
        text.text(
            pos2(left, rect.top() + 41.0),
            Align2::LEFT_TOP,
            match (other, theirs) {
                (None, _) => "not in the kept run".to_owned(),
                (Some(_), Some(value)) => format!("kept {value}"),
                (Some(_), None) => "kept –".to_owned(),
            },
            FontId::proportional(13.0),
            KEPT,
        );
        text.text(
            pos2(left, rect.bottom() - 6.0),
            Align2::LEFT_BOTTOM,
            &info.unit,
            font.clone(),
            MUTED,
        );
        if let Some(at) = pointer.filter(|at| at.x >= plot.left() && at.x <= plot.right()) {
            inside.line_segment(
                [pos2(at.x, plot.top()), pos2(at.x, plot.bottom())],
                Stroke::new(1.0, Color32::WHITE),
            );
        }
        ui.add_space(3.0);
    }
    // The engine speed scale, under the last lane.
    if let Some(plot) = last_plot {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
        let painter = ui.painter_at(rect);
        const MARKS: usize = 6;
        for mark in 0..=MARKS {
            let part = mark as f32 / MARKS as f32;
            painter.text(
                pos2(
                    plot.left() + 4.0 + part * (plot.width() - 8.0),
                    rect.top() + 2.0,
                ),
                match mark {
                    0 => Align2::LEFT_TOP,
                    MARKS => Align2::RIGHT_TOP,
                    _ => Align2::CENTER_TOP,
                },
                format!("{} rpm", number((slow + part * (fast - slow)).round())),
                font.clone(),
                SOFT,
            );
        }
    }
}
