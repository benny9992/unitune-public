//! The Logs screen: stacked, resizable graphs on one shared time axis.

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Rect, RichText, Sense, Stroke, pos2, vec2,
};

use crate::{
    logs::{LogView, clock},
    model::App,
    theme::{ACCENT, ACCENT_TEXT, CONTROL, LINE, MUTED, SOFT, STRIP, TEXT},
};

pub(crate) const INFO: f32 = 190.0;
const GRIP: f32 = 8.0;
const COLOURS: [Color32; 8] = [
    Color32::from_rgb(255, 184, 77),
    Color32::from_rgb(91, 200, 245),
    Color32::from_rgb(159, 224, 176),
    Color32::from_rgb(242, 160, 200),
    Color32::from_rgb(201, 166, 255),
    Color32::from_rgb(255, 224, 102),
    Color32::from_rgb(127, 224, 208),
    Color32::from_rgb(255, 154, 138),
];

/// A graph's colour follows its place in the stack, so neighbours never match.
/// The colour of a marker's line and note.
const MARKER: Color32 = Color32::from_rgb(255, 196, 64);

pub(crate) fn colour(log: &LogView, channel: usize) -> Color32 {
    let place = log.shown.iter().position(|shown| *shown == channel);
    COLOURS[place.unwrap_or(channel) % COLOURS.len()]
}

fn pick_log() -> Option<std::path::PathBuf> {
    rfd::FileDialog::new()
        .set_title("Open a log")
        .add_filter(
            "Logs",
            &[
                "log", "gz", "ld", "csv", "unilog", "hlg", "hlgzip", "mlg", "pcapng", "pcap",
            ],
        )
        .add_filter("All files", &["*"])
        .pick_file()
}

/// What the button that turns `.ld` logs into `.unilog` does.
const LD_TO_UNILOG: &str = "Makes a .unilog beside each MoTeC .ld log you choose, then opens it. Its channels are named as a live recording names them, so alarms, calculated channels and layouts find them, and states show by name. The .ld is not changed.";

/// Ask for MoTeC `.ld` logs, starting in the open log's folder, and make a
/// `.unilog` beside each.
pub fn ld_to_unilog_dialog(app: &mut App) {
    let mut dialog = rfd::FileDialog::new()
        .set_title("Choose MoTeC .ld logs to make into .unilog")
        .add_filter("MoTeC .ld log", &["ld"]);
    if let Some(folder) = app.log_path.as_deref().and_then(std::path::Path::parent) {
        dialog = dialog.set_directory(folder);
    }
    if let Some(paths) = dialog.pick_files() {
        app.start_ld_to_unilog(paths);
    }
}

fn pick_dbc() -> Option<std::path::PathBuf> {
    rfd::FileDialog::new()
        .set_title("Choose the DBC that translates this CAN log")
        .add_filter("DBC", &["dbc"])
        .add_filter("All files", &["*"])
        .pick_file()
}

/// Ask for a log. A CAN log also needs a DBC the first time.
pub fn open_dialog(app: &mut App) {
    let Some(path) = pick_log() else {
        return;
    };
    if crate::logs::is_can_log(&path) && app.dbc.is_none() {
        match pick_dbc() {
            Some(dbc) => app.set_dbc(dbc),
            None => return,
        }
    }
    app.start_log(&path);
}

/// Swap the DBC and read the open CAN log again with it.
fn change_dbc(app: &mut App) {
    if let Some(dbc) = pick_dbc() {
        app.set_dbc(dbc);
        if let Some(path) = app.log_path.clone() {
            app.start_log(&path);
        }
    }
}

