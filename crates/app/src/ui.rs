//! The screens. Everything shown comes from `model::App`, which in turn only
//! knows the shared ECU plugin interface.

use ecuworkbench_core::ecu::{AxisRole, EditPolicy, Site, Table, TableSummary};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Rect, RichText, Sense, Stroke, StrokeKind, vec2,
};

use crate::{
    model::{App, Mode},
    theme::{
        self, ACCENT, ACCENT_FILL, ACCENT_TEXT, CHROME, CONTROL, ERROR, GOOD, INK, LINE, MUTED,
        SOFT, STRIP, TEXT,
    },
};

const ROW: f32 = 24.0;
const HEADING_WIDTH: f32 = 62.0;
const MIN_COLUMN: f32 = 35.0;

/// The band across the top of every screen but Live, which shows its
/// alarms in its own place. Nothing is tripped unless connected.
fn alarm_band(app: &App, ui: &mut egui::Ui) {
    if app.mode != Mode::Live && !app.live.tripped().is_empty() {
        egui::Panel::top("alarms")
            .frame(egui::Frame::new())
            .show(ui, |ui| crate::ui_live::alarm_banner(app, ui));
    } else {
        // A panel takes one of the window's widget numbers. Take it when
        // the band is not shown as well, so that nothing after it is
        // renumbered when an alarm trips or clears: see `alarm_banner`.
        ui.skip_ahead_auto_ids(1);
    }
}

pub fn render(app: &mut App, ui: &mut egui::Ui) {
    history_keys(app, ui);
    live_keys(app, ui);
    if app.live.status() == crate::live::Status::Connected {
        // Alarms and the connection state show on every screen.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));
    }
    alarm_band(app, ui);
    egui::Panel::top("bar")
        .frame(theme::bar(CHROME))
        .show(ui, |ui| top_bar(app, ui));
    egui::Panel::top("status")
        .frame(theme::bar(STRIP))
        .show(ui, |ui| status_line(app, ui));
    egui::Panel::bottom("footer")
        .frame(theme::bar(CHROME))
        .show(ui, |ui| footer(app, ui));
    egui::Panel::left("rail")
        .exact_size(104.0)
        .frame(theme::side())
        .show(ui, |ui| rail(app, ui));
    if app.mode == Mode::Tune && app.loaded.is_some() {
        egui::Panel::left("tree")
            .default_size(250.0)
            .min_size(200.0)
            .max_size(420.0)
            .frame(theme::side())
            .show(ui, |ui| tree(app, ui));
    }
    if app.mode == Mode::Logs && app.log.is_some() {
        egui::Panel::left("channels")
            .default_size(250.0)
            .min_size(200.0)
            .max_size(420.0)
            .frame(theme::side())
            .show(ui, |ui| crate::ui_logs::channels(app, ui));
    }
    egui::CentralPanel::default().show(ui, |ui| match app.mode {
        Mode::Tune if app.loaded.is_some() => tune(app, ui),
        Mode::Tune | Mode::Setup => setup(app, ui),
        Mode::Logs => crate::ui_logs::screen(app, ui),
        Mode::Review => crate::ui_review::screen(app, ui),
        Mode::Io => crate::ui_io::screen(app, ui),
        Mode::Limits => crate::ui_limits::screen(app, ui),
        Mode::Compare => crate::ui_compare::screen(app, ui),
        Mode::Live => crate::ui_live::screen(app, ui),
    });
    app.track_history();
}

/// The spacebar drops a marker into a running recording, from any screen,
/// unless a text box or a cell being typed has the keyboard.
fn live_keys(app: &mut App, ui: &mut egui::Ui) {
    if app.editing.is_some()
        || app.scale.is_some()
        || ui.memory(|memory| memory.focused().is_some())
        || !app.live.is_recording()
    {
        return;
    }
    if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Space)) {
        let note = app.live.marker_note.clone();
        app.live.mark(&note);
    }
}

/// Ctrl+Z takes back the last edit; Ctrl+Y or Ctrl+Shift+Z puts it back.
/// Left alone while a text box has the keyboard, which has its own undo.
fn history_keys(app: &mut App, ui: &mut egui::Ui) {
    if app.scale.is_some() || ui.memory(|memory| memory.focused().is_some()) {
        return;
    }
    use egui::{Key, Modifiers};
    let (redo, undo) = ui.input_mut(|input| {
        let redo = input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
            || input.consume_key(Modifiers::COMMAND, Key::Y);
        (redo, !redo && input.consume_key(Modifiers::COMMAND, Key::Z))
    });
    if redo {
        app.redo();
    } else if undo {
        app.undo();
    }
}

pub(crate) fn pick(title: &str, extensions: &[&str]) -> Option<std::path::PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if !extensions.is_empty() {
        dialog = dialog.add_filter("Supported files", extensions);
    }
    dialog.add_filter("All files", &["*"]).pick_file()
}

fn top_bar(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("unitune").size(17.0).strong().color(TEXT));
        ui.add_space(12.0);
        if ui.button("Open tune…").clicked()
            && let Some(path) = pick("Open a tune", &[])
        {
            app.open_tune(path, Vec::new());
        }
        if ui.button("Open log…").clicked() {
            crate::ui_logs::open_dialog(app);
        }
        if ui.button("ECU setup").clicked() {
            app.mode = Mode::Setup;
        }
        if ui
            .add_enabled(
                app.loaded.is_some() || app.log.is_some(),
                egui::Button::new("Session report…"),
            )
            .on_hover_text(
                "Saves one page to keep: what is changed in the tune, the log's health check and pulls, what the review said, and which warnings are on. It is a file on this computer and is sent nowhere.",
            )
            .clicked()
            && let Some(path) = rfd::FileDialog::new()
                .set_title("Save the session report")
                .add_filter("Web page", &["html"])
                .set_file_name(format!("unitune report {}.html", crate::watch::timestamp()))
                .save_file()
        {
            app.save_report(&path);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let staged = app.staged_count();
            let export = app.export_format();
            let can_save = app
                .loaded
                .as_ref()
                .is_some_and(|loaded| loaded.capabilities.export.is_available())
                && export.is_some();
            let save = egui::Button::new(RichText::new("Save as new file…").color(INK).strong())
                .fill(ACCENT);
            if ui.add_enabled(can_save, save).clicked() {
                save_dialog(app);
            }
            // Always there, so nothing beside it moves when a change is staged.
            let note = ui.add_enabled(
                staged > 0 && can_save,
                egui::TextEdit::singleline(&mut app.save_note)
                    .id_salt("save-note-now")
                    .hint_text("note for this save")
                    .desired_width(180.0),
            )
            .on_hover_text(
                "A line of your own about these changes. It is kept with the saved version, shown under Saved versions on the Compare screen, and goes in the session report.",
            )
            .on_disabled_hover_text("A note goes with a save. Change something first.");
            // Where the box is, for the tests that click in it.
            ui.ctx().data_mut(|data| {
                data.insert_temp(egui::Id::unique("save-note-place"), note.rect.center())
            });
            if ui
                .add_enabled(staged > 0, egui::Button::new("Revert all"))
                .clicked()
            {
                app.revert_all();
            }
            if ui
                .add_enabled(app.can_redo(), egui::Button::new("Redo"))
                .on_hover_text("Ctrl+Y")
                .clicked()
            {
                app.redo();
            }
            if ui
                .add_enabled(app.can_undo(), egui::Button::new("Undo"))
                .on_hover_text("Ctrl+Z")
                .clicked()
            {
                app.undo();
            }
        });
    });
}

/// Ask where to save the tune with its staged changes, then write it.
pub(crate) fn save_dialog(app: &mut App) {
    if let Some((_, label, extension)) = app.export_format()
        && let Some(path) = rfd::FileDialog::new()
            .set_title("Save as a new file")
            .add_filter(label, &[extension])
            .save_file()
    {
        app.export_to(&path);
    }
}

