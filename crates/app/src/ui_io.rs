//! The I/O screen: every input and output, where the tune assigns it, and
//! which pin that is on the ECU's connectors.

use ecuworkbench_core::ecu::{IoDirection, IoFunction, IoMap, IoPin, PinKind};
use eframe::egui::{
    self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2,
};

use crate::{
    model::{App, IoFilter, Mode},
    theme::{ACCENT_FILL, ACCENT_TEXT, CONTROL, LINE, MUTED, SOFT, STRIP, TEXT},
};

const INPUT: Color32 = Color32::from_rgb(91, 200, 245);
const OUTPUT: Color32 = Color32::from_rgb(255, 184, 77);
const FIXED: Color32 = Color32::from_rgb(110, 122, 136);
const WARN: Color32 = Color32::from_rgb(255, 207, 135);
const ROW: f32 = 24.0;

fn direction_colour(direction: IoDirection) -> Color32 {
    match direction {
        IoDirection::Input => INPUT,
        IoDirection::Output => OUTPUT,
        IoDirection::Unknown => MUTED,
    }
}

fn direction_word(direction: IoDirection) -> &'static str {
    match direction {
        IoDirection::Input => "IN",
        IoDirection::Output => "OUT",
        IoDirection::Unknown => "?",
    }
}

pub fn screen(app: &mut App, ui: &mut egui::Ui) {
    ui.heading("Inputs and outputs");
    let Some(map) = app.io_map() else {
        let text = if app.loaded.is_some() {
            "This ECU's plugin does not list inputs and outputs yet."
        } else {
            "Open a tune to see where its inputs and outputs are assigned."
        };
        ui.label(RichText::new(text).color(SOFT));
        if app.loaded.is_none() && ui.button("ECU setup").clicked() {
            app.mode = Mode::Setup;
        }
        return;
    };
    if map.functions.is_empty() {
        ui.label(RichText::new(&map.note).color(SOFT));
        return;
    }
    let assigned = map
        .functions
        .iter()
        .filter(|function| function.in_use)
        .count();
    ui.horizontal_wrapped(|ui| {
        for (filter, label) in [
            (IoFilter::All, "All"),
            (IoFilter::Inputs, "Inputs"),
            (IoFilter::Outputs, "Outputs"),
        ] {
            if ui
                .selectable_label(app.io_view.filter == filter, label)
                .clicked()
            {
                app.io_view.filter = filter;
            }
        }
        ui.add_space(8.0);
        ui.checkbox(&mut app.io_view.assigned_only, "Assigned only");
        ui.add_space(8.0);
        ui.add(
            egui::TextEdit::singleline(&mut app.io_view.query)
                .hint_text("Find a function, input, output or pin…")
                .desired_width(260.0),
        );
        ui.label(
            RichText::new(format!("{assigned} of {} assigned", map.functions.len())).color(MUTED),
        );
    });
    if !map.note.is_empty() {
        ui.label(RichText::new(&map.note).small().color(MUTED));
    }
    let shown = visible(app, &map);
    let connectors = if map.connectors.is_empty() {
        0.0
    } else {
        pins_height(&map) + 8.0
    };
    let body = (ui.available_height() - connectors - 8.0).max(160.0);
    let full = ui.available_width();
    let detail = 340.0f32.min(full * 0.4);
    let list = full - detail - 10.0;
    let down = egui::Layout::top_down(egui::Align::Min);
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(vec2(list, body), down, |ui| {
            ui.set_width(list);
            ui.set_height(body);
            table(app, ui, &map, &shown);
        });
        ui.allocate_ui_with_layout(vec2(detail, body), down, |ui| {
            ui.set_width(detail);
            ui.set_height(body);
            details(app, ui, &map);
        });
    });
    if !map.connectors.is_empty() {
        pins(app, ui, &map);
    }
}