/// Channel list with Find. Tick any number of channels.
pub fn channels(app: &mut App, ui: &mut egui::Ui) {
    let Some(log) = &mut app.log else {
        return;
    };
    ui.add(
        egui::TextEdit::singleline(&mut log.query)
            .hint_text("Find a channel…")
            .desired_width(f32::INFINITY),
    );
    ui.horizontal(|ui| {
        ui.label(RichText::new("CHANNELS").size(12.0).strong().color(MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .small_button("Overview")
                .on_hover_text("Show the key sensors again")
                .clicked()
            {
                log.show_overview();
            }
            ui.label(
                RichText::new(format!("{} shown", log.shown.len()))
                    .small()
                    .color(MUTED),
            );
        });
    });
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for index in log.visible_channels() {
                let shown = log.is_shown(index);
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
                if response.hovered() {
                    ui.painter().rect_filled(rect, 4.0, CONTROL);
                }
                let painter = ui.painter_at(rect);
                let tick =
                    Rect::from_center_size(rect.left_center() + vec2(12.0, 0.0), vec2(13.0, 13.0));
                painter.rect_stroke(
                    tick,
                    2.0,
                    Stroke::new(1.2, if shown { colour(log, index) } else { MUTED }),
                    egui::StrokeKind::Inside,
                );
                if shown {
                    painter.rect_filled(tick.shrink(3.0), 1.0, colour(log, index));
                }
                let info = &log.channels[index];
                painter.text(
                    rect.right_center() - vec2(6.0, 0.0),
                    Align2::RIGHT_CENTER,
                    &info.unit,
                    FontId::proportional(11.5),
                    MUTED,
                );
                painter
                    .with_clip_rect(Rect::from_min_max(
                        rect.min,
                        pos2(rect.right() - 46.0, rect.bottom()),
                    ))
                    .text(
                        rect.left_center() + vec2(26.0, 0.0),
                        Align2::LEFT_CENTER,
                        &info.name,
                        FontId::proportional(13.0),
                        if shown { TEXT } else { SOFT },
                    );
                if response.on_hover_text(&info.name).clicked() {
                    log.toggle(index);
                }
            }
        });
}

/// While an ECU is connected, the choice between its live data and the
/// log that was opened.
fn live_or_opened(app: &mut App, ui: &mut egui::Ui) {
    let connected = app.live.status() == crate::live::Status::Connected;
    if !connected && !app.logs_live {
        return;
    }
    ui.horizontal(|ui| {
        if ui
            .selectable_label(app.logs_live, "Live data")
            .on_hover_text("The connected ECU's readings as a log that grows. It follows the newest reading until you scroll back; scroll to the end to follow again. A channel added here is drawn from the moment it is added.")
            .clicked()
            && !app.logs_live
        {
            app.logs_follow_live();
        }
        let opened = if app.logs_live && !app.has_parked_log() {
            "No log opened"
        } else {
            "Opened log"
        };
        if ui.selectable_label(!app.logs_live, opened).clicked() && app.logs_live {
            app.logs_opened_log();
        }
        if app.logs_live && !connected {
            ui.label(
                RichText::new("The ECU is not connected: this is what came before it went.")
                    .small()
                    .color(MUTED),
            );
        }
    });
    if app.logs_live && connected {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));
    }
}