fn chip(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(3)
        .inner_margin(egui::Margin::symmetric(7, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().color(color));
        });
}

fn status_line(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        if app.live.status() == crate::live::Status::Connected {
            chip(ui, "LIVE", GOOD);
        } else {
            chip(ui, "OFFLINE", SOFT);
        }
        match &app.loaded {
            Some(loaded) => {
                ui.label(RichText::new(&loaded.identity.brand).strong().color(TEXT));
                ui.label(RichText::new(&loaded.identity.profile).color(MUTED));
                ui.label(RichText::new("Tune file").color(MUTED));
                ui.label(RichText::new(&loaded.tune_name).color(TEXT));
                if let Some(read) = app.from_ecu() {
                    ui.label(RichText::new("with the values read from the ECU").color(ACCENT_TEXT))
                        .on_hover_text(read);
                }
            }
            None => {
                ui.label(RichText::new("No tune loaded").color(MUTED));
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let staged = app.staged_count();
            let text = match staged {
                0 => "No unsaved changes".to_owned(),
                1 => "1 unsaved change".to_owned(),
                count => format!("{count} unsaved changes"),
            };
            ui.label(RichText::new(text).color(if staged == 0 { MUTED } else { ACCENT_TEXT }));
        });
    });
}

fn footer(app: &mut App, ui: &mut egui::Ui) {
    // The connection is said first, from the right, so a long note has
    // what room is left and wraps onto another line instead of running
    // under it.
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if app.live.status() == crate::live::Status::Connected {
            ui.label(RichText::new("Connected to the ECU.").color(GOOD));
        } else {
            ui.label(RichText::new("No ECU connection. Files only.").color(MUTED));
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            if !app.error.is_empty() {
                ui.add(egui::Label::new(RichText::new(&app.error).color(ERROR)).wrap());
            } else if let (Some(site), Some(table)) = (app.cell, &app.table) {
                let count = app.selected_sites().len();
                if count > 1 {
                    ui.label(RichText::new(format!("{count} cells selected")).color(ACCENT_TEXT));
                }
                ui.label(RichText::new("Active cell").color(MUTED));
                ui.label(
                    RichText::new(describe(table, site, &app.value(site).unwrap_or_default()))
                        .color(TEXT),
                );
                if app.staged(site).is_some()
                    && let Some(cell) = table.cell(site)
                {
                    ui.label(RichText::new(format!("was {}", cell.text)).color(ACCENT_TEXT));
                }
            } else if !app.message.is_empty() {
                ui.add(egui::Label::new(RichText::new(&app.message).color(GOOD)).wrap());
            }
        });
    });
}

fn axis_label(table: &Table, role: AxisRole, index: u64) -> Option<String> {
    let axis = table.axes.iter().find(|axis| axis.role == role)?;
    axis.labels.get(usize::try_from(index).ok()?).cloned()
}

fn describe(table: &Table, site: Site, value: &str) -> String {
    let value = format!("{value} {}", table.summary.unit);
    format!("{}  ·  {}", crate::model::place(table, site), value.trim())
}

/// A flat clickable row with painted text, so alignment and clipping do not
/// depend on a widget's own layout.
fn row(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    text: &str,
    font: FontId,
    color: Color32,
    fill: Color32,
    centred: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let fill = if response.hovered() && fill == Color32::TRANSPARENT {
        CONTROL
    } else {
        fill
    };
    ui.painter().rect_filled(rect, 4.0, fill);
    let painter = ui.painter_at(rect.shrink2(vec2(6.0, 0.0)));
    if centred {
        painter.text(rect.center(), Align2::CENTER_CENTER, text, font, color);
    } else {
        painter.text(
            rect.left_center() + vec2(8.0, 0.0),
            Align2::LEFT_CENTER,
            text,
            font,
            color,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn rail(app: &mut App, ui: &mut egui::Ui) {
    for (mode, label) in [
        (Mode::Tune, "TUNE"),
        (Mode::Logs, "LOGS"),
        (Mode::Review, "REVIEW"),
        (Mode::Io, "I/O"),
        (Mode::Limits, "LIMITS"),
        (Mode::Compare, "COMPARE"),
        (Mode::Live, "LIVE"),
        (Mode::Setup, "ECU SETUP"),
    ] {
        let current = app.mode == mode;
        let size = vec2(ui.available_width(), 52.0);
        let color = if current { ACCENT_TEXT } else { SOFT };
        let fill = if current {
            ACCENT_FILL
        } else {
            Color32::TRANSPARENT
        };
        if row(
            ui,
            size,
            label,
            FontId::proportional(12.0),
            color,
            fill,
            true,
        )
        .clicked()
        {
            // What went wrong on one screen is not left showing on the next.
            if app.mode != mode {
                app.error.clear();
            }
            app.mode = mode;
        }
    }
}

/// A five-point star, filled or outlined, drawn rather than taken from a font.
fn star(ui: &mut egui::Ui, filled: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(22.0, 26.0), Sense::click());
    let centre = rect.center();
    let points: Vec<egui::Pos2> = (0..10)
        .map(|index| {
            let radius = if index % 2 == 0 { 7.0 } else { 3.0 };
            let angle = std::f32::consts::PI * (index as f32 / 5.0 - 0.5);
            centre + vec2(angle.cos(), angle.sin()) * radius
        })
        .collect();
    let color = if filled { ACCENT_TEXT } else { MUTED };
    if filled {
        for index in 0..10 {
            ui.painter().add(egui::Shape::convex_polygon(
                vec![centre, points[index], points[(index + 1) % 10]],
                color,
                Stroke::NONE,
            ));
        }
    } else {
        ui.painter()
            .add(egui::Shape::closed_line(points, Stroke::new(1.2, color)));
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn section(ui: &mut egui::Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(text).size(12.0).strong().color(MUTED));
}

fn tree_row(app: &mut App, ui: &mut egui::Ui, table: &TableSummary, label: &str) {
    let current = app.selected.as_ref() == Some(&table.id);
    let color = match (current, table.edit.is_editable()) {
        (true, _) => ACCENT_TEXT,
        (false, true) => TEXT,
        (false, false) => MUTED,
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.add_space(12.0);
        let width = (ui.available_width() - 26.0).max(60.0);
        let fill = if current {
            ACCENT_FILL
        } else {
            Color32::TRANSPARENT
        };
        let font = FontId::proportional(13.5);
        let response = row(ui, vec2(width, 26.0), label, font, color, fill, false);
        let response = match &table.edit {
            EditPolicy::ReadOnly { reason } => {
                response.on_hover_text(format!("{label}\nView only. {reason}"))
            }
            EditPolicy::Editable => response.on_hover_text(label),
        };
        if response.clicked() {
            app.select_table(table.id.clone());
        }
        let starred = app.favourites.contains(table.id.as_str());
        let hint = if starred {
            "Remove from Favourites"
        } else {
            "Add to Favourites"
        };
        if star(ui, starred).on_hover_text(hint).clicked() {
            app.toggle_favourite(&table.id);
        }
    });
}

fn tree(app: &mut App, ui: &mut egui::Ui) {
    ui.add(
        egui::TextEdit::singleline(&mut app.query)
            .hint_text("Find…")
            .desired_width(f32::INFINITY),
    );
    let has_settings = app
        .loaded
        .as_ref()
        .is_some_and(|loaded| loaded.tables.iter().any(|table| table.single));
    if has_settings {
        ui.checkbox(&mut app.show_settings, "Show single settings")
            .on_hover_text("Limits, modes and other single values, listed beside the tables.");
    }
    let tables: Vec<TableSummary> = app.visible_tables().into_iter().cloned().collect();
    let searching = !app.query.trim().is_empty();
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            section(ui, "FAVOURITES");
            let favourites: Vec<_> = tables
                .iter()
                .filter(|table| app.favourites.contains(table.id.as_str()))
                .cloned()
                .collect();
            if favourites.is_empty() {
                ui.label(
                    RichText::new("    Star a table to keep it here.")
                        .small()
                        .color(MUTED),
                );
            }
            for table in &favourites {
                let label = full_name(table);
                tree_row(app, ui, table, &label);
            }
            let mut groups: Vec<String> = Vec::new();
            for table in &tables {
                let group = table.group.first().cloned().unwrap_or_default();
                if !groups.contains(&group) {
                    groups.push(group);
                }
            }
            for group in groups {
                let open = searching || !app.collapsed.contains(&group);
                let heading = format!("{}  {}", if open { "-" } else { "+" }, group.to_uppercase());
                ui.add_space(2.0);
                let size = vec2(ui.available_width(), 24.0);
                let font = FontId::proportional(12.0);
                if row(ui, size, &heading, font, MUTED, Color32::TRANSPARENT, false).clicked()
                    && !searching
                    && !app.collapsed.remove(&group)
                {
                    app.collapsed.insert(group.clone());
                }
                if open {
                    for table in tables.iter().filter(|table| {
                        table.group.first().map(String::as_str).unwrap_or_default() == group
                    }) {
                        let label = table.group[1..]
                            .iter()
                            .chain(std::iter::once(&table.name))
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" ");
                        tree_row(app, ui, table, &label);
                    }
                }
            }
            if tables.is_empty() {
                ui.label(RichText::new("No tables match.").color(MUTED));
            }
        });
}

