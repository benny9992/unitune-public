//! The Live screen: every channel the ECU sends, as it sends it.

use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, pos2, vec2};

use crate::{
    live::{Status, TREND_SECONDS},
    model::{App, Mode},
    theme::{ACCENT, ACCENT_TEXT, CHROME, CONTROL, ERROR, GOOD, INK, LINE, MUTED, SOFT, TEXT},
};

/// What a live channel reads, in words where its values have names (a
/// warning that is OK, Active or Disabled) and as a number otherwise.
pub fn reads(channel: &ecuworkbench_core::ecu::live::LiveChannel, value: f32) -> String {
    let whole = value.round();
    if value.is_finite() && (value - whole).abs() < 1e-3 {
        let named = channel
            .states
            .iter()
            .find(|(listed, _)| *listed == whole as i64);
        if let Some((_, name)) = named {
            return name.clone();
        }
    }
    shown(value)
}

const TILE: egui::Vec2 = vec2(232.0, 92.0);
const ROW: f32 = 24.0;

/// A live value in about four figures; a dash until one arrives.
pub fn shown(value: f32) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }
    let size = value.abs();
    if size >= 1000.0 {
        format!("{value:.0}")
    } else if size >= 100.0 {
        format!("{value:.1}")
    } else if size >= 10.0 {
        format!("{value:.2}")
    } else {
        format!("{value:.3}")
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

fn minutes(seconds: f64) -> String {
    let whole = seconds as u64;
    format!("{:02}:{:02}", whole / 60, whole % 60)
}

pub fn screen(app: &mut App, ui: &mut egui::Ui) {
    ui.heading("Live");
    if app.loaded.is_none() {
        ui.label(
            RichText::new("Open the tune for the car first. Its package says where each live channel lives in the ECU.")
                .color(SOFT),
        );
        if ui.button("ECU setup").clicked() {
            app.mode = Mode::Setup;
        }
        ui.add_space(10.0);
        no_tune_yet(app, ui);
        return;
    }
    let rates = app.live_rates();
    if rates.is_empty() {
        ui.label(
            RichText::new("Live data is not available for this tune yet. It needs the second file that goes with the tune: the package for a MoTeC M1, or the definition file for a rusEFI.")
                .color(SOFT),
        );
        let missing = app.slots().iter().any(|slot| app.input(slot.key).is_none());
        if missing && ui.button("Add the missing file…").clicked() {
            app.mode = Mode::Setup;
        }
        return;
    }
    let status = app.live.status();
    let busy = matches!(status, Status::Connecting | Status::Connected);
    if busy {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(66));
    }
    connection_bar(app, ui, &rates, &status, busy);
    match &status {
        Status::Idle => {
            ui.add_space(6.0);
            ui.label(
                RichText::new("Plug the laptop into the ECU's Ethernet lead, close M1 Tune (only one program can talk to the ECU at a time), press \"Find the ECU\" or type its address, and connect. A MoTeC M1's address starts fe80: and MoTeC's Discovery tool shows it too. Every channel the package lists is asked for, each at its own rate or the ceiling, whichever is slower.")
                    .color(SOFT),
            );
            ui.label(
                RichText::new("No car handy? The stand-in ECU runs on this computer and sends made-up engine data, so you can try the screen and a recording.")
                    .color(MUTED),
            );
            ui.add_space(6.0);
            watch_editors(app, ui);
        }
        Status::Connecting => {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Connecting and asking for the channels…").color(SOFT));
            });
        }
        Status::Ended(reason) => {
            ui.add_space(6.0);
            let ordinary = reason == "Disconnected.";
            ui.label(RichText::new(reason).color(if ordinary { SOFT } else { ERROR }));
            recording_line(app, ui, false);
            from_the_ecu(app, ui);
            notes(app, ui, !ordinary);
            watch_editors(app, ui);
        }
        Status::Connected => {
            app.live.sample_trends();
            alarm_banner(app, ui);
            if app.live.driving {
                driving(app, ui);
                return;
            }
            summary(app, ui);
            sensor_check(app, ui);
            recording_line(app, ui, true);
            if !app.error.is_empty() {
                ui.label(RichText::new(&app.error).color(ERROR));
            }
            from_the_ecu(app, ui);
            notes(app, ui, false);
            watch_editors(app, ui);
            ui.add_space(4.0);
            graphs_or_tiles(app, ui);
            ui.add_space(6.0);
            table(app, ui);
        }
    }
}