/// Indices of the functions the filters let through, in tune order.
fn visible(app: &App, map: &IoMap) -> Vec<usize> {
    let query = app.io_view.query.trim().to_lowercase();
    map.functions
        .iter()
        .enumerate()
        .filter(|(_, function)| {
            let direction = match app.io_view.filter {
                IoFilter::All => true,
                IoFilter::Inputs => function.direction == IoDirection::Input,
                IoFilter::Outputs => function.direction == IoDirection::Output,
            };
            let pin = map.pin_of(function);
            let found = query.is_empty()
                || function.name.to_lowercase().contains(&query)
                || function.assigned.to_lowercase().contains(&query)
                || pin.is_some_and(|pin| {
                    pin.label().to_lowercase() == query || pin.code.to_lowercase().contains(&query)
                });
            direction && found && (function.in_use || !app.io_view.assigned_only)
        })
        .map(|(index, _)| index)
        .collect()
}

fn table(app: &mut App, ui: &mut egui::Ui, map: &IoMap, shown: &[usize]) {
    let width = ui.available_width();
    // Function, in/out, assigned to, code, pin.
    let columns = [0.0, 0.40, 0.48, 0.78, 0.92].map(|share| share * width);
    let (header, _) = ui.allocate_exact_size(vec2(width, ROW), Sense::hover());
    ui.painter().rect_filled(header, 4.0, CONTROL);
    for (offset, title) in
        columns
            .iter()
            .zip(["Function", "In / Out", "Assigned to", "ECU name", "Pin"])
    {
        ui.painter().text(
            pos2(header.left() + offset + 8.0, header.center().y),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(12.0),
            MUTED,
        );
    }
    egui::ScrollArea::vertical()
        .id_salt("io-list")
        .auto_shrink([false, false])
        .show_rows(ui, ROW, shown.len(), |ui, range| {
            for index in &shown[range] {
                let function = &map.functions[*index];
                let selected = app.io_view.selected.as_deref() == Some(function.id.as_str());
                let (rect, response) = ui.allocate_exact_size(vec2(width, ROW), Sense::click());
                let fill = if selected {
                    ACCENT_FILL
                } else if response.hovered() {
                    CONTROL
                } else {
                    Color32::TRANSPARENT
                };
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 3.0, fill);
                let cell = |offset: f32, until: f32, text: &str, colour: Color32| {
                    painter
                        .with_clip_rect(Rect::from_min_max(
                            pos2(rect.left() + offset, rect.top()),
                            pos2(rect.left() + until - 6.0, rect.bottom()),
                        ))
                        .text(
                            pos2(rect.left() + offset + 8.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            text,
                            FontId::proportional(13.0),
                            colour,
                        );
                };
                let pin = map.pin_of(function);
                let name = if selected { ACCENT_TEXT } else { TEXT };
                cell(columns[0], columns[1], &function.name, name);
                cell(
                    columns[1],
                    columns[2],
                    direction_word(function.direction),
                    direction_colour(function.direction),
                );
                cell(
                    columns[2],
                    columns[3],
                    &function.assigned,
                    if app.io_drafts.contains_key(&function.id) {
                        ACCENT_TEXT
                    } else if function.in_use {
                        TEXT
                    } else {
                        MUTED
                    },
                );
                cell(
                    columns[3],
                    columns[4],
                    pin.map_or("", |pin| &pin.code),
                    SOFT,
                );
                cell(
                    columns[4],
                    width,
                    &pin.map(IoPin::label).unwrap_or_default(),
                    TEXT,
                );
                if response.clicked() {
                    app.io_view.selected = Some(function.id.clone());
                    app.io_view.pin = pin.map(IoPin::label);
                }
            }
        });
}

