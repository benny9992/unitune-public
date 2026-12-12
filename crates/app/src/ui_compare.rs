//! The Compare screen: the open tune against another one, cell by cell.

use ecuworkbench_core::ecu::{AxisRole, Site, Table};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Rect, RichText, Sense, Stroke, StrokeKind, pos2,
    vec2,
};

use crate::{
    model::{App, Mode, place},
    theme::{ACCENT_FILL, ACCENT_TEXT, CONTROL, ERROR, LINE, MUTED, SOFT, TEXT},
    ui_review::change_colour,
};

const ROW: f32 = 30.0;
const HEADING_WIDTH: f32 = 62.0;
const MIN_COLUMN: f32 = 40.0;
const LIST_WIDTH: f32 = 290.0;
const NEUTRAL: Color32 = Color32::from_rgb(34, 40, 49);

/// How far the open tune's value is from the other tune's, in percent of
/// the other's. `None` when either is not a number.
pub fn difference_percent(mine: &str, other: &str) -> Option<f64> {
    let (mine, other) = (
        mine.trim().parse::<f64>().ok()?,
        other.trim().parse::<f64>().ok()?,
    );
    if mine == other {
        Some(0.0)
    } else if other == 0.0 {
        Some(if mine > 0.0 { 100.0 } else { -100.0 })
    } else {
        Some((mine - other) / other.abs() * 100.0)
    }
}

fn choose(app: &mut App) {
    let extensions: Vec<&str> = app
        .slots()
        .iter()
        .find(|slot| slot.key == "tune")
        .map(|slot| slot.extensions.to_vec())
        .unwrap_or_default();
    if let Some(path) = crate::ui::pick("Choose the tune to compare with", &extensions) {
        app.open_reference(&path);
    }
}

pub fn screen(app: &mut App, ui: &mut egui::Ui) {
    ui.heading("Compare with another tune");
    let Some(mine) = app.loaded.as_ref().map(|loaded| loaded.tune_name.clone()) else {
        ui.label(
            RichText::new("Open your tune first. Then choose a second tune here to see every table and input or output that differs.")
                .color(SOFT),
        );
        if ui.button("ECU setup").clicked() {
            app.mode = Mode::Setup;
        }
        return;
    };
    app.refresh_comparison();
    let other = app.reference.as_ref().map(|other| other.tune_name.clone());
    ui.horizontal(|ui| {
        ui.label(RichText::new("Open tune").color(MUTED));
        ui.label(RichText::new(&mine).strong());
        ui.add_space(10.0);
        ui.label(RichText::new("compared with").color(MUTED));
        match &other {
            Some(name) => ui.label(RichText::new(name).strong()),
            None => ui.label(RichText::new("nothing yet").color(MUTED)),
        };
        let label = if other.is_some() {
            "Choose another…"
        } else {
            "Choose a tune…"
        };
        if ui.button(label).clicked() {
            choose(app);
        }
    });
    if !app.error.is_empty() {
        ui.label(RichText::new(&app.error).color(ERROR));
    }
    saved_versions(app, ui);
    let Some(comparison) = app.comparison.clone() else {
        ui.add_space(6.0);
        ui.label(
            RichText::new("Choose a saved tune for the same ECU. Any other file it needs is taken from the open tune.")
                .color(SOFT),
        );
        return;
    };
    let count = |number: usize, one: &str, many: &str| {
        format!("{number} {}", if number == 1 { one } else { many })
    };
    ui.label(
        RichText::new(format!(
            "{}, {}. {}.",
            count(comparison.tables.len(), "table differs", "tables differ"),
            count(comparison.same, "is the same", "are the same"),
            count(
                comparison.io.len(),
                "input or output is assigned differently",
                "inputs and outputs are assigned differently"
            ),
        ))
        .color(SOFT),
    );
    ui.add_space(4.0);
    let height = ui.available_height();
    let width = ui.available_width();
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            vec2(LIST_WIDTH, height),
            Layout::top_down(Align::Min),
            |ui| list(app, ui, &comparison),
        );
        ui.separator();
        ui.allocate_ui_with_layout(
            vec2((width - LIST_WIDTH - 20.0).max(200.0), height),
            Layout::top_down(Align::Min),
            |ui| detail(app, ui, &comparison),
        );
    });
}