/// With no tune open: find the ECU and read the tune it holds, described
/// by a package kept in the packages folder.
fn no_tune_yet(app: &mut App, ui: &mut egui::Ui) {
    app.take_fetched();
    if app.loaded.is_some() {
        // What was read has just been opened.
        return;
    }
    let fetching = app.live.is_fetching();
    let searching = app.live.searching();
    if searching || fetching {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }
    ui.label(RichText::new("No tune for this car?").color(SOFT).strong());
    let folder = app
        .packages_folder()
        .map(|folder| folder.display().to_string())
        .unwrap_or_default();
    ui.label(
        RichText::new(format!(
            "unitune can read the tune the ECU holds. It asks the ECU which package it runs and uses the matching package archive from the packages folder to say what each value is. Nothing in the ECU is changed. Packages folder: {folder}"
        ))
        .color(MUTED),
    );
    ui.horizontal(|ui| {
        ui.label(RichText::new("ECU address").color(MUTED));
        ui.add(
            egui::TextEdit::singleline(&mut app.live.address)
                .hint_text("fe80::1234:56ff:fe78:9abc")
                .desired_width(230.0),
        );
        let label = if searching {
            "Looking…"
        } else {
            "Find the ECU"
        };
        if ui
            .add_enabled(!searching, egui::Button::new(label))
            .clicked()
        {
            app.live_find();
        }
        let ready = !app.live.address.trim().is_empty();
        let label = if fetching {
            "Reading…"
        } else {
            "Get the tune from the ECU"
        };
        if ui
            .add_enabled(ready && !fetching, egui::Button::new(label))
            .clicked()
        {
            app.live_fetch();
        }
    });
    found_line(app, ui);
    if !app.message.is_empty() {
        ui.label(RichText::new(&app.message).color(SOFT));
    }
    if !app.error.is_empty() {
        ui.label(RichText::new(&app.error).color(ERROR));
    }
    notes(app, ui, false);
}

fn connection_bar(app: &mut App, ui: &mut egui::Ui, rates: &[f64], status: &Status, busy: bool) {
    app.take_fetched();
    let fetching = app.live.is_fetching();
    let searching = app.live.searching();
    if searching || fetching {
        // The answer arrives from another thread; keep looking for it.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }
    ui.horizontal(|ui| {
        ui.add_enabled_ui(!busy, |ui| {
            ui.label(RichText::new("ECU address").color(MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut app.live.address)
                    .hint_text("fe80::1234:56ff:fe78:9abc")
                    .desired_width(230.0),
            );
            let label = if searching { "Looking…" } else { "Find the ECU" };
            if ui
                .add_enabled(!searching, egui::Button::new(label))
                .on_hover_text(
                    "Asks every network lead plugged into this computer whether an ECU is on it, and fills in its address. Takes a few seconds.",
                )
                .clicked()
            {
                app.live_find();
            }
            ui.label(RichText::new("Fastest rate").color(MUTED));
            egui::ComboBox::from_id_salt("live-rate")
                .selected_text(format!("{} Hz", app.live.rate))
                .width(80.0)
                .show_ui(ui, |ui| {
                    for rate in rates {
                        ui.selectable_value(&mut app.live.rate, *rate, format!("{rate} Hz"));
                    }
                });
        });
        if busy {
            if ui.button("Disconnect").clicked() {
                app.live.disconnect();
            }
            if *status == Status::Connected {
                let label = if app.live.driving {
                    "Channel list"
                } else {
                    "Driving view"
                };
                if ui
                    .button(label)
                    .on_hover_text("Big gauges of your pinned channels, readable at a glance.")
                    .clicked()
                {
                    app.live.driving = !app.live.driving;
                }
            }
        } else {
            let ready = !app.live.address.trim().is_empty();
            let connect = egui::Button::new(RichText::new("Connect").color(INK).strong()).fill(ACCENT);
            if ui.add_enabled(ready, connect).clicked() {
                app.live_connect(false);
            }
            if ui
                .button("Try with a stand-in ECU")
                .on_hover_text("Runs a pretend ECU on this computer that sends made-up data. Nothing is sent to a car.")
                .clicked()
            {
                app.live_connect(true);
            }
            if app.can_fetch() {
                let label = if fetching {
                    "Reading…"
                } else {
                    "Get the tune from the ECU"
                };
                if ui
                    .add_enabled(ready && !fetching, egui::Button::new(label))
                    .on_hover_text(
                        "Reads every value the ECU holds now and opens that as the tune. Nothing in the ECU is changed. What is read is kept as a new file beside the tune.",
                    )
                    .clicked()
                {
                    app.live_fetch();
                }
            }
        }
        if *status == Status::Connected {
            let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.5, GOOD);
            ui.label(RichText::new("Connected").color(GOOD));
        }
    });
    if !busy {
        found_line(app, ui);
    }
}

/// What a search for the ECU found, with a button each when several
/// answered.
fn found_line(app: &mut App, ui: &mut egui::Ui) {
    if !app.live.found_note.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&app.live.found_note).small().color(MUTED));
            // Several answered: one button each.
            let mut chosen = None;
            if app.live.found.len() > 1 {
                for (name, address) in &app.live.found {
                    if ui.small_button(name).on_hover_text(address).clicked() {
                        chosen = Some(address.clone());
                    }
                }
            }
            if let Some(address) = chosen {
                app.live.address = address;
            }
        });
    }
}