fn details(app: &mut App, ui: &mut egui::Ui, map: &IoMap) {
    egui::Frame::new()
        .fill(STRIP)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(ui.available_height());
            let function = app
                .io_view
                .selected
                .as_deref()
                .and_then(|id| map.functions.iter().find(|function| function.id == id));
            let pin = match function {
                Some(function) => map.pin_of(function),
                None => app
                    .io_view
                    .pin
                    .as_deref()
                    .and_then(|label| map.pins.iter().find(|pin| pin.label() == label)),
            };
            match (function, pin) {
                (None, None) => {
                    ui.label(
                        RichText::new("Click a function in the list, or a pin on a connector.")
                            .color(MUTED),
                    );
                }
                (Some(function), _) => function_details(app, ui, map, function, pin),
                (None, Some(pin)) => pin_details(app, ui, map, pin),
            }
        });
}

fn function_details(
    app: &mut App,
    ui: &mut egui::Ui,
    map: &IoMap,
    function: &IoFunction,
    pin: Option<&IoPin>,
) {
    ui.label(RichText::new("Selected").small().color(MUTED));
    ui.label(RichText::new(&function.name).size(17.0).strong());
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(direction_word(function.direction))
                .strong()
                .color(direction_colour(function.direction)),
        );
        ui.label(&function.assigned);
    });
    match pin {
        Some(pin) => {
            ui.label(format!("{}  on pin {}", pin.code, pin.label()));
        }
        None if function.in_use => {
            ui.label(
                RichText::new("Not a connector pin (inside the ECU, or over CAN).").color(MUTED),
            );
        }
        None => {}
    }
    // Anything else on the same input or output. Shared inputs are normal;
    // a shared output is worth a second look.
    let sharing: Vec<&IoFunction> = map
        .functions
        .iter()
        .filter(|other| {
            other.in_use && other.id != function.id && other.assigned == function.assigned
        })
        .collect();
    if function.in_use && !sharing.is_empty() {
        let names: Vec<&str> = sharing.iter().map(|other| other.name.as_str()).collect();
        let colour = if function.direction == IoDirection::Output {
            WARN
        } else {
            MUTED
        };
        ui.label(
            RichText::new(format!("Shared with {}", names.join(", ")))
                .small()
                .color(colour),
        );
    }
    if app.io_drafts.contains_key(&function.id) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Changed, not saved yet.")
                    .small()
                    .color(ACCENT_TEXT),
            );
            if ui.small_button("Put back").clicked() {
                app.io_drafts.remove(&function.id);
            }
        });
    }
    if !function.editable {
        ui.add_space(8.0);
        ui.label(RichText::new("Fixed by the ECU. There is nothing to choose.").color(MUTED));
        return;
    }
    if app.io_view.choices_for.as_deref() != Some(function.id.as_str()) {
        app.io_view.choices = app.io_choices(&function.id);
        app.io_view.choices_for = Some(function.id.clone());
    }
    let choices = app.io_view.choices.clone();
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("ASSIGN TO").small().strong().color(MUTED));
        ui.checkbox(&mut app.io_view.pins_only, "Pins only")
            .on_hover_text("Hide inputs that arrive over CAN or from inside the ECU");
    });
    let mut chosen = None;
    egui::ScrollArea::vertical()
        .id_salt("io-choices")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut kind = None;
            for choice in &choices {
                let unassign = choice.kind.is_empty();
                if app.io_view.pins_only && choice.pin.is_none() && !unassign {
                    continue;
                }
                if !unassign && kind != Some(&choice.kind) {
                    kind = Some(&choice.kind);
                    ui.add_space(4.0);
                    ui.label(RichText::new(&choice.kind).small().color(MUTED));
                }
                let users: Vec<&str> = map
                    .functions
                    .iter()
                    .filter(|other| {
                        other.in_use && other.id != function.id && other.assigned == choice.name
                    })
                    .map(|other| other.name.as_str())
                    .collect();
                let current = function.assigned == choice.name;
                let width = ui.available_width();
                let (rect, response) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
                let fill = if current {
                    ACCENT_FILL
                } else if response.hovered() {
                    CONTROL
                } else {
                    Color32::TRANSPARENT
                };
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 3.0, fill);
                painter.text(
                    pos2(rect.left() + 8.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    &choice.name,
                    FontId::proportional(13.0),
                    if current { ACCENT_TEXT } else { TEXT },
                );
                let note = match (current, users.len()) {
                    (true, _) => "Assigned here".to_owned(),
                    (false, 0) if unassign => String::new(),
                    (false, 0) => "Free".to_owned(),
                    (false, _) => "In use".to_owned(),
                };
                painter.text(
                    pos2(rect.right() - 44.0, rect.center().y),
                    Align2::RIGHT_CENTER,
                    note,
                    FontId::proportional(11.5),
                    if users.is_empty() || current {
                        MUTED
                    } else {
                        WARN
                    },
                );
                painter.text(
                    pos2(rect.right() - 6.0, rect.center().y),
                    Align2::RIGHT_CENTER,
                    choice.pin.as_deref().unwrap_or(""),
                    FontId::proportional(12.5),
                    SOFT,
                );
                let tip = if users.is_empty() {
                    choice.name.clone()
                } else {
                    format!("{}\nUsed by {}", choice.name, users.join(", "))
                };
                if response.on_hover_text(tip).clicked() && !current {
                    chosen = Some((choice.name.clone(), users.join(", ")));
                }
            }
        });
    if let Some((name, users)) = chosen {
        app.set_io(&function.id, &name);
        app.io_view.pin = map
            .pins
            .iter()
            .find(|pin| pin.name == name)
            .map(IoPin::label);
        app.error.clear();
        app.message = if users.is_empty() {
            format!(
                "{} moved to {name}. Save as a new file to keep it.",
                function.name
            )
        } else {
            format!(
                "{} moved to {name}, which {users} also uses. Use Put back if that was not intended.",
                function.name
            )
        };
    }
}