/// The copies kept of this tune each time it was saved, newest first.
fn saved_versions(app: &mut App, ui: &mut egui::Ui) {
    if app.saves.is_empty() {
        return;
    }
    let mut compare = None;
    let mut noted = None;
    egui::CollapsingHeader::new(format!("Saved versions ({})", app.saves.len()))
        .id_salt("saved-versions")
        .show(ui, |ui| {
            ui.label(
                RichText::new("A copy is kept every time you save, with what was changed. Add a note so you know later why.")
                    .small()
                    .color(MUTED),
            );
            egui::ScrollArea::vertical()
                .id_salt("saved-versions-list")
                .max_height(170.0)
                .show(ui, |ui| {
                    for index in (0..app.saves.len()).rev() {
                        let saved = &app.saves[index];
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&saved.when).monospace().color(TEXT));
                            if ui.button("Compare").clicked() {
                                compare = Some(saved.file.clone());
                            }
                            let mut note = saved.note.clone();
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut note)
                                        .id_salt(("save-note", index))
                                        .hint_text("note")
                                        .desired_width(240.0),
                                )
                                .changed()
                            {
                                noted = Some((index, note));
                            }
                            let what = match saved.changed.as_slice() {
                                [] => String::new(),
                                [one] => one.clone(),
                                [first, rest @ ..] => format!("{first} and {} more", rest.len()),
                            };
                            ui.label(
                                RichText::new(format!("{} cells  ·  {what}", saved.cells))
                                    .small()
                                    .color(SOFT),
                            )
                            .on_hover_text(saved.changed.join("\n"));
                        });
                    }
                });
        });
    if let Some((index, note)) = noted {
        app.set_save_note(index, &note);
    }
    if let Some(file) = compare {
        app.open_reference(&file);
    }
}

/// For a table whose axis points differ between the two tunes: bring the
/// other tune's values across, read at this tune's points.
fn fit_button(app: &mut App, ui: &mut egui::Ui) {
    if ui
        .button("Fit the other tune's values to this tune's axis points")
        .on_hover_text(
            "Reads the other tune's table at each of this tune's axis points, between its cells and held at the edge beyond them, and stages the result here. This tune's axis points stay as they are.",
        )
        .clicked()
    {
        let count = app.take_reference_fitted();
        if count > 0 {
            app.message = format!(
                "Fitted the other tune's table to this tune's axis points: {count} cells staged. Look it over on the Tune screen."
            );
        } else if app.error.is_empty() {
            app.message = "Fitted to this tune's axis points, the other tune's table is the same as this one.".to_owned();
        }
    }
}

fn caption(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).small().strong().color(MUTED));
}