fn summary(app: &mut App, ui: &mut egui::Ui) {
    let shared = app.live.shared.lock().expect("live state");
    let quiet = shared
        .heard
        .map_or(f64::INFINITY, |heard| heard.elapsed().as_secs_f64());
    let waiting = shared.latest.iter().filter(|value| value.is_nan()).count();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "{} channels  ·  {} blocks received",
                shared.channels.len(),
                shared.blocks
            ))
            .color(SOFT),
        );
        if let Some(since) = shared.lost {
            ui.spinner();
            ui.label(
                RichText::new(format!(
                    "Lost the ECU {:.0} s ago. Trying to reconnect; a recording stays open.",
                    since.elapsed().as_secs_f64()
                ))
                .color(ERROR),
            );
        } else if quiet > 2.0 {
            let text = if quiet.is_finite() {
                format!("Nothing from the ECU for {quiet:.0} s. Is it still powered?")
            } else {
                "Connected, but no data has arrived yet.".to_owned()
            };
            ui.label(RichText::new(text).color(ERROR));
        } else if waiting > 0 && shared.blocks > 200 {
            ui.label(RichText::new(format!("{waiting} channels have sent nothing")).color(MUTED));
        }
    });
}

/// The key-on sensor check: a button, and its lines while it is open. It
/// reads the newest values each time it is drawn, so a fault that is
/// put right turns green as you watch.
fn sensor_check(app: &mut App, ui: &mut egui::Ui) {
    use crate::health::Level;
    ui.horizontal(|ui| {
        if ui
            .selectable_label(app.live.sensor_check, "Sensor check")
            .on_hover_text(
                "For the key on and the engine stopped: a closed throttle should read nought, manifold pressure the air outside, oil pressure nothing, and the temperatures the same as each other. Faults show here before the engine can hide them.",
            )
            .clicked()
        {
            app.live.sensor_check = !app.live.sensor_check;
        }
        if app.live.sensor_check {
            ui.label(
                RichText::new("Key on, engine stopped. Hover a line for how it was judged.")
                    .small()
                    .color(MUTED),
            );
        }
    });
    if !app.live.sensor_check {
        return;
    }
    let lines = {
        let shared = app.live.shared.lock().expect("live state");
        let channels: Vec<(String, String)> = shared
            .channels
            .iter()
            .map(|channel| (channel.name.clone(), channel.unit.clone()))
            .collect();
        crate::health::key_on(&channels, &shared.latest)
    };
    for line in &lines {
        let colour = match line.level {
            Level::Bad => ERROR,
            Level::Look => crate::theme::ACCENT,
            Level::Fine => crate::theme::GOOD,
        };
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(egui::vec2(12.0, 16.0), egui::Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.0, colour);
            let words = ui.label(RichText::new(&line.title).color(crate::theme::TEXT));
            if !line.detail.is_empty() {
                words.on_hover_text(&line.detail);
            }
        });
    }
    ui.add_space(4.0);
}

fn recording_line(app: &mut App, ui: &mut egui::Ui, connected: bool) {
    let recording = app
        .live
        .shared
        .lock()
        .expect("live state")
        .recording
        .clone();
    let running = recording
        .as_ref()
        .is_some_and(|recording| recording.running);
    ui.horizontal(|ui| {
        if connected && !running {
            let record = egui::Button::new(RichText::new("Record").color(Color32::WHITE).strong())
                .fill(Color32::from_rgb(170, 48, 44));
            if ui
                .add(record)
                .on_hover_text("Saves every channel to a new file until you stop. Open it later on the Logs or Review screen.")
                .clicked()
            {
                app.live_record();
            }
        }
        let Some(recording) = recording else {
            if connected {
                ui.label(RichText::new("Not recording.").color(MUTED));
            }
            return;
        };
        let name = recording
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if recording.running {
            if ui.button("Stop").clicked() {
                app.live.stop_recording();
            }
            marker_controls(app, ui);
            ui.label(
                RichText::new(format!(
                    "Recording  {}  ·  {}  ·  {name}",
                    minutes(recording.seconds),
                    megabytes(recording.bytes)
                ))
                .color(ACCENT_TEXT),
            );
        } else if recording.problem.is_empty() {
            ui.label(
                RichText::new(format!(
                    "Saved {name}  ({}, {} before compression)",
                    minutes(recording.seconds),
                    megabytes(recording.bytes)
                ))
                .color(GOOD),
            );
            if ui.button("Open in Logs").clicked() {
                app.start_log(&recording.path);
            }
            ui.label(
                RichText::new(recording.path.parent().map(|p| p.display().to_string()).unwrap_or_default())
                    .small()
                    .color(MUTED),
            );
        }
        if !recording.problem.is_empty() {
            ui.label(RichText::new(format!("Recording stopped: {}", recording.problem)).color(ERROR));
        }
    });
}