pub fn screen(app: &mut App, ui: &mut egui::Ui) {
    if let Some(name) = &app.loading {
        ui.add_space(24.0);
        ui.horizontal(|ui| {
            ui.spinner();
            ui.heading(format!("Reading {name}…"));
        });
        ui.label(RichText::new("Large logs take a few seconds.").color(SOFT));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
        return;
    }
    app.refresh_logs_live();
    live_or_opened(app, ui);
    let has_alarms = !app.live.alarms().is_empty();
    let mut check = false;
    let kept_run = app.kept_run.clone();
    let mut keep_run = false;
    // What the tuner asked for that needs more than the log to carry out.
    let (mut save_layout, mut save_stretch, mut estimate) = (false, false, false);
    let (mut apply_layout, mut delete_layout) = (None, None);
    let Some(log) = &mut app.log else {
        ui.add_space(24.0);
        ui.heading("Logs");
        ui.label(
            RichText::new(
                "Open a CAN dump (.log or .log.gz, with its DBC) or a MoTeC .ld or .csv log.",
            )
            .color(SOFT),
        );
        ui.add_space(8.0);
        if app.logs_live {
            ui.label(
                RichText::new("Waiting for the first live readings. Tick channels on the Live screen, or wait a moment.")
                    .color(MUTED),
            );
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(250));
        }
        if ui.button("Open log…").clicked() {
            open_dialog(app);
        }
        if ui
            .button("MoTeC .ld to .unilog…")
            .on_hover_text(LD_TO_UNILOG)
            .clicked()
        {
            ld_to_unilog_dialog(app);
        }
        if !app.error.is_empty() {
            ui.label(RichText::new(&app.error).color(crate::theme::ERROR));
        }
        return;
    };
    let mut dbc = false;
    let mut open = false;
    let mut to_unilog = false;
    let (from, to) = log.view;
    ui.horizontal(|ui| {
        ui.heading(&log.name);
        let fine = to - from < 30.0;
        ui.label(RichText::new(format!("{} recorded", clock(log.duration, false))).color(MUTED));
        ui.label(
            RichText::new(format!(
                "Showing {} to {}",
                clock(from, fine),
                clock(to, fine)
            ))
            .color(SOFT),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Open log…").clicked() {
                open = true;
            }
            if ui
                .button("MoTeC .ld to .unilog…")
                .on_hover_text(LD_TO_UNILOG)
                .clicked()
            {
                to_unilog = true;
            }
            if let Some(name) = &log.dbc
                && ui
                    .button("Change DBC…")
                    .on_hover_text(format!("Translated with {name}"))
                    .clicked()
            {
                dbc = true;
            }
        });
    });
    ui.horizontal_wrapped(|ui| {
        let several = log.drives.len() > 1;
        if ui
            .add_enabled(several, egui::Button::new("Previous drive"))
            .on_hover_text("Jump to the stretch of running before this one")
            .clicked()
        {
            log.step_drive(false);
        }
        if ui
            .add_enabled(several, egui::Button::new("Next drive"))
            .clicked()
        {
            log.step_drive(true);
        }
        if ui
            .selectable_label(log.health.is_some(), "Health check")
            .on_hover_text(
                "Reads the whole log and lists the worst moment of each thing worth checking after a drive. Click a line to go there.",
            )
            .clicked()
        {
            log.toggle_health();
        }
        if ui
            .button("Keep this run")
            .on_hover_text(
                "Remembers what is on screen now, against engine speed. Then show another pull, from this log or another, and press Compare runs to lay the two over each other.",
            )
            .clicked()
        {
            keep_run = true;
        }
        if ui
            .add_enabled(
                kept_run.is_some(),
                egui::Button::selectable(log.compare_runs, "Compare runs"),
            )
            .on_hover_text(
                "Lays the kept run over the time shown, against engine speed, in place of the graphs.",
            )
            .on_disabled_hover_text("Keep a run first.")
            .clicked()
        {
            log.compare_runs = !log.compare_runs;
            if log.compare_runs {
                log.scatter.open = false;
                log.side.open = false;
            }
        }
        if ui
            .selectable_label(log.scatter.open, "Scatter plot")
            .on_hover_text(
                "Plots one channel against another over the time shown, in place of the graphs.",
            )
            .clicked()
        {
            log.toggle_scatter();
            if log.scatter.open {
                log.compare_runs = false;
                log.side.open = false;
            }
        }
        if ui
            .selectable_label(log.side.open, "Side by side")
            .on_hover_text(
                "Channels that are the same thing in several places, such as each cylinder's knock level or exhaust temperature, as bars over the time shown, in place of the graphs.",
            )
            .clicked()
        {
            log.side.open = !log.side.open;
            if log.side.open {
                log.compare_runs = false;
                log.scatter.open = false;
            }
        }
        if ui
            .selectable_label(log.pulls.is_some(), "Find pulls")
            .on_hover_text(
                "Lists every full-throttle climb in this log. Click one to show it, or keep it to compare with another.",
            )
            .clicked()
        {
            log.pulls = match log.pulls.take() {
                Some(_) => None,
                None => match crate::logtools::find_pulls(log) {
                    Ok(pulls) => Some(pulls),
                    Err(problem) => {
                        app.error = problem;
                        None
                    }
                },
            };
        }
        if let Some(problem) = crate::ui_drive::menu(log, ui) {
            app.error = problem;
        }
        if ui
            .selectable_label(log.power_open, "Power estimate")
            .on_hover_text(
                "A rough figure for power at the wheels, from how fast the car gains speed and what it weighs.",
            )
            .clicked()
        {
            log.power_open = !log.power_open;
        }
        ui.menu_button("Layouts", |ui| {
            ui.set_min_width(260.0);
            ui.label(
                RichText::new("A layout is the graphs shown now, in this order and at these heights.")
                    .small()
                    .color(MUTED),
            );
            for (index, layout) in app.layouts.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui
                        .button(&layout.name)
                        .on_hover_text(
                            layout
                                .channels
                                .iter()
                                .map(|(name, _)| name.as_str())
                                .collect::<Vec<_>>()
                                .join("\n"),
                        )
                        .clicked()
                    {
                        apply_layout = Some(index);
                        ui.close();
                    }
                    if ui
                        .small_button("Delete")
                        .on_hover_text("Forgets this layout.")
                        .clicked()
                    {
                        delete_layout = Some(index);
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut app.layout_name)
                        .hint_text("Name for what is shown now")
                        .desired_width(170.0),
                );
                if ui
                    .button("Save")
                    .on_hover_text(
                        "Saves the graphs shown now under this name, in place of any layout already called that.",
                    )
                    .clicked()
                {
                    save_layout = true;
                    ui.close();
                }
            });
        });
        if ui
            .button("Save this stretch…")
            .on_hover_text(
                "Saves the time shown, for the channels graphed, as a spreadsheet (CSV) file.",
            )
            .clicked()
        {
            save_stretch = true;
        }
        if has_alarms
            && ui
                .button("Check alarms")
                .on_hover_text(
                    "Marks every moment in this log where one of your alarms would have tripped.",
                )
                .clicked()
        {
            check = true;
        }
        if !log.markers.is_empty() {
            if ui
                .button("Previous marker")
                .on_hover_text("Or press [")
                .clicked()
            {
                log.step_marker(false);
            }
            if ui
                .button("Next marker")
                .on_hover_text("Or press ]")
                .clicked()
            {
                log.step_marker(true);
            }
        }
        let anchor = log
            .cursor
            .filter(|time| (from..=to).contains(time))
            .unwrap_or((from + to) / 2.0);
        if ui.button("Zoom out").clicked() {
            log.zoom_at(anchor, 2.0);
        }
        if ui.button("Zoom in").clicked() {
            log.zoom_at(anchor, 0.5);
        }
        if ui.button("Fit all time").clicked() {
            log.fit_all();
        }
    });
    ui.label(
        RichText::new("Wheel zooms at the pointer. Drag moves. Click places the cursor. Left and right arrows walk the cursor (Shift for bigger steps), up and down zoom. Drag the bar under a graph to resize it.")
            .small()
            .color(MUTED),
    );
    // Arrow keys: left and right walk the cursor, up and down zoom on it.
    if ui.memory(|memory| memory.focused().is_none()) {
        let (left, right, up, down, shift) = ui.input(|input| {
            (
                input.key_pressed(egui::Key::ArrowLeft),
                input.key_pressed(egui::Key::ArrowRight),
                input.key_pressed(egui::Key::ArrowUp),
                input.key_pressed(egui::Key::ArrowDown),
                input.modifiers.shift,
            )
        });
        let (before, after) = ui.input(|input| {
            (
                input.key_pressed(egui::Key::OpenBracket),
                input.key_pressed(egui::Key::CloseBracket),
            )
        });
        if before {
            log.step_marker(false);
        }
        if after {
            log.step_marker(true);
        }
        let stride = if shift { 0.1 } else { 0.01 };
        if left {
            log.step_cursor(-stride);
        }
        if right {
            log.step_cursor(stride);
        }
        if up || down {
            let (from, to) = log.view;
            let anchor = log
                .cursor
                .filter(|time| (from..=to).contains(time))
                .unwrap_or((from + to) / 2.0);
            log.zoom_at(anchor, if up { 0.8 } else { 1.25 });
        }
    }
    health(log, ui);
    match crate::ui_logtools::pulls(log, ui) {
        Some(crate::ui_logtools::PullAsk::Show(index)) => {
            if let Some(pull) = log
                .pulls
                .as_ref()
                .and_then(|pulls| pulls.get(index))
                .cloned()
            {
                log.show_stretch(pull.from, pull.to);
            }
        }
        Some(crate::ui_logtools::PullAsk::Keep(index)) => {
            if let Some(pull) = log
                .pulls
                .as_ref()
                .and_then(|pulls| pulls.get(index))
                .cloned()
            {
                log.show_stretch(pull.from, pull.to);
                keep_run = true;
            }
        }
        None => {}
    }
    if let Some((from, to)) = crate::ui_drive::panels(log, ui) {
        log.show_stretch(from.max(0.0), to.min(log.duration));
    }
    if log.power_open {
        estimate = crate::ui_logtools::power(&mut app.power, ui);
    }
    let bottom = 74.0;
    let height = (ui.available_height() - bottom).max(120.0);
    if log.side.open {
        crate::ui_logtools::side_by_side(log, ui, height);
    } else if let (true, Some(kept)) = (log.compare_runs, &kept_run) {
        egui::ScrollArea::vertical()
            .id_salt("runs")
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| crate::ui_runs::lanes(log, kept, ui));
    } else if log.scatter.open {
        crate::ui_scatter::panel(log, ui, height);
    } else {
        egui::ScrollArea::vertical()
            .id_salt("lanes")
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| lanes(log, ui));
    }
    axis(log, ui);
    overview(log, ui);
    if keep_run {
        match log.keep_run() {
            Ok(run) => {
                app.message = format!(
                    "Kept {} with {} channels. Show another pull and press Compare runs.",
                    run.label,
                    run.channels.len()
                );
                app.kept_run = Some(std::sync::Arc::new(run));
            }
            Err(problem) => app.error = problem,
        }
    }
    if check {
        app.check_log_alarms();
    }
    if save_layout {
        app.save_layout();
    }
    if let Some(index) = apply_layout {
        app.apply_layout(index);
    }
    if let Some(index) = delete_layout {
        app.delete_layout(index);
    }
    if estimate {
        app.estimate_power();
    }
    if save_stretch {
        if app.log.as_ref().is_some_and(|log| log.shown.is_empty()) {
            app.error = "No graphs are shown, so there is nothing to save.".to_owned();
        } else if let Some(path) = rfd::FileDialog::new()
            .set_title("Save the time shown as a spreadsheet file")
            .add_filter("Spreadsheet (CSV)", &["csv"])
            .set_file_name("log-stretch.csv")
            .save_file()
        {
            app.save_stretch(&path);
        }
    }
    if open {
        open_dialog(app);
    } else if to_unilog {
        ld_to_unilog_dialog(app);
    } else if dbc {
        change_dbc(app);
    }
}