fn list(app: &mut App, ui: &mut egui::Ui, comparison: &crate::compare::Comparison) {
    egui::ScrollArea::vertical()
        .id_salt("compare-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            caption(ui, "TABLES THAT DIFFER");
            if comparison.tables.is_empty() {
                ui.label(RichText::new("None. Every shared table is the same.").color(SOFT));
            }
            for table in &comparison.tables {
                let chosen = app.selected.as_ref() == Some(&table.id);
                let count = if table.note.is_empty() {
                    table.changed.to_string()
                } else {
                    "!".to_owned()
                };
                let width = ui.available_width();
                let (rect, response) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
                let painter = ui.painter_at(rect);
                if chosen {
                    painter.rect_filled(rect, 3.0, ACCENT_FILL);
                } else if response.hovered() {
                    painter.rect_filled(rect, 3.0, CONTROL);
                }
                painter.text(
                    rect.right_center() - vec2(6.0, 0.0),
                    Align2::RIGHT_CENTER,
                    &count,
                    FontId::proportional(12.0),
                    if chosen { ACCENT_TEXT } else { MUTED },
                );
                let room = painter.with_clip_rect(Rect::from_min_max(
                    rect.min,
                    pos2(rect.right() - 44.0, rect.bottom()),
                ));
                room.text(
                    rect.left_center() + vec2(6.0, 0.0),
                    Align2::LEFT_CENTER,
                    &table.name,
                    FontId::proportional(13.0),
                    if chosen { ACCENT_TEXT } else { TEXT },
                );
                if response.on_hover_text(&table.name).clicked() {
                    app.select_table(table.id.clone());
                }
            }
            if !comparison.io.is_empty() {
                caption(ui, "INPUTS AND OUTPUTS");
                for (function, mine, other) in &comparison.io {
                    ui.label(RichText::new(function).color(TEXT));
                    ui.label(
                        RichText::new(format!("   {mine}   (other: {other})"))
                            .small()
                            .color(SOFT),
                    );
                }
            }
            for (title, names) in [
                ("ONLY IN THE OPEN TUNE", &comparison.only_mine),
                ("ONLY IN THE OTHER TUNE", &comparison.only_other),
            ] {
                if !names.is_empty() {
                    ui.add_space(6.0);
                    egui::CollapsingHeader::new(
                        RichText::new(format!("{title} ({})", names.len()))
                            .small()
                            .strong()
                            .color(MUTED),
                    )
                    .id_salt(title)
                    .show(ui, |ui| {
                        for name in names {
                            ui.label(RichText::new(name).small().color(SOFT));
                        }
                    });
                }
            }
        });
}

fn detail(app: &mut App, ui: &mut egui::Ui, comparison: &crate::compare::Comparison) {
    let found = app
        .selected
        .as_ref()
        .and_then(|id| comparison.tables.iter().find(|table| &table.id == id));
    let (Some(table), Some(other)) = (app.table.clone(), app.reference_table.clone()) else {
        ui.label(RichText::new("Choose a table on the left.").color(SOFT));
        return;
    };
    ui.label(RichText::new(crate::model::full_name(&table.summary)).strong());
    if let Some(note) = found
        .map(|found| &found.note)
        .filter(|note| !note.is_empty())
    {
        ui.label(RichText::new(format!("{note} It cannot be shown cell by cell.")).color(ERROR));
        fit_button(app, ui);
        return;
    }
    if table.shape() != other.shape() {
        ui.label(RichText::new("This table is a different size in the other tune.").color(ERROR));
        fit_button(app, ui);
        return;
    }
    let editable = matches!(
        table.summary.edit,
        ecuworkbench_core::ecu::EditPolicy::Editable
    );
    ui.horizontal(|ui| {
        let differing = found.map_or(0, |found| found.changed);
        ui.label(RichText::new(format!("{differing} cells differ")).color(SOFT));
        ui.add_enabled_ui(editable && differing > 0, |ui| {
            if ui
                .button("Take the other tune's values")
                .on_hover_text(
                    "Stages the other tune's value in every cell of this table that differs.",
                )
                .clicked()
            {
                let count = app.take_reference(false);
                if count > 0 {
                    app.message = format!("Took {count} values from the other tune.");
                }
            }
            if ui
                .add_enabled(
                    app.selection().is_some(),
                    egui::Button::new("Take for the selection"),
                )
                .clicked()
            {
                let count = app.take_reference(true);
                app.message = format!("Took {count} values from the other tune.");
            }
        });
        let layers = table.shape()[2];
        if layers > 1 {
            ui.add_space(10.0);
            ui.label(RichText::new("Layer").color(MUTED));
            for layer in 0..layers as u64 {
                if ui
                    .selectable_label(app.plane == layer, (layer + 1).to_string())
                    .clicked()
                {
                    app.plane = layer;
                }
            }
        }
    });
    ui.label(
        RichText::new("Each cell shows this tune's value, with the other tune's underneath where they differ. Green is higher than the other tune, red is lower, full colour at 20%.")
            .small()
            .color(MUTED),
    );
    let plane = app.plane;
    egui::ScrollArea::both()
        .id_salt("compare")
        .auto_shrink([false, false])
        .show(ui, |ui| grid(app, ui, &table, &other, plane));
}