/// What the ECU has said in its own words: warnings its tune raises, in
/// full strength, and its own housekeeping, greyed. Nothing is drawn until
/// it says something.
fn from_the_ecu(app: &mut App, ui: &mut egui::Ui) {
    let said = app.live.shared.lock().expect("live state").said.clone();
    if said.is_empty() {
        return;
    }
    let plain = said.iter().filter(|line| line.for_tuner).count();
    ui.horizontal(|ui| {
        ui.label(RichText::new("From the ECU").strong());
        ui.label(
            RichText::new(match (plain, said.len() - plain) {
                (0, other) => format!("{other} of its own notes"),
                (plain, 0) => format!("{plain} for you"),
                (plain, other) => format!("{plain} for you, {other} of its own notes"),
            })
            .small()
            .color(MUTED),
        );
    });
    egui::Frame::new()
        .fill(CHROME)
        .inner_margin(8.0)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("live-said")
                .max_height(110.0)
                .auto_shrink([false, true])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &said {
                        let at = minutes(line.seconds);
                        if line.for_tuner {
                            ui.label(RichText::new(format!("{at}  {}", line.text)).color(ERROR));
                        } else {
                            ui.label(
                                RichText::new(format!("{at}  {}", line.text))
                                    .small()
                                    .color(MUTED),
                            );
                        }
                    }
                });
        });
}

/// The conversation with the ECU, for when a connection does not work.
fn notes(app: &mut App, ui: &mut egui::Ui, open: bool) {
    let lines = app.live.shared.lock().expect("live state").notes.clone();
    if lines.is_empty() {
        return;
    }
    if open {
        app.live.show_notes = true;
    }
    ui.horizontal(|ui| {
        let label = if app.live.show_notes {
            "-  Connection details"
        } else {
            "+  Connection details"
        };
        if ui.button(label).clicked() {
            app.live.show_notes = !app.live.show_notes;
        }
        if app.live.show_notes
            && ui
                .button("Copy")
                .on_hover_text("Copies these lines so you can paste them into a message.")
                .clicked()
        {
            ui.ctx().copy_text(lines.join("\n"));
        }
    });
    if app.live.show_notes {
        egui::Frame::new()
            .fill(CHROME)
            .inner_margin(8.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("live-notes")
                    .max_height(180.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for line in &lines {
                            ui.label(RichText::new(line).monospace().small().color(SOFT));
                        }
                    });
            });
    }
}

/// The pinned channels as tiles, and the way to their graphs. The graphs
/// themselves are on the Logs screen, where the time shown can be moved
/// and changed as for any log.
fn graphs_or_tiles(app: &mut App, ui: &mut egui::Ui) {
    if !app.live.pinned.is_empty() {
        ui.horizontal(|ui| {
            if ui
                .button("Graphs in Logs")
                .on_hover_text("Opens the Logs screen on the live data: the channels ticked here as graphs that grow as readings arrive. Scroll back, zoom, add channels and use the Logs tools as on any log.")
                .clicked()
            {
                app.logs_follow_live();
                app.mode = Mode::Logs;
            }
            ui.label(
                RichText::new("Click a channel in the list below to add or remove its tile.")
                    .small()
                    .color(MUTED),
            );
        });
    }
    pinned(app, ui);
}

fn pinned(app: &mut App, ui: &mut egui::Ui) {
    let tiles: Vec<(String, String, f32, String)> = {
        let shared = app.live.shared.lock().expect("live state");
        shared
            .channels
            .iter()
            .zip(&shared.latest)
            .filter(|(channel, _)| app.live.pinned.contains(&channel.name))
            .map(|(channel, value)| {
                (
                    channel.name.clone(),
                    channel.unit.clone(),
                    *value,
                    reads(channel, *value),
                )
            })
            .collect()
    };
    if tiles.is_empty() {
        ui.label(
            RichText::new("Click a channel below to keep it up here with a trend line.")
                .small()
                .color(MUTED),
        );
        return;
    }
    let now = app.live.clock();
    ui.horizontal_wrapped(|ui| {
        for (name, unit, _, text) in &tiles {
            let (rect, response) = ui.allocate_exact_size(TILE, Sense::click());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 4.0, CONTROL);
            painter.rect_stroke(rect, 4.0, Stroke::new(1.0, LINE), egui::StrokeKind::Inside);
            painter.text(
                rect.left_top() + vec2(10.0, 8.0),
                Align2::LEFT_TOP,
                name,
                FontId::proportional(12.0),
                MUTED,
            );
            painter.text(
                rect.left_top() + vec2(10.0, 26.0),
                Align2::LEFT_TOP,
                text.as_str(),
                FontId::proportional(26.0),
                TEXT,
            );
            painter.text(
                rect.right_top() + vec2(-10.0, 36.0),
                Align2::RIGHT_TOP,
                unit,
                FontId::proportional(12.0),
                MUTED,
            );
            if let Some(trend) = app.live.trends.get(name) {
                let area = Rect::from_min_max(
                    pos2(rect.left() + 10.0, rect.bottom() - 28.0),
                    pos2(rect.right() - 10.0, rect.bottom() - 8.0),
                );
                let finite = trend.iter().filter(|(_, value)| value.is_finite());
                let (low, high) = finite
                    .clone()
                    .fold((f32::MAX, f32::MIN), |(low, high), (_, v)| {
                        (low.min(*v), high.max(*v))
                    });
                if low <= high {
                    let span = (high - low).max(1e-6);
                    let points: Vec<egui::Pos2> = finite
                        .map(|(at, value)| {
                            let x =
                                area.right() - ((now - at) / TREND_SECONDS) as f32 * area.width();
                            let y = area.bottom() - (value - low) / span * area.height();
                            pos2(x.max(area.left()), y)
                        })
                        .collect();
                    painter.add(egui::Shape::line(points, Stroke::new(1.5, ACCENT)));
                }
            }
            if response
                .on_hover_text("Click to take this off the top row.")
                .clicked()
            {
                app.live.toggle_pin(name);
            }
        }
    });
}