fn lanes(log: &mut LogView, ui: &mut egui::Ui) {
    if log.shown.is_empty() {
        ui.add_space(20.0);
        ui.label(RichText::new("Tick a channel on the left to graph it.").color(MUTED));
        return;
    }
    let (from, to) = log.view;
    let span = to - from;
    let mut plots = Vec::new();
    let top = log.shown.first().copied();
    for channel in log.shown.clone() {
        let first_lane = top == Some(channel);
        let lane_height = log.height(channel);
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(width, lane_height), Sense::hover());
        let plot = Rect::from_min_max(pos2(rect.left() + INFO, rect.top()), rect.max);
        let response = ui.interact(
            plot,
            ui.scope_id().with(("plot", channel)),
            Sense::click_and_drag(),
        );
        plots.push(plot);
        let painter = ui.painter_at(rect);
        painter.rect_filled(plot, 4.0, STRIP);
        painter.rect_stroke(plot, 4.0, Stroke::new(1.0, LINE), egui::StrokeKind::Inside);
        let info = log.channels[channel].clone();
        let Some(trace) = log.trace_of(channel) else {
            continue;
        };
        let (low, high) = if trace.scale.1 > trace.scale.0 {
            trace.scale
        } else {
            (trace.low - 1.0, trace.high + 1.0)
        };
        let y = |value: f32| {
            let fraction = ((value - low) / (high - low)).clamp(0.0, 1.0);
            plot.bottom() - 6.0 - fraction * (plot.height() - 12.0)
        };
        let columns = plot.width().max(1.0) as usize;
        let mut strip: Vec<egui::Pos2> = Vec::new();
        let flush = |strip: &mut Vec<egui::Pos2>| {
            if strip.len() > 1 {
                painter.add(egui::Shape::line(
                    std::mem::take(strip),
                    Stroke::new(1.3, colour(log, channel)),
                ));
            } else {
                strip.clear();
            }
        };
        let mut gap_start: Option<f32> = None;
        for (column, item) in trace.envelope(from, to, columns).into_iter().enumerate() {
            let x = plot.left() + column as f32 + 0.5;
            match item {
                Some((minimum, maximum)) => {
                    if let Some(start) = gap_start.take() {
                        shade(&painter, plot, start, x);
                    }
                    strip.push(pos2(x, y(minimum)));
                    if maximum > minimum {
                        strip.push(pos2(x, y(maximum)));
                    } else if strip.len() == 1 {
                        strip.push(pos2(x + 0.5, y(maximum)));
                    }
                }
                None => {
                    flush(&mut strip);
                    gap_start.get_or_insert(x);
                }
            }
        }
        flush(&mut strip);
        if let Some(start) = gap_start {
            shade(&painter, plot, start, plot.right());
        }
        // Markers: a line through every graph, the note on the top one.
        for (time, note) in &log.markers {
            if !(from..=to).contains(time) {
                continue;
            }
            let x = plot.left() + ((time - from) / span) as f32 * plot.width();
            painter.line_segment(
                [pos2(x, plot.top()), pos2(x, plot.bottom())],
                Stroke::new(1.5, MARKER),
            );
            if first_lane {
                painter.text(
                    pos2(x + 4.0, plot.top() + 2.0),
                    egui::Align2::LEFT_TOP,
                    note,
                    egui::FontId::proportional(11.0),
                    MARKER,
                );
            }
        }
        let cursor_value = log.cursor.and_then(|time| trace.value_at(time));
        if let Some(time) = log.cursor.filter(|time| (from..=to).contains(time)) {
            let x = plot.left() + ((time - from) / span) as f32 * plot.width();
            painter.line_segment(
                [pos2(x, plot.top()), pos2(x, plot.bottom())],
                Stroke::new(1.0, Color32::WHITE),
            );
            // The value under the cursor, written beside it.
            let label = match cursor_value {
                Some(value) if info.state(value).is_some() => {
                    info.state(value).unwrap_or_default().to_owned()
                }
                Some(value) if info.unit.is_empty() => number(value),
                Some(value) => format!("{} {}", number(value), info.unit),
                None => "no data".to_owned(),
            };
            let font = FontId::proportional(13.0);
            let size = painter
                .layout_no_wrap(label.clone(), font.clone(), TEXT)
                .size();
            let right = x + 8.0 + size.x + 8.0 <= plot.right();
            let corner = if right {
                pos2(x + 6.0, plot.top() + 16.0)
            } else {
                pos2(x - 6.0 - size.x - 8.0, plot.top() + 16.0)
            };
            let tag = Rect::from_min_size(corner, size + vec2(8.0, 4.0));
            painter.rect_filled(tag, 3.0, Color32::from_rgba_unmultiplied(8, 11, 15, 225));
            painter.text(
                tag.center(),
                Align2::CENTER_CENTER,
                label,
                font,
                colour(log, channel),
            );
        }
        // Left column: name, value at the cursor, and the range of the whole log.
        let left = rect.left() + 4.0;
        let text = ui.painter_at(Rect::from_min_max(
            rect.min,
            pos2(plot.left() - 6.0, rect.bottom()),
        ));
        text.text(
            pos2(left, rect.top() + 6.0),
            Align2::LEFT_TOP,
            &info.name,
            FontId::proportional(13.0),
            colour(log, channel),
        );
        let value = match (log.cursor, cursor_value) {
            (Some(_), Some(value)) => match info.state(value) {
                Some(name) => name.to_owned(),
                None => number(value),
            },
            (Some(_), None) => "no data".to_owned(),
            (None, _) => "–".to_owned(),
        };
        let shown = text.text(
            pos2(left, rect.top() + 24.0),
            Align2::LEFT_TOP,
            value,
            FontId::proportional(20.0),
            TEXT,
        );
        text.text(
            pos2(shown.right() + 6.0, shown.bottom() - 3.0),
            Align2::LEFT_BOTTOM,
            &info.unit,
            FontId::proportional(12.0),
            MUTED,
        );
        if lane_height >= 84.0 {
            text.text(
                pos2(left, rect.bottom() - 6.0),
                Align2::LEFT_BOTTOM,
                format!("{} to {}", number(trace.low), number(trace.high)),
                FontId::proportional(11.5),
                MUTED,
            );
        }
        painter.text(
            plot.left_top() + vec2(5.0, 3.0),
            Align2::LEFT_TOP,
            number(high),
            FontId::proportional(10.5),
            MUTED,
        );
        painter.text(
            plot.left_bottom() + vec2(5.0, -3.0),
            Align2::LEFT_BOTTOM,
            number(low),
            FontId::proportional(10.5),
            MUTED,
        );

        // Pointer: wheel zooms at the pointer, drag moves, click places the cursor.
        let time_at = |x: f32| from + f64::from((x - plot.left()) / plot.width()) * span;
        if response.hovered()
            && let Some(position) = response.hover_pos()
        {
            let scroll = ui.input_mut(|input| {
                let delta = input.smooth_scroll_delta.y;
                input.smooth_scroll_delta = egui::Vec2::ZERO;
                delta
            });
            if scroll != 0.0 {
                log.zoom_at(time_at(position.x), (-f64::from(scroll) / 240.0).exp());
            }
        }
        if response.dragged() {
            log.pan(-f64::from(response.drag_delta().x / plot.width()) * span);
        } else if response.clicked()
            && let Some(position) = response.interact_pointer_pos()
        {
            log.cursor = Some(time_at(position.x).clamp(0.0, log.duration));
        }

        // Resize grip under the graph.
        let (grip, grip_response) = ui.allocate_exact_size(vec2(width, GRIP), Sense::drag());
        let active = grip_response.hovered() || grip_response.dragged();
        ui.painter().rect_filled(
            Rect::from_center_size(pos2(plot.center().x, grip.center().y), vec2(56.0, 3.0)),
            1.5,
            if active { ACCENT } else { LINE },
        );
        if grip_response.dragged() {
            log.resize(channel, lane_height + grip_response.drag_delta().y);
        }
        grip_response.on_hover_cursor(egui::CursorIcon::ResizeVertical);
    }
    // Where the graphs are, for input tests.
    if let Some(first) = plots.first() {
        ui.data_mut(|data| {
            data.insert_temp(
                egui::Id::unique("plot-geometry"),
                [first.left(), first.top(), first.width(), first.height()],
            )
        });
    }
}