fn pin_details(app: &mut App, ui: &mut egui::Ui, map: &IoMap, pin: &IoPin) {
    ui.label(RichText::new("Pin").small().color(MUTED));
    ui.label(RichText::new(pin.label()).size(17.0).strong());
    ui.label(format!("{}  ({})", pin.name, pin.code));
    ui.add_space(6.0);
    let users: Vec<&IoFunction> = map.users(pin).collect();
    match (pin.kind, users.is_empty()) {
        (PinKind::Fixed, _) => {
            ui.label(RichText::new("Fixed by the ECU. It cannot be assigned.").color(MUTED));
        }
        (_, true) => {
            ui.label(RichText::new("Free. Nothing is assigned to it.").color(MUTED));
        }
        (_, false) => {
            ui.label(RichText::new("Used by").small().color(MUTED));
            for function in users {
                if ui.link(&function.name).clicked() {
                    app.io_view.selected = Some(function.id.clone());
                }
            }
        }
    }
}

/// Height of the connector drawing: its tallest connector plus labels.
fn pins_height(map: &IoMap) -> f32 {
    let rows = map
        .connectors
        .iter()
        .map(|(_, rows)| rows.len())
        .max()
        .unwrap_or(0);
    (rows as f32 * 30.0 + 50.0).max(170.0)
}