fn grid(app: &mut App, ui: &mut egui::Ui, table: &Table, other: &Table, plane: u64) {
    let shape = table.shape();
    let (columns, rows) = (shape[0], shape[1]);
    let order = crate::ui::row_order(table, rows);
    let labels = |role: AxisRole| -> Vec<String> {
        let labels = table
            .axes
            .iter()
            .find(|axis| axis.role == role)
            .map(|axis| axis.labels.clone())
            .unwrap_or_default();
        if !labels.is_empty() && labels.iter().all(|label| label.ends_with(".0")) {
            labels
                .iter()
                .map(|label| label[..label.len() - 2].to_owned())
                .collect()
        } else {
            labels
        }
    };
    let (x_labels, y_labels) = (labels(AxisRole::X), labels(AxisRole::Y));
    let longest = table
        .cells
        .iter()
        .chain(&other.cells)
        .map(|cell| cell.text.chars().count())
        .chain(x_labels.iter().map(|label| label.chars().count()))
        .max()
        .unwrap_or(0);
    let column = ((ui.available_width() - HEADING_WIDTH - 4.0) / columns as f32)
        .max(MIN_COLUMN)
        .max(longest as f32 * 7.4 + 12.0)
        .min(260.0);
    let size = vec2(
        HEADING_WIDTH + column * columns as f32,
        ROW * (rows as f32 + 1.0),
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    let font = FontId::proportional(12.5);
    let small = FontId::proportional(10.5);
    let cell_rect = |index: usize, line: usize| {
        Rect::from_min_size(
            pos2(
                rect.left() + HEADING_WIDTH + column * index as f32,
                rect.top() + ROW * (line as f32 + 1.0),
            ),
            vec2(column - 1.0, ROW - 1.0),
        )
    };
    for index in 0..columns {
        let heading = Rect::from_min_size(
            pos2(
                rect.left() + HEADING_WIDTH + column * index as f32,
                rect.top(),
            ),
            vec2(column - 1.0, ROW - 1.0),
        );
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
            pos2(rect.left(), rect.top() + ROW * (line as f32 + 1.0)),
            vec2(HEADING_WIDTH - 1.0, ROW - 1.0),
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
            let site = [index as u64, *stored, plane];
            let (Some(mine), Some(theirs)) = (app.value(site), other.cell(site)) else {
                continue;
            };
            let area = cell_rect(index, line);
            if mine == theirs.text {
                painter.rect_filled(area, 0.0, NEUTRAL);
                painter.text(
                    area.right_center() - vec2(5.0, 0.0),
                    Align2::RIGHT_CENTER,
                    &mine,
                    font.clone(),
                    MUTED,
                );
            } else {
                let fill = match difference_percent(&mine, &theirs.text) {
                    Some(percent) => change_colour(percent),
                    None => ACCENT_FILL,
                };
                painter.rect_filled(area, 0.0, fill);
                painter.text(
                    pos2(area.right() - 5.0, area.top() + 2.0),
                    Align2::RIGHT_TOP,
                    &mine,
                    font.clone(),
                    Color32::WHITE,
                );
                painter.text(
                    pos2(area.right() - 5.0, area.bottom() - 2.0),
                    Align2::RIGHT_BOTTOM,
                    &theirs.text,
                    small.clone(),
                    Color32::from_rgb(232, 236, 240),
                );
            }
            if app.cell == Some(site) {
                painter.rect_stroke(
                    area,
                    0.0,
                    Stroke::new(2.0, Color32::WHITE),
                    StrokeKind::Inside,
                );
                if let Some(typed) = &app.editing {
                    let mut entry = area;
                    entry.set_left(area.right() - area.width().max(72.0));
                    painter.rect_filled(entry, 0.0, Color32::WHITE);
                    painter.text(
                        area.right_center() - vec2(5.0, 0.0),
                        Align2::RIGHT_CENTER,
                        format!("{typed}|"),
                        font.clone(),
                        crate::theme::INK,
                    );
                }
            }
        }
    }
    if let Some((x, y)) = app.selection() {
        let lines: Vec<usize> = (0..rows)
            .filter(|line| (y[0]..=y[1]).contains(&order[*line]))
            .collect();
        if let (Some(first), Some(last)) = (lines.first(), lines.last()) {
            let outline = cell_rect(x[0] as usize, *first).union(cell_rect(x[1] as usize, *last));
            painter.rect_stroke(
                outline.expand(1.0),
                0.0,
                Stroke::new(2.0, Color32::WHITE),
                StrokeKind::Outside,
            );
        }
    }
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, LINE), StrokeKind::Outside);
    let site_at = |position: egui::Pos2, clamp: bool| -> Option<Site> {
        let x = ((position.x - rect.left() - HEADING_WIDTH) / column).floor();
        let y = ((position.y - rect.top()) / ROW).floor() - 1.0;
        let (max_x, max_y) = (columns as f32 - 1.0, rows as f32 - 1.0);
        let inside = x >= 0.0 && y >= 0.0 && x <= max_x && y <= max_y;
        (inside || clamp).then(|| {
            [
                x.clamp(0.0, max_x) as u64,
                order[y.clamp(0.0, max_y) as usize],
                plane,
            ]
        })
    };
    let (origin, shift) = ui.input(|input| (input.pointer.press_origin(), input.modifiers.shift));
    let pointer = response.interact_pointer_pos();
    let mut pressed = None;
    if response.drag_started() {
        pressed = origin.and_then(|position| site_at(position, false));
    } else if response.dragged() {
        if let Some(site) = pointer.and_then(|position| site_at(position, true)) {
            app.extend_to(site);
        }
    } else if response.clicked() {
        pressed = pointer.and_then(|position| site_at(position, false));
    }
    if let Some(site) = pressed {
        ui.memory_mut(|memory| {
            if let Some(focused) = memory.focused() {
                memory.surrender_focus(focused);
            }
        });
        if shift {
            app.extend_to(site);
        } else {
            app.select_cell(site);
        }
    }
    if response.double_clicked()
        && let Some(site) = app.cell
    {
        app.editing = app.value(site);
    }
    if response.secondary_clicked()
        && let Some(site) = pointer.and_then(|position| site_at(position, false))
        && !app.is_selected(site)
    {
        app.select_cell(site);
    }
    response.context_menu(|ui| {
        if ui.button("Take the other tune's value").clicked() {
            app.take_reference(true);
            ui.close();
        }
        ui.separator();
        crate::ui::adjust_menu(app, ui, &order);
    });
    crate::ui::scale_box(app, ui);
    crate::ui::keyboard(app, ui, &order);
    if let Some(site) = response
        .hover_pos()
        .and_then(|position| site_at(position, false))
        && let (Some(mine), Some(theirs)) = (app.value(site), other.cell(site))
    {
        let mut lines = vec![place(table, site)];
        if mine == theirs.text {
            lines.push(format!("{mine} in both tunes."));
        } else {
            let by = difference_percent(&mine, &theirs.text)
                .map(|percent| format!(" ({percent:+.1}%)"))
                .unwrap_or_default();
            lines.push(format!("This tune {mine}, other tune {}{by}", theirs.text));
        }
        response.on_hover_text_at_pointer(lines.join("\n"));
    }
}