/// Mark a stretch with no valid data, such as the engine being off.
fn shade(painter: &egui::Painter, plot: Rect, from: f32, to: f32) {
    let area = Rect::from_min_max(pos2(from, plot.top() + 1.0), pos2(to, plot.bottom() - 1.0));
    painter.rect_filled(area, 0.0, Color32::from_rgb(24, 30, 38));
}

/// The health check's lines, worst first within the order they are made.
fn health(log: &mut LogView, ui: &mut egui::Ui) {
    use crate::health::Level;
    let Some(findings) = &log.health else {
        return;
    };
    let mut go = None;
    let count = |level: Level| findings.iter().filter(|line| line.level == level).count();
    let summary = match (count(Level::Bad), count(Level::Look)) {
        (0, 0) => "Nothing stands out.".to_owned(),
        (bad, look) => format!("{bad} red, {look} to look at."),
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new("Health check").strong().color(TEXT));
        ui.label(RichText::new(summary).color(MUTED));
        ui.label(
            RichText::new("Click a line to go to that moment. Hover for how it was judged.")
                .small()
                .color(MUTED),
        );
    });
    egui::ScrollArea::vertical()
        .id_salt("health")
        .max_height(150.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.spacing_mut().interact_size.y = 16.0;
            // Worst first, otherwise in the order they were made.
            let mut order: Vec<usize> = (0..findings.len()).collect();
            order.sort_by_key(|index| std::cmp::Reverse(findings[*index].level));
            for index in order {
                let line = &findings[index];
                let colour = match line.level {
                    Level::Bad => crate::theme::ERROR,
                    Level::Look => crate::theme::ACCENT,
                    Level::Fine => crate::theme::GOOD,
                };
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(vec2(12.0, 16.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 4.0, colour);
                    let words = RichText::new(&line.title).color(TEXT);
                    let shown = ui.add(egui::Label::new(words).sense(Sense::click()));
                    let shown = if line.detail.is_empty() {
                        shown
                    } else {
                        shown.on_hover_text(&line.detail)
                    };
                    if let Some(seconds) = line.seconds {
                        ui.label(RichText::new(clock(seconds, false)).small().color(MUTED));
                        if shown
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            go = Some(index);
                        }
                    }
                });
            }
        });
    ui.add_space(4.0);
    if let Some(line) = go.and_then(|index| findings.get(index)).cloned()
        && let Some(seconds) = line.seconds
    {
        log.go_to(seconds, line.channel);
    }
}