fn table(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.live.query)
                .hint_text("Find a channel…")
                .desired_width(260.0),
        );
        if !app.live.query.is_empty() && ui.button("Clear").clicked() {
            app.live.query.clear();
        }
    });
    let query: Vec<String> = app
        .live
        .query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let mut rows: Vec<(String, String, f64, String)> = {
        let shared = app.live.shared.lock().expect("live state");
        shared
            .channels
            .iter()
            .zip(&shared.latest)
            .filter(|(channel, _)| {
                let name = channel.name.to_lowercase();
                query.iter().all(|word| name.contains(word))
            })
            .map(|(channel, value)| {
                (
                    channel.name.clone(),
                    channel.unit.clone(),
                    channel.rate_hz,
                    reads(channel, *value),
                )
            })
            .collect()
    };
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    if rows.is_empty() {
        ui.label(RichText::new("No channel matches.").color(MUTED));
        return;
    }
    let mut toggled = None;
    egui::ScrollArea::vertical()
        .id_salt("live-table")
        .auto_shrink([false, false])
        .show_rows(ui, ROW, rows.len(), |ui, range| {
            for (name, unit, rate, text) in &rows[range] {
                let width = ui.available_width();
                let (rect, response) = ui.allocate_exact_size(vec2(width, ROW), Sense::click());
                let painter = ui.painter_at(rect);
                if response.hovered() {
                    painter.rect_filled(rect, 0.0, CONTROL);
                }
                let is_pinned = app.live.pinned.contains(name);
                let mark = rect.left_center() + vec2(15.0, 0.0);
                if is_pinned {
                    painter.circle_filled(mark, 5.0, ACCENT_TEXT);
                } else {
                    painter.circle_stroke(mark, 4.5, Stroke::new(1.2, MUTED));
                }
                painter.text(
                    rect.left_center() + vec2(32.0, 0.0),
                    Align2::LEFT_CENTER,
                    name,
                    FontId::proportional(13.0),
                    TEXT,
                );
                let column = (width - 250.0).max(360.0);
                painter.text(
                    pos2(rect.left() + column + 90.0, rect.center().y),
                    Align2::RIGHT_CENTER,
                    text.as_str(),
                    FontId::monospace(13.0),
                    TEXT,
                );
                painter.text(
                    pos2(rect.left() + column + 100.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    unit,
                    FontId::proportional(12.0),
                    MUTED,
                );
                painter.text(
                    pos2(rect.right() - 12.0, rect.center().y),
                    Align2::RIGHT_CENTER,
                    format!("{rate} Hz"),
                    FontId::proportional(11.0),
                    MUTED,
                );
                if response.clicked() {
                    toggled = Some(name.clone());
                }
            }
        });
    if let Some(name) = toggled {
        app.live.toggle_pin(&name);
    }
}

/// Drop a marker into the recording: a button, with an optional note.
fn marker_controls(app: &mut App, ui: &mut egui::Ui) {
    if ui
        .button("Mark")
        .on_hover_text(
            "Notes this moment in the recording. The spacebar does the same from any screen.",
        )
        .clicked()
    {
        let note = app.live.marker_note.clone();
        app.live.mark(&note);
    }
    ui.add(
        egui::TextEdit::singleline(&mut app.live.marker_note)
            .hint_text("note for the next marker")
            .desired_width(170.0),
    );
    let count = app.live.shared.lock().expect("live state").markers;
    if count > 0 {
        ui.label(RichText::new(format!("{count} marked")).color(MUTED));
    }
}