fn full_name(table: &TableSummary) -> String {
    table
        .group
        .iter()
        .chain(std::iter::once(&table.name))
        .cloned()
        .collect::<Vec<_>>()
        .join(" ")
}

fn setup(app: &mut App, ui: &mut egui::Ui) {
    ui.add_space(8.0);
    ui.heading("ECU and files");
    ui.label(RichText::new("Open a tune and the app picks the ECU from the file when it can, or choose the ECU here.").color(MUTED));
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        for adapter in app.adapters() {
            let current = app.adapter_id == Some(adapter.id);
            let text = RichText::new(format!("{}  {}", adapter.brand, adapter.profile))
                .color(if current { ACCENT_TEXT } else { TEXT });
            let button = egui::Button::new(text).fill(if current { ACCENT_FILL } else { CONTROL });
            if ui.add(button).clicked() {
                app.choose_adapter(adapter.id);
            }
        }
    });
    ui.add_space(10.0);
    let slots = app.slots();
    if slots.is_empty() {
        ui.label(RichText::new("Choose an ECU to see the files it needs.").color(MUTED));
    }
    for slot in &slots {
        egui::Frame::new()
            .fill(CHROME)
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(6)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width().min(760.0));
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(slot.label).small().color(MUTED));
                        let name = app
                            .input(slot.key)
                            .and_then(|path| path.file_name())
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "None chosen".into());
                        ui.label(RichText::new(name).color(TEXT));
                        ui.label(
                            RichText::new(format!(
                                "{}. {}",
                                if slot.required {
                                    "Required"
                                } else {
                                    "Optional"
                                },
                                slot.hint
                            ))
                            .small()
                            .color(MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = if app.input(slot.key).is_some() {
                            "Change…"
                        } else {
                            "Choose…"
                        };
                        if ui.button(label).clicked()
                            && let Some(path) = pick(slot.label, slot.extensions)
                        {
                            app.set_input(slot.key, path);
                        }
                    });
                });
            });
        ui.add_space(4.0);
    }
    if !slots.is_empty() {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let ready = slots
                .iter()
                .all(|slot| !slot.required || app.input(slot.key).is_some());
            let load =
                egui::Button::new(RichText::new("Load session").color(INK).strong()).fill(ACCENT);
            if ui.add_enabled(ready, load).clicked() {
                app.load();
            }
            ui.label(
                RichText::new("Files are read from disk only. Nothing is sent to the ECU.")
                    .color(MUTED),
            );
        });
    }
    if !app.error.is_empty() {
        ui.add_space(8.0);
        ui.label(RichText::new(&app.error).color(ERROR));
    }
}

fn tune(app: &mut App, ui: &mut egui::Ui) {
    let Some(summary) = app.summary().cloned() else {
        ui.label(RichText::new("Choose a table on the left.").color(MUTED));
        return;
    };
    ui.horizontal_wrapped(|ui| {
        ui.heading(full_name(&summary));
        if !summary.unit.is_empty() {
            ui.label(RichText::new(format!("[{}]", summary.unit)).color(MUTED));
        }
        match &summary.edit {
            EditPolicy::ReadOnly { reason } => {
                chip(ui, "View only", SOFT);
                ui.label(RichText::new(reason).small().color(MUTED));
                let missing = app.slots().iter().any(|slot| app.input(slot.key).is_none());
                if missing && ui.button("Add the missing file…").clicked() {
                    app.mode = Mode::Setup;
                }
            }
            EditPolicy::Editable => chip(ui, "Editable", SOFT),
        }
    });
    let help = app
        .table
        .as_ref()
        .and_then(|table| table.notes.iter().find(|(key, _)| key == "help"))
        .map(|(_, help)| help.clone());
    if let Some(help) = help {
        if ui
            .add(
                egui::Button::new("What this is for")
                    .small()
                    .selected(app.help_open),
            )
            .on_hover_text("What the ECU maker's own files say about this.")
            .clicked()
        {
            app.help_open = !app.help_open;
        }
        if app.help_open {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("what this is for")
                    .max_height(170.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(help);
                        ui.label(
                            RichText::new("The ECU maker's own words, from the tune's files.")
                                .small()
                                .color(MUTED),
                        );
                    });
            });
        }
    }
    if app.table.is_some() {
        ui.horizontal(|ui| {
            if ui
                .small_button("Export table…")
                .on_hover_text(
                    "Saves this table as a spreadsheet (CSV) file, laid out as on screen.",
                )
                .clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .set_title("Save the table as a spreadsheet file")
                    .add_filter("Spreadsheet (CSV)", &["csv"])
                    .set_file_name(format!("{}.csv", summary.name))
                    .save_file()
            {
                app.export_table_csv(&path);
            }
            if summary.edit.is_editable()
                && ui
                    .small_button("Import table…")
                    .on_hover_text(
                        "Stages the values from a spreadsheet (CSV) file saved from this table.",
                    )
                    .clicked()
                && let Some(path) = pick("Choose the spreadsheet file", &["csv"])
            {
                app.error.clear();
                match std::fs::read_to_string(&path) {
                    Ok(text) => match app.import_table_csv(&text) {
                        Ok(count) => app.message = format!("Staged {count} values from the file."),
                        Err(error) => app.error = error,
                    },
                    Err(error) => app.error = format!("Cannot read {}: {error}", path.display()),
                }
            }
            if !summary.single
                && app.axis_rooms().iter().any(Option::is_some)
                && ui
                    .add(egui::Button::new("Axis points…").small().selected(
                        app.axis_edit
                            .as_ref()
                            .is_some_and(|edit| Some(&edit.table) == app.selected.as_ref()),
                    ))
                    .on_hover_text(
                        "Move, add or take away the points along this table's axes. The values are worked out again for the new points, so the table keeps its shape.",
                    )
                    .clicked()
            {
                app.toggle_axis_edit();
            }
            // A single setting says its range beside the value instead.
            let range = app
                .table
                .as_ref()
                .filter(|_| !summary.single)
                .and_then(|table| table.notes.iter().find(|(key, _)| key == "range"))
                .map(|(_, range)| range.clone());
            if let Some(range) = range {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!("The ECU allows {range}."))
                        .small()
                        .color(MUTED),
                );
            }
        });
    }
    if !app.table_error.is_empty() {
        ui.add_space(8.0);
        ui.label(RichText::new(&app.table_error).color(ERROR));
        return;
    }
    let Some(table) = app.table.clone() else {
        return;
    };
    if summary.single {
        setting(app, ui, &table);
        ui.add_space(4.0);
        checks(app, ui);
        return;
    }
    let shape = table.shape();
    let numbers: Vec<f64> = table
        .cells
        .iter()
        .filter_map(|cell| cell.text.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .collect();
    let low = numbers.iter().copied().fold(f64::INFINITY, f64::min);
    let high = numbers.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let scaled = !numbers.is_empty();

    axis_points(app, ui, &table);
    replay_bar(app, ui, &table);
    ui.horizontal_wrapped(|ui| {
        for (view, label, hint) in crate::ui_surface::TableView::ALL {
            if ui
                .selectable_label(app.table_view == view, label)
                .on_hover_text(hint)
                .clicked()
            {
                app.table_view = view;
                app.editing = None;
            }
        }
        ui.add_space(10.0);
        if shape[2] > 1 {
            ui.label(RichText::new("Plane").color(MUTED));
            for plane in 0..shape[2] as u64 {
                let label =
                    axis_label(&table, AxisRole::Z, plane).unwrap_or_else(|| plane.to_string());
                if ui.selectable_label(app.plane == plane, label).clicked() {
                    app.plane = plane;
                    app.clear_selection();
                }
            }
            ui.add_space(10.0);
        }
        if ui
            .add_enabled(
                app.selection_has_staged(),
                egui::Button::new("Revert selected"),
            )
            .clicked()
        {
            app.revert_selected();
        }
        let count = app.selected_sites().len();
        let looking = app.table_view != crate::ui_surface::TableView::Table;
        let hint = match (count, app.editing.is_some()) {
            (0, _) if looking => "Click a point to select it.".to_owned(),
            (_, _) if looking => {
                "Page Up and Page Down raise and lower the selection. Arrows move it.".to_owned()
            }
            (0, _) => "Click a cell, or drag across several. Then type a value.".to_owned(),
            (_, true) => "Enter to set, Esc to cancel.".to_owned(),
            (1, false) => "Type a value and press Enter.".to_owned(),
            (count, false) => {
                format!("{count} cells selected. Type a value and press Enter to set them all.")
            }
        };
        ui.label(RichText::new(hint).small().color(MUTED));
        if scaled {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(trim_number(high)).small().color(SOFT));
                let (rect, _) = ui.allocate_exact_size(vec2(200.0, 12.0), Sense::hover());
                for step in 0..50 {
                    let x = rect.left() + rect.width() * step as f32 / 50.0;
                    let piece = Rect::from_min_size(
                        egui::pos2(x, rect.top()),
                        vec2(rect.width() / 50.0 + 0.5, rect.height()),
                    );
                    ui.painter()
                        .rect_filled(piece, 0.0, theme::heat(step as f32 / 49.0));
                }
                ui.label(RichText::new(trim_number(low)).small().color(SOFT));
            });
        }
    });
    ui.add_space(4.0);

    // Room for the bar under the table, and for a question it asks in
    // red before anything is written to the ECU.
    let asking = if app.keep_asked.is_some() {
        80.0
    } else if app.send_asked {
        30.0
    } else {
        0.0
    };
    let details = if app.details_open { 150.0 } else { 40.0 } + asking;
    let height = (ui.available_height() - details).max(120.0);
    use crate::ui_surface::TableView;
    match app.table_view {
        TableView::Table => {
            egui::ScrollArea::both()
                .id_salt("table")
                .max_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| grid(app, ui, &table, low, high));
        }
        TableView::Graph => crate::ui_surface::graph(app, ui, &table, height),
        TableView::Surface => crate::ui_surface::surface(app, ui, &table, height),
    }
    ui.add_space(4.0);
    checks(app, ui);
}