/// The connectors, looking at the ECU. Click a pin to see what is on it.
fn pins(app: &mut App, ui: &mut egui::Ui, map: &IoMap) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), pins_height(map)), Sense::hover());
    ui.painter().rect_filled(rect, 6.0, STRIP);
    ui.painter()
        .rect_stroke(rect, 6.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
    let (size, gap) = (24.0, 6.0);
    let legend = 190.0;
    let slot = (rect.width() - legend) / map.connectors.len() as f32;
    for (place, (name, rows)) in map.connectors.iter().enumerate() {
        let widest = rows.iter().copied().max().unwrap_or(1) as f32;
        let (body_w, body_h) = (
            widest * (size + gap) + gap + 16.0,
            rows.len() as f32 * (size + gap) + gap + 8.0,
        );
        let centre = pos2(
            rect.left() + slot * (place as f32 + 0.5),
            rect.top() + 12.0 + body_h / 2.0,
        );
        let body = Rect::from_center_size(centre, vec2(body_w, body_h));
        ui.painter()
            .rect_filled(body, 12.0, Color32::from_rgb(9, 12, 16));
        ui.painter()
            .rect_stroke(body, 12.0, Stroke::new(2.0, LINE), StrokeKind::Inside);
        ui.painter().text(
            pos2(centre.x, body.bottom() + 12.0),
            Align2::CENTER_CENTER,
            format!("Connector {name}"),
            FontId::proportional(12.5),
            TEXT,
        );
        let mut on_connector = map.pins.iter().filter(|pin| pin.connector == *name);
        for (line, count) in rows.iter().enumerate() {
            let row_w = f32::from(*count) * (size + gap) - gap;
            for position in 0..*count {
                let Some(pin) = on_connector.next() else {
                    break;
                };
                let at = pos2(
                    centre.x - row_w / 2.0 + f32::from(position) * (size + gap) + size / 2.0,
                    body.top() + 4.0 + gap + line as f32 * (size + gap) + size / 2.0,
                );
                let label = pin.label();
                let area = Rect::from_center_size(at, vec2(size, size));
                let response =
                    ui.interact(area, ui.scope_id().with(("pin", &label)), Sense::click());
                let used = map.users(pin).next().is_some();
                let fixed = pin.kind == PinKind::Fixed;
                let colour = match pin.kind {
                    PinKind::Input => INPUT,
                    PinKind::Output => OUTPUT,
                    PinKind::Fixed => FIXED,
                };
                let painter = ui.painter();
                if app.io_view.pin.as_deref() == Some(label.as_str()) {
                    painter.circle_filled(at, size / 2.0 + 3.0, Color32::WHITE);
                }
                if used || fixed {
                    painter.circle_filled(at, size / 2.0, colour);
                } else {
                    painter.circle_filled(at, size / 2.0, Color32::from_rgb(9, 12, 16));
                    painter.circle_stroke(at, size / 2.0 - 1.0, Stroke::new(2.0, colour));
                }
                painter.text(
                    at,
                    Align2::CENTER_CENTER,
                    &pin.position,
                    FontId::proportional(11.0),
                    if used || fixed {
                        Color32::from_rgb(10, 14, 18)
                    } else {
                        SOFT
                    },
                );
                let users: Vec<&str> = map
                    .users(pin)
                    .map(|function| function.name.as_str())
                    .collect();
                let tip = if users.is_empty() {
                    format!("{label}  {}", pin.name)
                } else {
                    format!("{label}  {}\n{}", pin.name, users.join("\n"))
                };
                if response.on_hover_text(tip).clicked() {
                    app.io_view.pin = Some(label.clone());
                    app.io_view.selected = map.users(pin).next().map(|user| user.id.clone());
                }
            }
        }
    }
    // Legend.
    let left = rect.right() - legend + 6.0;
    for (line, (colour, filled, text)) in [
        (INPUT, true, "Input in use"),
        (OUTPUT, true, "Output in use"),
        (INPUT, false, "Free input"),
        (OUTPUT, false, "Free output"),
        (FIXED, true, "Power, ground, comms"),
    ]
    .into_iter()
    .enumerate()
    {
        let at = pos2(left + 8.0, rect.top() + 24.0 + line as f32 * 22.0);
        if filled {
            ui.painter().circle_filled(at, 6.0, colour);
        } else {
            ui.painter()
                .circle_stroke(at, 5.0, Stroke::new(2.0, colour));
        }
        ui.painter().text(
            at + vec2(14.0, 0.0),
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(12.0),
            SOFT,
        );
    }
    ui.painter().text(
        pos2(left, rect.bottom() - 14.0),
        Align2::LEFT_CENTER,
        "Looking at the ECU",
        FontId::proportional(11.5),
        MUTED,
    );
}