/// How many of its screen's widget numbers the alarm band takes: a frame
/// takes one for what it holds and one for the room it fills.
const BAND_NUMBERS: usize = 2;

/// A red band naming each alarm that is tripped right now.
///
/// The band comes and goes by itself, often while something below it is
/// being typed in. egui knows the box that has the keyboard by a number,
/// and hands the numbers out in the order things are drawn. A band that
/// took numbers only while it showed would renumber everything after it,
/// and the box being typed in would lose the keyboard each time an alarm
/// tripped or cleared. So the band takes its numbers shown or not.
pub fn alarm_banner(app: &App, ui: &mut egui::Ui) {
    let tripped = app.live.tripped();
    if tripped.is_empty() {
        ui.skip_ahead_auto_ids(BAND_NUMBERS);
        return;
    }
    egui::Frame::new()
        .fill(Color32::from_rgb(170, 34, 30))
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (words, value) in &tripped {
                ui.label(
                    RichText::new(format!("ALARM   {words}   now {}", shown(*value)))
                        .size(17.0)
                        .strong()
                        .color(Color32::WHITE),
                );
            }
        });
}

/// A channel name box that offers the connection's matching channels while
/// what is typed is not yet one of them. Returns whether the name changed.
fn channel_box(ui: &mut egui::Ui, id: (&str, usize), text: &mut String, names: &[String]) -> bool {
    let mut changed = ui
        .add(
            egui::TextEdit::singleline(text)
                .id_salt(id)
                .hint_text("channel name")
                .desired_width(200.0),
        )
        .changed();
    let known = names
        .iter()
        .any(|name| name.eq_ignore_ascii_case(text.trim()));
    if !names.is_empty() && !known && !text.trim().is_empty() {
        let words: Vec<String> = text
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let offers: Vec<&String> = names
            .iter()
            .filter(|name| {
                let lower = name.to_lowercase();
                words.iter().all(|word| lower.contains(word))
            })
            .take(6)
            .collect();
        egui::ComboBox::from_id_salt((id, "offers"))
            .selected_text(if offers.is_empty() {
                "no match"
            } else {
                "pick…"
            })
            .width(70.0)
            .show_ui(ui, |ui| {
                for offer in offers {
                    if ui.selectable_label(false, offer).clicked() {
                        *text = offer.clone();
                        changed = true;
                    }
                }
            });
    }
    changed
}

fn limit_row(
    ui: &mut egui::Ui,
    id: (&str, usize),
    limit: &mut crate::watch::Limit,
    names: &[String],
) -> bool {
    let mut changed = channel_box(ui, id, &mut limit.channel, names);
    egui::ComboBox::from_id_salt((id, "side"))
        .selected_text(if limit.above { "above" } else { "below" })
        .width(64.0)
        .show_ui(ui, |ui| {
            changed |= ui
                .selectable_value(&mut limit.above, true, "above")
                .changed();
            changed |= ui
                .selectable_value(&mut limit.above, false, "below")
                .changed();
        });
    changed |= ui
        .add(
            egui::DragValue::new(&mut limit.value)
                .speed(0.5)
                .max_decimals(3),
        )
        .changed();
    changed
}