/// The axis points panel: the points across and down as text to change,
/// and a button that saves the tune with them as a new file.
fn axis_points(app: &mut App, ui: &mut egui::Ui, table: &Table) {
    if app
        .axis_edit
        .as_ref()
        .is_none_or(|edit| Some(&edit.table) != app.selected.as_ref())
    {
        return;
    }
    let mut save = false;
    let mut close = false;
    let checked = app.reshape();
    egui::Frame::new()
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.label(
                RichText::new("Type the points you want along each axis, with spaces between: move one, add one, or take one out. The table's values are worked out again for the new points, so its shape stays the same, and beyond the old points they hold the edge value.")
                    .small()
                    .color(MUTED),
            );
            let Some(edit) = app.axis_edit.as_mut() else {
                return;
            };
            for (index, role, way) in [(0, AxisRole::X, "Across"), (1, AxisRole::Y, "Down")] {
                let (Some(room), Some(axis)) = (
                    &edit.rooms[index],
                    table.axes.iter().find(|axis| axis.role == role),
                ) else {
                    continue;
                };
                let count = crate::rework::points(&edit.points[index]).map_or(0, |points| points.len());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(if room.fewest == room.capacity {
                            format!(
                                "{way}: {} [{}], {count} of its {} points (this table's size is fixed)",
                                axis.name, axis.unit, room.capacity
                            )
                        } else {
                            format!(
                                "{way}: {} [{}], {count} of up to {} points",
                                axis.name, axis.unit, room.capacity
                            )
                        })
                        .color(TEXT),
                    );
                });
                ui.add(
                    egui::TextEdit::singleline(&mut edit.points[index])
                        .id_salt(("axis-points", index))
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace),
                );
            }
            ui.horizontal_wrapped(|ui| {
                save = ui
                    .add_enabled(checked.is_ok(), egui::Button::new("Save as a new tune file…"))
                    .on_hover_text(
                        "Writes a new tune file with these points and the re-worked values, and opens it. Changes staged in other tables go into it too. The file you opened is not changed.",
                    )
                    .clicked();
                if ui.button("Close").clicked() {
                    close = true;
                }
                match &checked {
                    Ok(reshape) => {
                        ui.label(
                            RichText::new(format!(
                                "The table will have {} values. Check it in the ECU's own software before it goes in a car: unitune has not been proven on this.",
                                reshape.body.len()
                            ))
                            .small()
                            .color(crate::theme::ACCENT),
                        );
                    }
                    Err(problem) => {
                        ui.label(RichText::new(problem).small().color(MUTED));
                    }
                }
            });
        });
    ui.add_space(4.0);
    if close {
        app.axis_edit = None;
    }
    if save
        && let Some((_, label, extension)) = app.export_format()
        && let Some(path) = rfd::FileDialog::new()
            .set_title("Save the tune with the new axis points")
            .add_filter(label, &[extension])
            .save_file()
    {
        app.save_reshaped(&path);
    }
}

/// Play the open log back on the table. The mark on the table is where the
/// engine was at the log's cursor, so the Logs screen's cursor moves it
/// too. Shown when a log is open, no ECU is connected, and the log has a
/// channel for at least one of the table's axes.
fn replay_bar(app: &mut App, ui: &mut egui::Ui, table: &Table) {
    if app.replay_channels(table).iter().all(Option::is_none) {
        return;
    }
    let more = app.advance_replay();
    let Some(log) = app.log.as_mut() else {
        return;
    };
    ui.horizontal(|ui| {
        ui.checkbox(
            &mut app.replay.shown,
            RichText::new("Replay").strong().color(TEXT),
        )
        .on_hover_text(format!(
            "Plays {} back on this table: the mark is where the engine was at the log's cursor, with a tail behind it. Moving the cursor on the Logs screen moves it too. Untick to take the mark off the table.",
            log.name
        ));
        let playing = app.replay.playing;
        if ui.button(if playing { "Pause" } else { "Play" }).clicked() {
            // At the end, or before a cursor is placed, start from the
            // start of what the Logs screen is showing.
            if !playing && log.cursor.is_none_or(|cursor| cursor >= log.duration) {
                log.cursor = Some(log.view.0);
            }
            app.replay.toggle();
        }
        let mut seconds = log.cursor.unwrap_or(log.view.0);
        ui.spacing_mut().slider_width = (ui.available_width() - 440.0).clamp(120.0, 900.0);
        if ui
            .add(egui::Slider::new(&mut seconds, 0.0..=log.duration.max(0.1)).show_value(false))
            .changed()
        {
            log.cursor = Some(seconds);
        }
        ui.label(
            RichText::new(format!(
                "{} of {}",
                crate::logs::clock(seconds, true),
                crate::logs::clock(log.duration, false)
            ))
            .monospace()
            .color(TEXT),
        );
        ui.label(RichText::new("Speed").color(MUTED));
        for (speed, label) in [(0.25, "\u{bc}"), (1.0, "1"), (4.0, "4"), (16.0, "16")] {
            ui.selectable_value(&mut app.replay.speed, speed, label);
        }
    });
    if more {
        ui.ctx().request_repaint();
    }
}