pub(crate) fn number(value: f32) -> String {
    let magnitude = value.abs();
    let text = if magnitude >= 1000.0 {
        format!("{value:.0}")
    } else if magnitude >= 10.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    };
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

fn axis(log: &LogView, ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
    let plot = Rect::from_min_max(pos2(rect.left() + INFO, rect.top()), rect.max);
    let (from, to) = log.view;
    let span = to - from;
    const STEPS: [f64; 17] = [
        0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0,
        7200.0, 14400.0, 28800.0,
    ];
    let step = STEPS
        .iter()
        .copied()
        .find(|step| span / step <= 9.0)
        .unwrap_or(86400.0);
    let painter = ui.painter_at(rect);
    let mut tick = (from / step).ceil() * step;
    while tick <= to + 1e-9 {
        let x = plot.left() + ((tick - from) / span) as f32 * plot.width();
        painter.text(
            pos2(x, rect.center().y),
            Align2::CENTER_CENTER,
            clock(tick, step < 1.0),
            FontId::proportional(11.0),
            MUTED,
        );
        tick += step;
    }
}

/// The whole recording, with the visible window marked. Click or drag to move.
fn overview(log: &mut LogView, ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
    let plot = Rect::from_min_max(pos2(rect.left() + INFO, rect.top() + 2.0), rect.max);
    let response = ui.interact(
        plot,
        ui.scope_id().with("overview"),
        Sense::click_and_drag(),
    );
    let painter = ui.painter_at(rect);
    painter.text(
        pos2(rect.left() + 4.0, plot.center().y),
        Align2::LEFT_CENTER,
        "Whole recording",
        FontId::proportional(12.0),
        MUTED,
    );
    painter.rect_filled(plot, 4.0, STRIP);
    painter.rect_stroke(plot, 4.0, Stroke::new(1.0, LINE), egui::StrokeKind::Inside);
    let total = log.duration.max(1e-9);
    if let Some(trace) = log.shown.first().and_then(|channel| log.trace_of(*channel)) {
        let (low, high) = (trace.scale.0, trace.scale.1.max(trace.scale.0 + 1e-6));
        for (column, item) in trace
            .envelope(0.0, total, plot.width() as usize)
            .into_iter()
            .enumerate()
        {
            let x = plot.left() + column as f32 + 0.5;
            if let Some((minimum, maximum)) = item {
                let y = |value: f32| {
                    plot.bottom() - 4.0 - (value - low) / (high - low) * (plot.height() - 8.0)
                };
                painter.line_segment(
                    [pos2(x, y(minimum) + 0.5), pos2(x, y(maximum) - 0.5)],
                    Stroke::new(1.0, MUTED),
                );
            }
        }
    }
    let (from, to) = log.view;
    let x = |time: f64| plot.left() + (time / total) as f32 * plot.width();
    let window = Rect::from_min_max(
        pos2(x(from), plot.top()),
        pos2(x(to).max(x(from) + 3.0), plot.bottom()),
    );
    painter.rect_filled(
        window,
        0.0,
        Color32::from_rgba_unmultiplied(255, 184, 77, 36),
    );
    painter.rect_stroke(
        window,
        0.0,
        Stroke::new(1.0, ACCENT_TEXT),
        egui::StrokeKind::Inside,
    );
    if (response.clicked() || response.dragged())
        && let Some(position) = response.interact_pointer_pos()
    {
        log.centre_on(f64::from((position.x - plot.left()) / plot.width()) * total);
    }
}