/// The alarms and calculated channels, each behind its own heading.
fn watch_editors(app: &mut App, ui: &mut egui::Ui) {
    let names: Vec<String> = {
        let shared = app.live.shared.lock().expect("live state");
        shared
            .channels
            .iter()
            .map(|channel| channel.name.clone())
            .collect()
    };
    let mut alarms = app.live.alarms();
    let on = alarms.iter().filter(|alarm| alarm.enabled).count();
    egui::CollapsingHeader::new(format!("Alarms ({on} on)"))
        .id_salt("alarms")
        .show(ui, |ui| {
            ui.label(
                RichText::new("When a channel crosses its limit the app sounds a tone, shows a red band on every screen, and marks the recording.")
                    .small()
                    .color(MUTED),
            );
            ui.horizontal(|ui| {
                let mut spoken = app.live.spoken();
                if ui
                    .checkbox(&mut spoken, "Say it aloud as well")
                    .on_hover_text(
                        "Speaks the alarm once as it trips, in the computer's own voice: \"Engine Oil Pressure below 150\". Nothing is sent anywhere.",
                    )
                    .changed()
                {
                    app.live.set_spoken(spoken);
                }
                if ui
                    .small_button("Try the voice")
                    .on_hover_text("Says a few words now, to hear whether this computer has a voice.")
                    .clicked()
                {
                    crate::watch::speak("Alarms will be spoken like this");
                }
            });
            let mut changed = false;
            let mut remove = None;
            for (index, alarm) in alarms.iter_mut().enumerate() {
                ui.horizontal_wrapped(|ui| {
                    changed |= ui.checkbox(&mut alarm.enabled, "").changed();
                    changed |= limit_row(ui, ("alarm", index), &mut alarm.limit, &names);
                    let mut gated = alarm.only_when.is_some();
                    if ui.checkbox(&mut gated, "only while").changed() {
                        alarm.only_when = gated.then(|| crate::watch::Limit {
                            channel: String::new(),
                            above: true,
                            value: 0.0,
                        });
                        changed = true;
                    }
                    if let Some(gate) = &mut alarm.only_when {
                        changed |= limit_row(ui, ("gate", index), gate, &names);
                    }
                    if ui.button("Remove").clicked() {
                        remove = Some(index);
                    }
                });
            }
            if let Some(index) = remove {
                alarms.remove(index);
                changed = true;
            }
            if ui.button("Add an alarm").clicked() {
                alarms.push(crate::watch::Alarm {
                    enabled: true,
                    limit: crate::watch::Limit {
                        channel: String::new(),
                        above: true,
                        value: 0.0,
                    },
                    only_when: None,
                });
                changed = true;
            }
            if changed {
                app.live.set_alarms(alarms);
            }
        });
    let count = app.live.calculated.len();
    egui::CollapsingHeader::new(format!("Calculated channels ({count})"))
        .id_salt("calculated")
        .show(ui, |ui| {
            ui.label(
                RichText::new("A channel worked out from others: channel names in [square brackets], numbers, + - * / and brackets, and max( ), min( ) or spread( ) of a list. Shown and recorded with the rest. Changes take effect the next time you connect. Two or more exhaust temperatures get an Exhaust Temperature Spread without being asked.")
                    .small()
                    .color(MUTED),
            );
            let mut changed = false;
            let mut remove = None;
            for (index, one) in app.live.calculated.iter_mut().enumerate() {
                ui.horizontal_wrapped(|ui| {
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut one.name)
                                .id_salt(("calc-name", index))
                                .hint_text("name")
                                .desired_width(150.0),
                        )
                        .changed();
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut one.unit)
                                .id_salt(("calc-unit", index))
                                .hint_text("unit")
                                .desired_width(50.0),
                        )
                        .changed();
                    ui.label(RichText::new("=").color(MUTED));
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut one.formula)
                                .id_salt(("calc-formula", index))
                                .hint_text("([Exhaust Lambda] / [Fuel Mixture Aim] - 1) * 100")
                                .desired_width(420.0),
                        )
                        .changed();
                    if ui.button("Remove").clicked() {
                        remove = Some(index);
                    }
                    match crate::watch::Formula::read(&one.formula) {
                        Err(problem) => {
                            ui.label(RichText::new(problem).small().color(ERROR));
                        }
                        Ok(formula) => {
                            let missing: Vec<&String> = formula
                                .channels
                                .iter()
                                .filter(|name| {
                                    !names.is_empty()
                                        && crate::watch::channel_named(&names, name).is_none()
                                })
                                .collect();
                            if let Some(name) = missing.first() {
                                ui.label(
                                    RichText::new(format!("no channel named \"{name}\""))
                                        .small()
                                        .color(ERROR),
                                );
                            }
                        }
                    }
                });
            }
            if let Some(index) = remove {
                app.live.calculated.remove(index);
                changed = true;
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("Add a calculated channel").clicked() {
                    app.live.calculated.push(crate::watch::Calculated {
                        name: String::new(),
                        unit: String::new(),
                        formula: String::new(),
                    });
                    changed = true;
                }
                if ui
                    .button("Add AFR from lambda")
                    .on_hover_text(
                        "Adds an air-fuel ratio channel for lambda: lambda times 14.7, the ideal ratio for petrol. Change the 14.7 for another fuel (9.8 for E85). The ECU and the review still work in lambda.",
                    )
                    .clicked()
                {
                    // The connected ECU's own lambda channel when there is
                    // one, else the usual name.
                    let lambda = names
                        .iter()
                        .find(|name| name.eq_ignore_ascii_case("Exhaust Lambda"))
                        .or_else(|| names.iter().find(|name| name.to_lowercase().contains("lambda")))
                        .cloned()
                        .unwrap_or_else(|| "Exhaust Lambda".to_owned());
                    let afr = crate::watch::afr_from(&lambda, 14.7);
                    if !app.live.calculated.iter().any(|one| one.name == afr.name) {
                        app.live.calculated.push(afr);
                        changed = true;
                    }
                }
            });
            if changed {
                app.live.save_calculated();
            }
        });
}