/// One value on its own: a number to type, or a choice from a list.
fn setting(app: &mut App, ui: &mut egui::Ui, table: &Table) {
    const SITE: Site = [0; 3];
    if app.cell != Some(SITE) {
        app.select_cell(SITE);
    }
    let Some(original) = table.cell(SITE).map(|cell| cell.text.clone()) else {
        return;
    };
    let value = app.value(SITE).unwrap_or_else(|| original.clone());
    let staged = app.staged(SITE).is_some();
    let editable = table.summary.edit.is_editable();
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        let shown = match &app.editing {
            Some(typed) => format!("{typed}|"),
            None => value.clone(),
        };
        let colour = if app.editing.is_some() || staged {
            ACCENT_TEXT
        } else {
            TEXT
        };
        ui.label(RichText::new(shown).size(30.0).strong().color(colour));
        if !table.summary.unit.is_empty() {
            ui.label(RichText::new(&table.summary.unit).size(16.0).color(MUTED));
        }
        if staged {
            ui.add_space(12.0);
            ui.label(RichText::new(format!("was {original}")).color(SOFT));
            if ui.button("Put back").clicked() {
                app.revert_selected();
            }
        }
    });
    if let Some((_, range)) = table.notes.iter().find(|(key, _)| key == "range") {
        ui.label(
            RichText::new(format!("The ECU allows {range}."))
                .small()
                .color(MUTED),
        );
    }
    if !editable {
        return;
    }
    ui.add_space(8.0);
    if app.choices.is_empty() {
        let hint = if app.editing.is_some() {
            "Enter to set, Esc to cancel."
        } else {
            "Type a new value and press Enter."
        };
        ui.label(RichText::new(hint).small().color(MUTED));
        keyboard(app, ui, &[0]);
        return;
    }
    ui.label(RichText::new("CHOICES").small().strong().color(MUTED));
    let choices = app.choices.clone();
    egui::ScrollArea::vertical()
        .id_salt("choices")
        .max_height((ui.available_height() - 60.0).max(120.0))
        .show(ui, |ui| {
            for choice in &choices {
                let mut text = RichText::new(choice);
                if *choice == original && *choice != value {
                    text = text.color(SOFT);
                }
                if ui.selectable_label(*choice == value, text).clicked() && *choice != value {
                    app.stage_text(choice);
                }
            }
        });
}

fn trim_number(value: f64) -> String {
    let text = format!("{value:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() || text == "-" {
        "0".into()
    } else {
        text.to_owned()
    }
}

/// Stored row indices in display order: highest load at the top when the
/// stored labels are ascending numbers, as tuning tables are usually read.
pub(crate) fn row_order(table: &Table, rows: usize) -> Vec<u64> {
    let ascending = table
        .axes
        .iter()
        .find(|axis| axis.role == AxisRole::Y)
        .map(|axis| {
            let values: Vec<f64> = axis
                .labels
                .iter()
                .filter_map(|label| label.trim().parse().ok())
                .collect();
            values.len() == axis.labels.len() && values.windows(2).all(|pair| pair[0] < pair[1])
        })
        .unwrap_or(false);
    let order = 0..rows as u64;
    if ascending {
        order.rev().collect()
    } else {
        order.collect()
    }
}

