//! "Did it work?" on the Review screen: each cell's lambda error on the
//! drive before a change and on the drive after.

use ecuworkbench_core::ecu::{AxisRole, Table};
use eframe::egui::{self, Align2, FontId, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};

use crate::{
    model::{App, place},
    review::MUCH_THE_SAME,
    theme::{CONTROL, LINE, MUTED, TEXT},
    ui_review::{HEADING_WIDTH, NEUTRAL, change_colour},
};

/// Percentage points closer to the aim at which a cell is fully green,
/// and further from it at which it is fully red.
const FULL_AT: f64 = 8.0;

pub fn grid(app: &mut App, ui: &mut egui::Ui, table: &Table, plane: u64) {
    let compared = &app.review.compared;
    let [closer, further, same] = compared.tally();
    let names: Vec<&str> = app
        .review
        .pool
        .iter()
        .map(|kept| kept.name.as_str())
        .collect();
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        let mut words = format!(
            "{} cells have enough readings on both drives: {closer} came closer to the aim, {further} moved away, {same} stayed much the same.",
            compared.cells.len()
        );
        if let Some([was, is]) = compared.average() {
            words.push_str(&format!(
                " On average they were {was:.1} % off before and {is:.1} % off after."
            ));
        }
        ui.label(RichText::new(words).color(TEXT));
    });
    if !compared.caution.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&compared.caution).color(crate::theme::ERROR));
        });
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!(
                "Before: {}. After: this log. Big figure: how far off the aim now (+ lean, - rich). Small: how far before. Green came closer, red moved away, grey cells lack readings on one drive or both.",
                names.join(", ")
            ))
            .small()
            .color(MUTED),
        );
    });
    let shape = table.shape();
    let (columns, rows) = (shape[0], shape[1]);
    let order = crate::ui::row_order(table, rows);
    let labels = |role: AxisRole| -> Vec<String> {
        table
            .axes
            .iter()
            .find(|axis| axis.role == role)
            .map(|axis| {
                axis.labels
                    .iter()
                    .map(|label| label.strip_suffix(".0").unwrap_or(label).to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    let (x_labels, y_labels) = (labels(AxisRole::X), labels(AxisRole::Y));
    let column = ((ui.available_width() - HEADING_WIDTH - 4.0) / columns as f32).max(52.0);
    let row = 34.0;
    let size = vec2(
        HEADING_WIDTH + column * columns as f32,
        row * (rows as f32 + 1.0),
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    let font = FontId::proportional(12.5);
    let small = FontId::proportional(10.0);
    let area_of = |index: usize, line: usize| {
        Rect::from_min_size(
            pos2(
                rect.left() + HEADING_WIDTH + column * index as f32,
                rect.top() + row * line as f32,
            ),
            vec2(column - 1.0, row - 1.0),
        )
    };
    for index in 0..columns {
        let heading = area_of(index, 0);
        painter.rect_filled(heading, 0.0, CONTROL);
        painter.text(
            heading.right_center() - vec2(5.0, 0.0),
            Align2::RIGHT_CENTER,
            x_labels.get(index).cloned().unwrap_or_default(),
            font.clone(),
            TEXT,
        );
    }
    for (line, stored) in order.iter().enumerate() {
        let heading = Rect::from_min_size(
            pos2(rect.left(), rect.top() + row * (line + 1) as f32),
            vec2(HEADING_WIDTH - 1.0, row - 1.0),
        );
        painter.rect_filled(heading, 0.0, CONTROL);
        painter.text(
            heading.right_center() - vec2(5.0, 0.0),
            Align2::RIGHT_CENTER,
            y_labels.get(*stored as usize).cloned().unwrap_or_default(),
            font.clone(),
            TEXT,
        );
        for index in 0..columns {
            let area = area_of(index, line + 1);
            let Some(cell) = compared.cells.get(&[index as u64, *stored]) else {
                painter.rect_filled(area, 0.0, NEUTRAL);
                continue;
            };
            let closer = cell.closer();
            let strength = if closer.abs() < MUCH_THE_SAME {
                0.0
            } else {
                closer / FULL_AT * crate::review::FULL_COLOUR_PERCENT
            };
            painter.rect_filled(area, 0.0, change_colour(strength));
            painter.text(
                pos2(area.right() - 5.0, area.top() + 2.0),
                Align2::RIGHT_TOP,
                format!("{:+.1}", cell.after),
                font.clone(),
                TEXT,
            );
            painter.text(
                pos2(area.right() - 5.0, area.bottom() - 2.0),
                Align2::RIGHT_BOTTOM,
                format!("was {:+.1}", cell.before),
                small.clone(),
                TEXT,
            );
        }
    }
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, LINE), StrokeKind::Outside);
    let Some(position) = response.hover_pos() else {
        return;
    };
    let x = ((position.x - rect.left() - HEADING_WIDTH) / column).floor();
    let y = ((position.y - rect.top()) / row).floor() - 1.0;
    if x < 0.0 || y < 0.0 || x >= columns as f32 || y >= rows as f32 {
        return;
    }
    let site = [x as u64, order[y as usize], plane];
    let mut lines = vec![place(table, site)];
    if let Some(cell) = table.cell(site) {
        lines.push(format!("Tune {}", cell.text));
    }
    match compared.cells.get(&[site[0], site[1]]) {
        Some(cell) => {
            let leaning = |error: f64| if error >= 0.0 { "lean" } else { "rich" };
            lines.push(format!(
                "Before: {:.1} % {} of the aim, from {} readings.",
                cell.before.abs(),
                leaning(cell.before),
                cell.readings[0]
            ));
            lines.push(format!(
                "After: {:.1} % {} of the aim, from {} readings.",
                cell.after.abs(),
                leaning(cell.after),
                cell.readings[1]
            ));
        }
        None => lines.push("Not enough readings here on one drive or both.".to_owned()),
    }
    response.on_hover_text_at_pointer(lines.join("\n"));
}