/// Big gauges of the pinned channels, for a glance from the driver's seat.
fn driving(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        recording_line(app, ui, true);
    });
    let fullscreen = ui
        .ctx()
        .input(|input| input.viewport().fullscreen.unwrap_or(false));
    ui.horizontal(|ui| {
        let label = if fullscreen {
            "Leave full screen"
        } else {
            "Full screen"
        };
        if ui.button(label).clicked() {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        let lost = app.live.shared.lock().expect("live state").lost;
        if let Some(since) = lost {
            ui.label(
                RichText::new(format!(
                    "Lost the ECU {:.0} s ago. Reconnecting…",
                    since.elapsed().as_secs_f64()
                ))
                .color(ERROR),
            );
        }
    });
    let tiles: Vec<(String, String, f32, String)> = {
        let shared = app.live.shared.lock().expect("live state");
        shared
            .channels
            .iter()
            .zip(&shared.latest)
            .filter(|(channel, _)| app.live.pinned.contains(&channel.name))
            .map(|(channel, value)| {
                (
                    channel.name.clone(),
                    channel.unit.clone(),
                    *value,
                    reads(channel, *value),
                )
            })
            .collect()
    };
    if tiles.is_empty() {
        ui.label(
            RichText::new(
                "Pin some channels in the channel list first; they are the gauges shown here.",
            )
            .color(SOFT),
        );
        return;
    }
    // As many columns as keep the gauges roughly twice as wide as tall.
    let area = ui.available_size();
    let columns = (1..=tiles.len())
        .find(|columns| {
            let rows = tiles.len().div_ceil(*columns);
            (area.x / *columns as f32) <= 2.2 * (area.y / rows as f32)
        })
        .unwrap_or(tiles.len());
    let rows = tiles.len().div_ceil(columns);
    let gap = 8.0;
    let size = vec2(
        (area.x - gap * (columns as f32 - 1.0)) / columns as f32,
        ((area.y - gap * (rows as f32 - 1.0)) / rows as f32).max(60.0),
    );
    let origin = ui.cursor().min;
    let painter = ui.painter().clone();
    for (index, (name, unit, _, text)) in tiles.iter().enumerate() {
        let (column, row) = (index % columns, index / columns);
        let rect = Rect::from_min_size(
            pos2(
                origin.x + column as f32 * (size.x + gap),
                origin.y + row as f32 * (size.y + gap),
            ),
            size,
        );
        painter.rect_filled(rect, 6.0, CONTROL);
        painter.rect_stroke(rect, 6.0, Stroke::new(1.0, LINE), egui::StrokeKind::Inside);
        let big = (size.y * 0.52).min(size.x * 0.22).max(18.0);
        painter.text(
            rect.left_top() + vec2(14.0, 10.0),
            Align2::LEFT_TOP,
            name,
            FontId::proportional((big * 0.26).clamp(13.0, 26.0)),
            SOFT,
        );
        painter.text(
            rect.center() + vec2(0.0, big * 0.12),
            Align2::CENTER_CENTER,
            text.as_str(),
            FontId::proportional(big),
            TEXT,
        );
        painter.text(
            rect.right_bottom() - vec2(14.0, 10.0),
            Align2::RIGHT_BOTTOM,
            unit,
            FontId::proportional((big * 0.24).clamp(12.0, 24.0)),
            MUTED,
        );
    }
    ui.allocate_space(vec2(area.x, rows as f32 * (size.y + gap)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_alarm_band_takes_its_numbers_whether_it_shows_or_not() {
        let ctx = egui::Context::default();
        let app = App::new(None);
        {
            let mut shared = app.live.shared.lock().unwrap();
            shared.status = Status::Connected;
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
        // The number egui would give whatever is drawn straight after it.
        let next_after = |app: &App| {
            let mut next = None;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                alarm_banner(app, ui);
                next = Some(ui.next_auto_id());
            });
            output.textures_delta.clear();
            next.expect("the frame ran")
        };
        assert!(app.live.tripped().is_empty());
        let quiet = next_after(&app);
        app.live.shared.lock().unwrap().tripped = vec![Some(0.936)];
        assert_eq!(app.live.tripped().len(), 1, "the band shows now");
        assert_eq!(next_after(&app), quiet);
    }
}

#[cfg(test)]
mod reads_tests {
    use super::*;
    use ecuworkbench_core::ecu::live::LiveChannel;

    #[test]
    fn a_state_is_read_out_by_its_name_and_a_number_as_a_number() {
        let mut channel = LiveChannel {
            name: "Boost Pressure Warning".into(),
            unit: String::new(),
            rate_hz: 10.0,
            states: vec![
                (-1, "Active".into()),
                (0, "OK".into()),
                (1, "Disabled".into()),
            ],
        };
        assert_eq!(reads(&channel, 1.0), "Disabled");
        assert_eq!(reads(&channel, -1.0), "Active");
        // A value no state has, and no reading at all, stay as they were.
        assert_eq!(reads(&channel, 7.0), shown(7.0));
        assert_eq!(reads(&channel, f32::NAN), "—");
        channel.states.clear();
        assert_eq!(reads(&channel, 1.0), shown(1.0));
    }
}