fn grid(app: &mut App, ui: &mut egui::Ui, table: &Table, low: f64, high: f64) {
    let shape = table.shape();
    let (columns, rows) = (shape[0], shape[1]);
    let x_axis = table.axes.iter().find(|axis| axis.role == AxisRole::X);
    let y_axis = table.axes.iter().find(|axis| axis.role == AxisRole::Y);
    let title = |axis: Option<&ecuworkbench_core::ecu::Axis>| {
        axis.map(|axis| {
            if axis.unit.is_empty() {
                axis.name.clone()
            } else {
                format!("{} [{}]", axis.name, axis.unit)
            }
        })
        .unwrap_or_default()
    };
    // Where the engine is: live while connected, else where the open log's
    // cursor is.
    let placed = app.table_point(table);
    let live = placed.as_ref().map(|placed| placed.point.clone());
    let replayed = placed.as_ref().is_some_and(|placed| placed.replay);
    ui.horizontal(|ui| {
        // Only the sides the table has: a single row has nothing down it.
        let sides: Vec<String> = [(x_axis, columns, "across"), (y_axis, rows, "down")]
            .into_iter()
            .filter(|(axis, count, _)| axis.is_some() && *count > 1)
            .map(|(axis, _, way)| format!("{}   {way}", title(axis)))
            .collect();
        ui.label(RichText::new(sides.join("     ")).small().color(MUTED));
        if let Some(point) = &live {
            let part = |axis: Option<&ecuworkbench_core::ecu::Axis>, value: Option<(f32, f64)>| {
                Some(format!(
                    "{} {}",
                    crate::ui_live::shown(value?.0),
                    axis.map(|axis| axis.unit.as_str()).unwrap_or_default()
                ))
            };
            let parts: Vec<String> = [part(x_axis, point.x), part(y_axis, point.y)]
                .into_iter()
                .flatten()
                .collect();
            let source = if replayed { "From the log" } else { "Live" };
            ui.label(
                RichText::new(format!("{source}:  {}", parts.join("   ·   ")))
                    .small()
                    .strong()
                    .color(GOOD),
            );
            ui.checkbox(&mut app.live.follow, "Follow")
                .on_hover_text("Keeps the cell the engine is in on screen.");
            if !replayed {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(66));
            }
        }
    });
    // Wide enough for the longest value, so raw values never run together.
    let longest = table
        .cells
        .iter()
        .map(|cell| cell.text.chars().count())
        .chain(
            x_axis
                .iter()
                .flat_map(|axis| axis.labels.iter().map(|label| label.chars().count())),
        )
        .max()
        .unwrap_or(0);
    let column = ((ui.available_width() - HEADING_WIDTH - 4.0) / columns as f32)
        .max(MIN_COLUMN)
        .max(longest as f32 * 7.4 + 12.0);
    let size = vec2(
        HEADING_WIDTH + column * columns as f32,
        ROW * (rows as f32 + 1.0),
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    let font = FontId::proportional(12.5);
    let order = row_order(table, rows);
    // Headings drop a shared trailing ".0" so wide tables fit; values are untouched.
    let headings = |axis: Option<&ecuworkbench_core::ecu::Axis>| -> Vec<String> {
        let labels = axis.map(|axis| axis.labels.clone()).unwrap_or_default();
        if !labels.is_empty() && labels.iter().all(|label| label.ends_with(".0")) {
            labels
                .iter()
                .map(|label| label[..label.len() - 2].to_owned())
                .collect()
        } else {
            labels
        }
    };
    let (x_labels, y_labels) = (headings(x_axis), headings(y_axis));
    let cell_rect = |column_index: usize, line: usize| {
        Rect::from_min_size(
            egui::pos2(
                rect.left() + HEADING_WIDTH + column * column_index as f32,
                rect.top() + ROW * (line as f32 + 1.0),
            ),
            vec2(column - 1.0, ROW - 1.0),
        )
    };
    for index in 0..columns {
        let heading = Rect::from_min_size(
            egui::pos2(
                rect.left() + HEADING_WIDTH + column * index as f32,
                rect.top(),
            ),
            vec2(column - 1.0, ROW - 1.0),
        );
        painter.rect_filled(heading, 0.0, CONTROL);
        let label = x_labels.get(index).cloned().unwrap_or_default();
        painter.text(
            heading.right_center() - vec2(5.0, 0.0),
            Align2::RIGHT_CENTER,
            label,
            font.clone(),
            TEXT,
        );
    }
    for (line, stored) in order.iter().enumerate() {
        let heading = Rect::from_min_size(
            egui::pos2(rect.left(), rect.top() + ROW * (line as f32 + 1.0)),
            vec2(HEADING_WIDTH - 1.0, ROW - 1.0),
        );
        painter.rect_filled(heading, 0.0, CONTROL);
        let label = y_labels.get(*stored as usize).cloned().unwrap_or_default();
        painter.text(
            heading.right_center() - vec2(5.0, 0.0),
            Align2::RIGHT_CENTER,
            label,
            font.clone(),
            TEXT,
        );
        for index in 0..columns {
            let site = [index as u64, *stored, app.plane];
            let Some(cell) = table.cell(site) else {
                continue;
            };
            let staged = app.staged(site);
            let text = staged.unwrap_or(&cell.text);
            let fill = match text.trim().parse::<f64>() {
                Ok(value) if value.is_finite() && high > low => {
                    theme::heat(((value - low) / (high - low)) as f32)
                }
                Ok(_) => theme::heat(0.5),
                Err(_) => CONTROL,
            };
            let area = cell_rect(index, line);
            painter.rect_filled(area, 0.0, fill);
            let ink = if fill == CONTROL { TEXT } else { INK };
            painter.text(
                area.right_center() - vec2(5.0, 0.0),
                Align2::RIGHT_CENTER,
                text,
                font.clone(),
                ink,
            );
            if staged.is_some() {
                let dot = area.left_top() + vec2(6.0, 6.0);
                painter.circle_filled(dot, 4.0, Color32::WHITE);
                painter.circle_filled(dot, 2.6, INK);
            }
            let active = app.cell == Some(site);
            if app.is_selected(site) && !active {
                painter.rect_stroke(area, 0.0, Stroke::new(1.5, INK), StrokeKind::Inside);
            }
            if active {
                if let Some(typed) = &app.editing {
                    // The entry box grows to the left so long values stay readable.
                    let mut entry = area;
                    entry.set_left(area.right() - area.width().max(72.0));
                    painter.rect_filled(entry, 0.0, Color32::WHITE);
                    painter.rect_stroke(entry, 0.0, Stroke::new(2.0, INK), StrokeKind::Inside);
                    painter.text(
                        area.right_center() - vec2(5.0, 0.0),
                        Align2::RIGHT_CENTER,
                        format!("{typed}|"),
                        font.clone(),
                        INK,
                    );
                }
                painter.rect_stroke(area, 0.0, Stroke::new(2.0, INK), StrokeKind::Inside);
                painter.rect_stroke(
                    area.shrink(2.0),
                    0.0,
                    Stroke::new(1.5, Color32::WHITE),
                    StrokeKind::Inside,
                );
            }
        }
    }
    // One outline around the whole selected rectangle.
    if let (Some(active), Some((x, y))) = (app.cell, app.selection())
        && active[2] == app.plane
    {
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
    // Where the engine is right now, while connected: lines through the
    // live values, a ring where they cross, and the nearest cell outlined.
    if let Some(point) = &live {
        let line_of = |stored: f64| -> Option<f32> {
            let at = |index: f64| order.iter().position(|line| *line == index as u64);
            let (low, high) = (at(stored.floor())?, at(stored.ceil())?);
            Some(low as f32 + (stored - stored.floor()) as f32 * (high as f32 - low as f32))
        };
        let x = point
            .x
            .map(|(_, place)| rect.left() + HEADING_WIDTH + column * (place as f32 + 0.5));
        let y = point
            .y
            .and_then(|(_, place)| line_of(place))
            .map(|line| rect.top() + ROW * (line + 1.5));
        let body = Rect::from_min_max(
            egui::pos2(rect.left() + HEADING_WIDTH, rect.top() + ROW),
            rect.max,
        );
        // The tail: where it has been in the last few seconds, fading out.
        let spot = |place_x: f64, place_y: f64| -> Option<egui::Pos2> {
            Some(egui::pos2(
                rect.left() + HEADING_WIDTH + column * (place_x as f32 + 0.5),
                rect.top() + ROW * (line_of(place_y)? + 1.5),
            ))
        };
        let tail: Vec<(f64, egui::Pos2)> = placed
            .iter()
            .flat_map(|placed| &placed.trail)
            .filter_map(|(ago, place_x, place_y)| Some((*ago, spot(*place_x, *place_y)?)))
            .collect();
        for pair in tail.windows(2) {
            let age = (pair[1].0 / crate::live::TAIL_SECONDS).clamp(0.0, 1.0) as f32;
            let strength = 1.0 - age;
            let segment = [pair[0].1, pair[1].1];
            painter.line_segment(
                segment,
                Stroke::new(5.0, Color32::from_black_alpha((150.0 * strength) as u8)),
            );
            painter.line_segment(
                segment,
                Stroke::new(2.5, Color32::from_white_alpha((235.0 * strength) as u8)),
            );
        }
        // Marks on the headings, so no line crosses the numbers.
        let mark = Stroke::new(4.0, GOOD);
        if let Some(x) = x {
            let edge = body.top() - 1.0;
            painter.hline((x - column / 2.0)..=(x + column / 2.0), edge, mark);
        }
        if let Some(y) = y {
            let edge = body.left() - 1.0;
            painter.vline(edge, (y - ROW / 2.0)..=(y + ROW / 2.0), mark);
        }
        let nearest_column = point.x.map(|(_, place)| place.round() as usize);
        let nearest_line = point
            .y
            .and_then(|(_, place)| order.iter().position(|line| *line == place.round() as u64));
        if let (Some(index), Some(line)) = (
            nearest_column.or((columns == 1).then_some(0)),
            nearest_line.or((rows == 1).then_some(0)),
        ) {
            let area = cell_rect(index, line);
            painter.rect_stroke(
                area.expand(1.0),
                0.0,
                Stroke::new(4.0, INK),
                StrokeKind::Outside,
            );
            painter.rect_stroke(
                area.expand(1.0),
                0.0,
                Stroke::new(2.0, Color32::WHITE),
                StrokeKind::Outside,
            );
            // A log's cursor is followed when it moves, not held on to.
            let moving = !replayed || {
                let cursor = app.log.as_ref().and_then(|log| log.cursor);
                app.replay.moved(cursor)
            };
            if app.live.follow && moving {
                ui.scroll_to_rect(area.expand2(vec2(column, ROW)), None);
            }
        }
        if let (Some(x), Some(y)) = (x, y) {
            painter.circle_filled(egui::pos2(x, y), 5.5, INK);
            painter.circle_filled(egui::pos2(x, y), 4.0, Color32::WHITE);
        }
    }

    // Where the first cell is and how big cells are, for input tests.
    ui.data_mut(|data| {
        data.insert_temp(
            egui::Id::unique("grid-geometry"),
            [rect.left() + HEADING_WIDTH, rect.top() + ROW, column, ROW],
        )
    });
    // Pointer: click selects, drag selects a rectangle, Shift+click extends.
    let plane = app.plane;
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
        // Typing belongs to the table once a cell is picked.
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
    // Right-click: act on the selection, or on the cell under the pointer
    // when it is outside the selection.
    if response.secondary_clicked()
        && let Some(site) = pointer.and_then(|position| site_at(position, false))
        && !app.is_selected(site)
    {
        app.select_cell(site);
    }
    response.context_menu(|ui| adjust_menu(app, ui, &order));
    scale_box(app, ui);
    keyboard(app, ui, &order);
}

/// The selection as tab-separated rows, in the order shown on screen.
fn copy_selection(app: &App, order: &[u64]) -> Option<String> {
    let (xs, ys) = app.selection()?;
    let plane = app.cell?[2];
    let rows: Vec<String> = order
        .iter()
        .filter(|row| (ys[0]..=ys[1]).contains(row))
        .map(|row| {
            (xs[0]..=xs[1])
                .map(|column| app.value([column, *row, plane]).unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect();
    Some(rows.join("\n"))
}

/// Paste tab-separated rows starting at the top-left selected cell as shown.
/// A single pasted value fills the whole selection.
fn paste(app: &mut App, order: &[u64], text: &str) {
    let rows: Vec<Vec<&str>> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.split('\t').map(str::trim).collect())
        .collect();
    let (Some((xs, ys)), Some(active)) = (app.selection(), app.cell) else {
        return;
    };
    if let [row] = rows.as_slice()
        && let [value] = row.as_slice()
    {
        app.stage_text(value);
        return;
    }
    let Some(top) = order.iter().position(|row| (ys[0]..=ys[1]).contains(row)) else {
        return;
    };
    let mut values = Vec::new();
    for (down, row) in rows.iter().enumerate() {
        let Some(y) = order.get(top + down) else {
            app.error = "The pasted block is taller than the table from here.".into();
            return;
        };
        for (across, value) in row.iter().enumerate() {
            values.push(([xs[0] + across as u64, *y, active[2]], (*value).to_owned()));
        }
    }
    let last = values.last().map(|(site, _)| *site);
    if app.stage_values(values)
        && let Some(last) = last
    {
        app.select_cell([xs[0], order[top], active[2]]);
        app.extend_to(last);
    }
}

pub(crate) fn adjust_menu(app: &mut App, ui: &mut egui::Ui, order: &[u64]) {
    use crate::model::{Adjust, Pace};
    ui.set_min_width(250.0);
    let item = |ui: &mut egui::Ui, label: &str, keys: &str| {
        let clicked = ui
            .add(egui::Button::new(label).shortcut_text(keys))
            .clicked();
        if clicked {
            ui.close();
        }
        clicked
    };
    if item(ui, "Scale / Offset…", "=") {
        app.scale = Some(("1".into(), "0".into()));
    }
    ui.separator();
    for (label, keys, up, pace) in [
        ("Increment Value", "Page Up", true, Pace::Normal),
        ("Increment Value Slow", "Shift+Page Up", true, Pace::Slow),
        ("Increment Value Fast", "Ctrl+Page Up", true, Pace::Fast),
        ("Decrement Value", "Page Down", false, Pace::Normal),
        ("Decrement Value Slow", "Shift+Page Down", false, Pace::Slow),
        ("Decrement Value Fast", "Ctrl+Page Down", false, Pace::Fast),
    ] {
        if item(ui, label, keys) {
            app.adjust(Adjust::Step { up, pace });
        }
    }
    ui.separator();
    if item(ui, "Interpolate", "I") {
        app.adjust(Adjust::Interpolate);
    }
    if item(ui, "Interpolate Horizontally", "H") {
        app.adjust(Adjust::InterpolateAcross);
    }
    if item(ui, "Interpolate Vertically", "Ctrl+H") {
        app.adjust(Adjust::InterpolateDown);
    }
    if item(ui, "Smooth", "S") {
        app.adjust(Adjust::Smooth);
    }
    ui.separator();
    if item(ui, "Copy Data", "Ctrl+C")
        && let Some(text) = copy_selection(app, order)
    {
        ui.ctx().copy_text(text);
    }
    if item(ui, "Revert to Original", "Delete") {
        app.revert_selected();
    }
}

/// The Scale / Offset box: new value = value x multiply + add.
pub(crate) fn scale_box(app: &mut App, ui: &mut egui::Ui) {
    let Some((mut multiply, mut add)) = app.scale.clone() else {
        return;
    };
    let (mut apply, mut cancel) = (false, false);
    egui::Window::new("Scale / Offset")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ui.ctx(), |ui| {
            ui.label(
                RichText::new(format!(
                    "{} selected. New value = value x multiply + add.",
                    cells(app.selected_sites().len())
                ))
                .color(SOFT),
            );
            egui::Grid::new("scale-fields").show(ui, |ui| {
                ui.label("Multiply by");
                let first = ui.add(egui::TextEdit::singleline(&mut multiply).desired_width(90.0));
                if ui.memory(|memory| memory.focused().is_none()) {
                    first.request_focus();
                }
                ui.end_row();
                ui.label("Then add");
                ui.add(egui::TextEdit::singleline(&mut add).desired_width(90.0));
                ui.end_row();
            });
            ui.horizontal(|ui| {
                apply = ui.button("Apply").clicked()
                    || ui.input(|input| input.key_pressed(egui::Key::Enter));
                cancel = ui.button("Cancel").clicked()
                    || ui.input(|input| input.key_pressed(egui::Key::Escape));
            });
        });
    app.scale = Some((multiply.clone(), add.clone()));
    if cancel {
        app.scale = None;
    } else if apply {
        match (multiply.trim().parse::<f64>(), add.trim().parse::<f64>()) {
            (Ok(multiply), Ok(add)) => {
                app.scale = None;
                app.adjust(crate::model::Adjust::Scale { multiply, add });
            }
            _ => app.error = "Multiply and add both need to be numbers.".into(),
        }
    }
    if app.scale.is_none() {
        ui.memory_mut(|memory| {
            if let Some(focused) = memory.focused() {
                memory.surrender_focus(focused);
            }
        });
    }
}

fn cells(count: usize) -> String {
    if count == 1 {
        "1 cell".to_owned()
    } else {
        format!("{count} cells")
    }
}

/// Typing and keys for the table, used only while no text box has focus.
pub(crate) fn keyboard(app: &mut App, ui: &mut egui::Ui, order: &[u64]) {
    use crate::model::{Adjust, Pace};
    let highest_first = order.first() > order.last();
    let Some(active) = app.cell else {
        return;
    };
    if app.scale.is_some() || ui.memory(|memory| memory.focused().is_some()) {
        return;
    }
    let events = ui.input(|input| input.events.clone());
    for event in events {
        match event {
            egui::Event::Copy => {
                if let Some(text) = copy_selection(app, order) {
                    ui.ctx().copy_text(text);
                }
            }
            egui::Event::Paste(text) => paste(app, order, &text),
            egui::Event::Text(text) => {
                for character in text.chars() {
                    // Letters are hotkeys unless a number is already being typed.
                    let exponent = "eE".contains(character) && app.editing.is_some();
                    if character.is_ascii_digit() || ".-+".contains(character) || exponent {
                        app.editing.get_or_insert_with(String::new).push(character);
                    }
                }
            }
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                let up = if highest_first { 1 } else { -1 };
                match (key, app.editing.is_some()) {
                    (egui::Key::Enter, true) => {
                        let typed = app.editing.take().unwrap_or_default();
                        app.stage_text(&typed);
                        if !app.error.is_empty() {
                            app.editing = Some(typed);
                        }
                    }
                    (egui::Key::Escape, true) => app.editing = None,
                    (egui::Key::Backspace, true) => {
                        if let Some(typed) = &mut app.editing {
                            typed.pop();
                        }
                    }
                    (egui::Key::F2, false) => app.editing = app.value(active),
                    (egui::Key::PageUp | egui::Key::PageDown, false) => {
                        let pace = if modifiers.shift {
                            Pace::Slow
                        } else if modifiers.command {
                            Pace::Fast
                        } else {
                            Pace::Normal
                        };
                        app.adjust(Adjust::Step {
                            up: key == egui::Key::PageUp,
                            pace,
                        });
                    }
                    (egui::Key::Equals, false) => app.scale = Some(("1".into(), "0".into())),
                    (egui::Key::I, false) => app.adjust(Adjust::Interpolate),
                    (egui::Key::H, false) if modifiers.command => {
                        app.adjust(Adjust::InterpolateDown);
                    }
                    (egui::Key::H, false) => app.adjust(Adjust::InterpolateAcross),
                    (egui::Key::S, false) => app.adjust(Adjust::Smooth),
                    (egui::Key::Delete, false) => app.revert_selected(),
                    (egui::Key::Escape, false) => app.select_cell(active),
                    (egui::Key::ArrowLeft, false) => app.move_by(-1, 0, modifiers.shift),
                    (egui::Key::ArrowRight, false) => app.move_by(1, 0, modifiers.shift),
                    (egui::Key::ArrowUp, false) => app.move_by(0, up, modifiers.shift),
                    (egui::Key::ArrowDown, false) => app.move_by(0, -up, modifiers.shift),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// Writing the staged values of the table on screen to the running ECU,
/// asked for twice, and putting back what the last send changed.
fn send_to_the_ecu(app: &mut App, ui: &mut egui::Ui) {
    app.take_fetched();
    let busy = app.live.is_fetching();
    if busy {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
        ui.label(RichText::new("Talking to the ECU…").color(SOFT));
        return;
    }
    if app.send_asked || app.keep_asked.is_some() {
        return;
    }
    if app.can_send() && ui.button("Send to the ECU…").clicked() {
        app.send_asked = true;
    }
    if app.can_keep()
        && ui
            .button("Save in the ECU…")
            .on_hover_text("Has the ECU keep what it holds now, values sent from here included, so they are still there after the ignition has been off. It asks once more first.")
            .clicked()
    {
        app.keep_ask();
    }
    if app.can_look()
        && ui
            .button("Read from the ECU")
            .on_hover_text("Reads this table from the connected ECU and shows what it holds now. An ECU that has been switched off, or disconnected from, holds what it has saved, not what was sent to it.")
            .clicked()
    {
        app.live_look();
    }
    if app.put_back.is_some()
        && ui
            .button("Put the ECU back as it was")
            .on_hover_text("Writes back the fuel table values the ECU held before the last send.")
            .clicked()
    {
        app.live_put_back();
    }
}

fn checks(app: &mut App, ui: &mut egui::Ui) {
    egui::Frame::new()
        .fill(CHROME)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let staged = app.staged_count();
            let export = app.export_format().map(|(_, label, _)| label);
            ui.horizontal(|ui| {
                let arrow = if app.details_open { "-" } else { "+" };
                let toggle = egui::Button::new(
                    RichText::new(format!("{arrow}  Checks and evidence"))
                        .strong()
                        .color(TEXT),
                )
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::NONE);
                if ui.add(toggle).clicked() {
                    app.details_open = !app.details_open;
                }
                ui.label(
                    RichText::new(match staged {
                        0 => "No staged changes".to_owned(),
                        1 => "1 staged change".to_owned(),
                        count => format!("{count} staged changes"),
                    })
                    .color(SOFT),
                );
                if let Some(label) = export {
                    ui.label(RichText::new(format!("Exports as {label}")).color(SOFT));
                }
                send_to_the_ecu(app, ui);
            });
            if app.send_asked {
                // Asked for twice, on a line of its own so it is all read.
                let count = app
                    .summary()
                    .and_then(|table| app.drafts.get(&table.id).map(|draft| draft.len()))
                    .unwrap_or(0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Write {} into the running ECU at {}? Each is checked before and after. Nothing is saved in the ECU.",
                            match count {
                                1 => "this value".to_owned(),
                                count => format!("these {count} values"),
                            },
                            app.live.address.trim()
                        ))
                        .color(ERROR),
                    );
                    if ui.button("Send now").clicked() {
                        app.live_send();
                    }
                    if ui.button("Not now").clicked() {
                        app.send_asked = false;
                    }
                });
            }
            if let Some(keep) = app.keep_asked.clone() {
                let staged = match app.staged_count() {
                    0 => String::new(),
                    _ => " Staged values not yet sent are not part of it: only what the ECU holds now is saved.".to_owned(),
                };
                let whose = match (&keep.file, keep.serial) {
                    (Some(_), Some(serial)) => format!(" The ECU is handed back its own file, read from it first; if it will not give that, the one this archive holds, saved for ECU number {serial}."),
                    (Some(_), None) => " The ECU is handed back its own file, read from it first; if it will not give that, the one this archive holds.".to_owned(),
                    (None, _) => " The ECU is handed back its own file, read from it first.".to_owned(),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Save in the ECU at {}? This writes its permanent memory: what the ECU holds now, values sent from here included, stays through the ignition going off.{whose}{staged} Have M1 Tune and a saved archive to hand as the way back, and try it first with the engine stopped.",
                            app.live.address.trim()
                        ))
                        .color(ERROR),
                    );
                    if ui.button("Save in the ECU now").clicked() {
                        app.live_keep();
                    }
                    if ui.button("Not now").clicked() {
                        app.keep_asked = None;
                    }
                });
            }
            if !app.details_open {
                return;
            }
            ui.separator();
            ui.columns(3, |columns| {
                columns[0].label(RichText::new("SOURCE FILES").small().strong().color(MUTED));
                for input in &app.inputs {
                    let name = input
                        .path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let text = RichText::new(format!("{}:  {name}", input.key)).color(TEXT);
                    columns[0].add(egui::Label::new(text).truncate());
                }
                if let Some(loaded) = &app.loaded {
                    let hash = &loaded.identity.source_sha256;
                    let text = format!("Tune fingerprint {}", &hash[..hash.len().min(12)]);
                    columns[0]
                        .add(egui::Label::new(RichText::new(text).small().color(MUTED)).truncate());
                }
                columns[1].label(
                    RichText::new("STAGED CHANGES")
                        .small()
                        .strong()
                        .color(MUTED),
                );
                let changes = app.changes();
                if changes.is_empty() {
                    columns[1].label(RichText::new("Nothing staged.").color(SOFT));
                }
                egui::ScrollArea::vertical()
                    .id_salt("changes")
                    .max_height(84.0)
                    .show(&mut columns[1], |ui| {
                        for (name, place, from, to) in &changes {
                            let text = format!("{name}  {place}:  {from} to {to}");
                            ui.add(egui::Label::new(RichText::new(text).color(TEXT)).truncate());
                        }
                    });
                columns[2].label(RichText::new("EXPORT").small().strong().color(MUTED));
                let note = match (&app.loaded, export) {
                    (Some(loaded), _) if !loaded.capabilities.export.is_available() => loaded
                        .capabilities
                        .export
                        .reason()
                        .unwrap_or_default()
                        .to_owned(),
                    (_, Some(label)) => format!(
                        "Save writes a new {label} file. Your original files are never changed."
                    ),
                    _ => "This ECU has no export.".to_owned(),
                };
                columns[2].label(RichText::new(note).color(SOFT));
            });
        });
}

#[cfg(test)]
mod band_tests {
    use super::*;

    #[test]
    fn the_band_across_the_top_takes_its_number_whether_it_shows_or_not() {
        let ctx = egui::Context::default();
        let mut app = App::new(None);
        app.mode = Mode::Tune;
        {
            let mut shared = app.live.shared.lock().unwrap();
            shared.status = crate::live::Status::Connected;
            shared.alarms = vec![crate::watch::Alarm {
                enabled: true,
                limit: crate::watch::Limit {
                    channel: "Exhaust Lambda".into(),
                    above: true,
                    value: 0.9,
                },
                only_when: None,
            }];
            shared.tripped = vec![None];
        }
        let next_after = |app: &App| {
            let mut next = None;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                alarm_band(app, ui);
                next = Some(ui.next_auto_id());
            });
            output.textures_delta.clear();
            next.expect("the frame ran")
        };
        let quiet = next_after(&app);
        app.live.shared.lock().unwrap().tripped = vec![Some(0.936)];
        assert_eq!(app.live.tripped().len(), 1, "the band shows now");
        assert_eq!(next_after(&app), quiet);
    }
}
