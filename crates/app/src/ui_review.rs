//! The Review screen: what a log says each table cell should become.

use std::collections::BTreeMap;

use ecuworkbench_core::ecu::{AxisRole, Site, Table};
use eframe::egui::{
    self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2,
};

use crate::{
    model::{App, Mode, place},
    review::{FULL_COLOUR_PERCENT, Role},
    theme::{CONTROL, ERROR, LINE, MUTED, SOFT, TEXT},
};

const ROW: f32 = 30.0;
pub(crate) const HEADING_WIDTH: f32 = 62.0;
const MIN_COLUMN: f32 = 40.0;
pub(crate) const NEUTRAL: Color32 = Color32::from_rgb(34, 40, 49);
const DOWN: Color32 = Color32::from_rgb(214, 62, 58);
const UP: Color32 = Color32::from_rgb(52, 168, 92);

/// Neutral at no change, full red at -20% and below, full green at +20% and above.
pub fn change_colour(percent: f64) -> Color32 {
    let strength = (percent.abs() / FULL_COLOUR_PERCENT).clamp(0.0, 1.0) as f32;
    let toward = if percent < 0.0 { DOWN } else { UP };
    let mix =
        |from: u8, to: u8| (f32::from(from) + (f32::from(to) - f32::from(from)) * strength) as u8;
    Color32::from_rgb(
        mix(NEUTRAL.r(), toward.r()),
        mix(NEUTRAL.g(), toward.g()),
        mix(NEUTRAL.b(), toward.b()),
    )
}

fn signed(percent: f64) -> String {
    format!("{percent:+.1}%")
}

pub fn screen(app: &mut App, ui: &mut egui::Ui) {
    ui.heading("Review table changes");
    // An answer from the ECU to what was applied as it went.
    app.take_fetched();
    let connected = app.live.status() == crate::live::Status::Connected;
    // With no log open, a live connection is the only data there is.
    if connected && app.log.is_none() {
        app.review_live = true;
    }
    let live = app.review_live && app.loaded.is_some() && app.refresh_live_log();
    if connected || app.live_log.is_some() {
        source_picker(app, ui, connected, live);
    }
    if !live {
        body(app, ui);
        return;
    }
    apply_as_it_goes(app, ui);
    earlier_sessions(app, ui);
    // The rest of the screen reads `app.log`; lend it the live data.
    std::mem::swap(&mut app.log, &mut app.live_log);
    body(app, ui);
    std::mem::swap(&mut app.log, &mut app.live_log);
    app.auto_step();
    // Keep whatever channels the review is using, including ones just chosen.
    let knock: Vec<usize> = match (&app.live_log, app.review.knock.on) {
        (Some(log), true) => crate::review::knock_channels(log),
        _ => Vec::new(),
    };
    let used: Vec<usize> = app
        .review
        .bindings
        .values()
        .copied()
        .chain([app.review.map.channel, app.review.map.against])
        .flatten()
        .chain(knock)
        .chain(
            app.live_log
                .as_ref()
                .map(|log| app.review.also_reads(log))
                .unwrap_or_default(),
        )
        .collect();
    app.live.keep(used);
    if connected {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(500));
    }
}

/// The quick lambda, done by this screen: the tick box, what it is
/// allowed to do, the question asked before it starts, and what it is
/// doing.
fn apply_as_it_goes(app: &mut App, ui: &mut egui::Ui) {
    if !(app.can_auto() || app.auto.on || !app.auto.note.is_empty()) {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let mut ticked = app.auto.on || app.auto.asked;
        if ui
            .checkbox(&mut ticked, "Apply to the ECU as it goes")
            .on_hover_text("Each cell that has had enough readings is moved toward what lambda asks for and sent to the running ECU, a step at a time. The values are staged on the table as well, so \"Save as new file\" keeps them. Nothing is saved in the ECU itself unless the box at the end of this line is ticked.")
            .changed()
        {
            if ticked && app.can_auto() {
                app.auto.asked = true;
            } else {
                app.auto_stop_by_hand();
            }
        }
        let limits = &mut app.auto.limits;
        ui.add_space(8.0);
        ui.label(RichText::new("after").color(MUTED));
        ui.add(egui::DragValue::new(&mut limits.readings).range(5..=5000))
            .on_hover_text("Readings a cell needs since its value was last changed.");
        ui.label(RichText::new("readings  ·  at most").color(MUTED));
        ui.add(
            egui::DragValue::new(&mut limits.step)
                .speed(0.1)
                .range(0.5..=20.0)
                .suffix(" %"),
        )
        .on_hover_text("The most a cell is moved in one go.");
        ui.label(RichText::new("a go and").color(MUTED));
        ui.add(
            egui::DragValue::new(&mut limits.total)
                .speed(0.1)
                .range(1.0..=50.0)
                .suffix(" %"),
        )
        .on_hover_text("The furthest a cell may end up from where it was when this was turned on.");
        ui.label(RichText::new("in all  ·  leave alone under").color(MUTED));
        ui.add(
            egui::DragValue::new(&mut limits.least)
                .speed(0.1)
                .range(0.2..=10.0)
                .suffix(" %"),
        )
        .on_hover_text("A correction smaller than this is not written.");
        ui.checkbox(&mut limits.hold_on_warnings, "hold off while a warning is on")
            .on_hover_text("It always holds off while knock control is pulling timing, and readings during a fuel cut are never counted.");
        ui.checkbox(&mut limits.closed_loop_only, "only while closed loop is running")
            .on_hover_text("Counts a reading only while the ECU says its closed-loop fuel control is running. That leaves out a warm-up, when the engine is rich on purpose, and the moments after a throttle change that the ECU itself takes as a transient. Cells where the ECU never runs closed loop are then left alone. An ECU that does not say is not held to it.");
        ui.checkbox(&mut limits.after_throttle, "leave out readings for");
        ui.add(
            egui::DragValue::new(&mut limits.after_throttle_seconds)
                .speed(0.1)
                .range(0.2..=10.0)
                .suffix(" s"),
        )
        .on_hover_text("How long after the throttle moved quickly (more than 3 % in a third of a second) readings are left out, while the fuel on the port walls and the lambda sensor catch up.");
        ui.label(RichText::new("after the throttle moves").color(MUTED));
        ui.checkbox(&mut limits.save_when_stopped, "save in the ECU when I untick this")
            .on_hover_text("Off, nothing is saved in the ECU until you press \"Save in the ECU…\" on the Tune screen, and switching the ignition off undoes the session. On, unticking \"Apply to the ECU as it goes\" saves what the ECU then holds in its permanent memory. It never saves when it stops for any other reason.");
    });
    if app.auto.asked {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(if app.auto.limits.save_when_stopped {
                    "From here on this changes the fuel table in the running ECU by itself, from what lambda reads. It stops when you untick it, and what the ECU then holds is saved in its permanent memory."
                } else {
                    "From here on this changes the fuel table in the running ECU by itself, from what lambda reads. It stops when you untick it. Nothing is saved in the ECU."
                })
                .color(ERROR),
            );
            if ui.button("Start").clicked() {
                app.auto_start();
            }
            if ui.button("Not now").clicked() {
                app.auto.asked = false;
            }
        });
    }
    if !app.auto.note.is_empty() {
        let colour = if app.auto.on {
            crate::theme::ACCENT
        } else {
            SOFT
        };
        ui.label(RichText::new(&app.auto.note).color(colour));
    }
    if !app.error.is_empty() && (app.auto.on || !app.auto.applied.is_empty()) {
        ui.label(RichText::new(&app.error).color(ERROR));
    }
}

/// The colour of a cell on the map of what earlier sessions did.
fn standing_colour(standing: crate::memory::Standing) -> Color32 {
    use crate::memory::Standing;
    match standing {
        Standing::NeverVisited => NEUTRAL,
        Standing::StillMoving => Color32::from_rgb(112, 84, 28),
        Standing::Settled => Color32::from_rgb(28, 122, 70),
        Standing::Swinging => Color32::from_rgb(150, 52, 110),
    }
}

/// What applying as it goes did to this table in earlier sessions: a
/// switch for the map, the last few sessions, and a way to forget it.
fn earlier_sessions(app: &mut App, ui: &mut egui::Ui) {
    app.memory_now();
    if app.memory.is_empty() {
        app.memory_shown = false;
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut app.memory_shown, "Show what earlier sessions did")
            .on_hover_text("Kept for this table in this ECU each time \"Apply to the ECU as it goes\" runs: where each cell was first seen, how far it has been moved since, and whether it has settled. The lambda readings themselves are not kept: each session judges from its own. A cell changed somewhere else since (a tune loaded with the maker's software, say) starts afresh. Nothing here limits or stops anything.");
        if app.memory_shown {
            use crate::memory::Standing;
            for (standing, words) in [
                (Standing::Settled, "settled"),
                (Standing::StillMoving, "still moving"),
                (Standing::Swinging, "keeps swinging back and forth"),
                (Standing::NeverVisited, "never had enough readings"),
            ] {
                let (rect, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                ui.painter().rect_filled(rect, 0.0, standing_colour(standing));
                ui.label(RichText::new(words).small().color(MUTED));
            }
            ui.label(
                RichText::new("·  under each value: how far it is from where it was first seen, and in how many sessions it moved")
                    .small()
                    .color(MUTED),
            );
        }
        if ui
            .button("Forget these")
            .on_hover_text("Throws away what is remembered for this table in this ECU. Nothing in the tune or the ECU changes.")
            .clicked()
        {
            app.memory_forget_asked = true;
        }
    });
    if app.memory_forget_asked {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Forget what earlier sessions did to this table in this ECU?")
                    .color(ERROR),
            );
            if ui.button("Forget").clicked() {
                app.memory.forget();
                app.memory_forget_asked = false;
            }
            if ui.button("Keep").clicked() {
                app.memory_forget_asked = false;
            }
        });
    }
    if !app.memory_shown {
        return;
    }
    let log = app.memory.log();
    let range = |range: Option<(f64, f64)>, what: &str| match range {
        Some((low, high)) if (high - low).abs() < 0.5 => format!("  ·  {what} {low:.0} C"),
        Some((low, high)) => format!("  ·  {what} {low:.0} to {high:.0} C"),
        None => String::new(),
    };
    for session in log.iter().rev().take(4) {
        let cells = match session.moved {
            1 => "one cell moved".to_owned(),
            moved => format!("{moved} cells moved"),
        };
        ui.label(
            RichText::new(format!(
                "{}  ·  {cells}, the most {:.1} %{}{}",
                session.when,
                session.most,
                range(session.coolant, "coolant"),
                range(session.air, "inlet air"),
            ))
            .small()
            .color(SOFT),
        );
    }
    if log.len() > 4 {
        ui.label(
            RichText::new(format!("and {} sessions before those", log.len() - 4))
                .small()
                .color(MUTED),
        );
    }
}

/// Choose between the live connection and the opened log.
fn source_picker(app: &mut App, ui: &mut egui::Ui, connected: bool, live: bool) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Data from").color(MUTED));
        if ui
            .selectable_label(app.review_live, "Live connection")
            .clicked()
        {
            app.review_live = true;
        }
        let log = app.log.as_ref().map(|log| log.name.clone());
        if let Some(name) = log
            && ui.selectable_label(!app.review_live, name).clicked()
        {
            app.review_live = false;
        }
        if !app.review_live {
            return;
        }
        if live {
            let seconds = app.live_log.as_ref().map_or(0.0, |log| log.duration);
            let state = if connected {
                "updates every 2 seconds as you drive"
            } else {
                "the connection has ended; this is what it sent"
            };
            ui.label(
                RichText::new(format!(
                    "{} of data  ·  {state}",
                    crate::logs::clock(seconds, false)
                ))
                .color(SOFT),
            );
            if ui
                .button("Start over")
                .on_hover_text("Forgets the live data gathered so far and begins again from now.")
                .clicked()
            {
                app.restart_live_review();
            }
        } else {
            ui.label(RichText::new("Waiting for the first few seconds of data…").color(SOFT));
        }
    });
}

fn body(app: &mut App, ui: &mut egui::Ui) {
    if app.loaded.is_none() || app.log.is_none() {
        ui.label(
            RichText::new(
                "Open a tune and a log from the same drive. This screen then shows what each cell of the table should become, and by how much.",
            )
            .color(SOFT),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let tick = |done: bool| if done { "Loaded" } else { "Not loaded" };
            ui.label(format!("Tune: {}", tick(app.loaded.is_some())));
            if app.loaded.is_none() && ui.button("ECU setup").clicked() {
                app.mode = Mode::Setup;
            }
            ui.add_space(16.0);
            ui.label(format!("Log: {}", tick(app.log.is_some())));
            if app.log.is_none() && ui.button("Open log…").clicked() {
                crate::ui_logs::open_dialog(app);
            }
        });
        return;
    }
    app.pick_review_table();
    if std::mem::take(&mut app.review.wants_timing_table) {
        app.pick_timing_table();
    }
    if std::mem::take(&mut app.review.wants_table_back) {
        app.back_from_timing_table();
    }
    table_picker(app, ui);
    // With values applied to the ECU as it went, the review reads the
    // table as the ECU holds it.
    let Some(table) = app.reviewed_table() else {
        ui.label(RichText::new(&app.table_error).color(ERROR));
        return;
    };
    // A table the ECU's plugin cannot edit is shown in raw stored values,
    // which do not line up with a log's units. Reviewing it would mislead.
    if let ecuworkbench_core::ecu::EditPolicy::ReadOnly { reason } = &table.summary.edit {
        ui.add_space(6.0);
        ui.label(
            RichText::new(format!(
                "This table cannot be reviewed against a log yet. {reason}"
            ))
            .color(ERROR),
        );
        let missing = app.slots().iter().any(|slot| app.input(slot.key).is_none());
        if missing && ui.button("Add the missing file…").clicked() {
            app.mode = Mode::Setup;
        }
        return;
    }
    let plane = app.plane;
    if let Some(log) = app.log.as_mut() {
        app.review.guess(log, &table);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Show").color(MUTED));
            let review = &mut app.review;
            let now = (
                review.coverage,
                review.knock.on,
                review.map.on,
                review.compared.on,
            );
            let mut pick = |ui: &mut egui::Ui, mode: (bool, bool, bool, bool), label: &str, hint: &str| {
                if ui.selectable_label(now == mode, label).on_hover_text(hint).clicked() {
                    (
                        review.coverage,
                        review.knock.on,
                        review.map.on,
                        review.compared.on,
                    ) = mode;
                    // Values typed for one kind of change are not for another.
                    if now.1 != mode.1 {
                        review.edits.clear();
                    }
                    review.wants_timing_table = mode.1 && !now.1;
                    review.wants_table_back = now.1 && !mode.1;
                }
            };
            pick(
                ui,
                (false, false, false, false),
                "Fuel changes",
                "What the lambda readings say each cell should become.",
            );
            pick(
                ui,
                (true, false, false, false),
                "Coverage",
                "Which cells have enough readings for a suggestion and which still need more. With a live connection it fills in as you drive.",
            );
            pick(
                ui,
                (false, true, false, false),
                "Knock",
                "For an ignition timing table: where knock control pulled timing, how much to take out of the table so it no longer has to. It only ever suggests less timing.",
            );
            pick(
                ui,
                (false, false, true, false),
                "A channel on the table",
                "Lays any one log channel over the table: knock, ignition timing, an exhaust temperature, or how far a channel was from its aim. Nothing in the tune changes.",
            );
            pick(
                ui,
                (false, false, false, true),
                "Did it work?",
                "Sets the open log against the kept ones, cell by cell: how far lambda was from its aim on the drive before a change and on the drive after. Keep the log from before, then open the one from after. Nothing in the tune changes.",
            );
            ui.add_space(16.0);
            let hidden = &mut app.review.hide_setup;
            let words = if *hidden {
                "Show channels and settings"
            } else {
                "Hide channels and settings"
            };
            if ui
                .button(words)
                .on_hover_text("Puts the channel pickers and settings away, or brings them back, to give the table more room.")
                .clicked()
            {
                *hidden = !*hidden;
            }
            if !app.review.map.on {
                ui.add_space(16.0);
                kept_logs(app.review_live, &mut app.review, log, &mut app.message, ui);
            }
        });
        // A table with a single row or column has no channel for that side.
        let shape = table.shape();
        let fits = |role: &Role| match role {
            Role::Across => shape[0] > 1,
            Role::Down => shape[1] > 1,
            _ => true,
        };
        let axes: Vec<Role> = [Role::Across, Role::Down]
            .into_iter()
            .filter(fits)
            .collect();
        let shown = !app.review.hide_setup;
        if app.review.map.on {
            if shown {
                channels(&mut app.review, log, &table, &axes, ui);
            }
            app.review.refresh_map(log, &table);
        } else if app.review.compared.on {
            if shown {
                let roles: Vec<Role> = Role::ALL.into_iter().filter(fits).collect();
                channels(&mut app.review, log, &table, &roles, ui);
                let normalised = crate::review::lambda_is_normalised(log, &app.review.bindings);
                if settings(&mut app.review, normalised, ui) {
                    app.review.measure_delay(log);
                }
            }
            app.review.refresh_compared(log, &table);
        } else if app.review.knock.on {
            if shown {
                channels(&mut app.review, log, &table, &axes, ui);
                knock_settings(&mut app.review, ui);
            }
            let unit = table.summary.unit.to_lowercase();
            if !(unit.contains("deg") || unit.contains('°')) {
                ui.label(
                    RichText::new(format!(
                        "This table is in \"{}\", not degrees. The knock review takes degrees of timing out of a table, so it is meant for an ignition timing table.",
                        table.summary.unit
                    ))
                    .color(crate::theme::ACCENT),
                );
            }
            app.review.refresh_knock(log, &table);
        } else {
            if shown {
                let roles: Vec<Role> = Role::ALL.into_iter().filter(fits).collect();
                channels(&mut app.review, log, &table, &roles, ui);
                let normalised = crate::review::lambda_is_normalised(log, &app.review.bindings);
                if settings(&mut app.review, normalised, ui) {
                    app.review.measure_delay(log);
                }
            }
            app.review.refresh(log, &table);
        }
    }
    if app.review.map.on {
        if !app.review.map.problem.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new(&app.review.map.problem).color(ERROR));
            return;
        }
        egui::ScrollArea::both()
            .id_salt("review-map")
            .auto_shrink([false, false])
            .show(ui, |ui| map_grid(app, ui, &table, plane));
        return;
    }
    if app.review.compared.on {
        if !app.review.compared.problem.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new(&app.review.compared.problem).color(ERROR));
            return;
        }
        egui::ScrollArea::both()
            .id_salt("review-after")
            .auto_shrink([false, false])
            .show(ui, |ui| crate::ui_after::grid(app, ui, &table, plane));
        return;
    }
    let problem = if app.review.knock.on {
        &app.review.knock.problem
    } else {
        &app.review.outcome.problem
    };
    if !problem.is_empty() {
        ui.add_space(6.0);
        ui.label(RichText::new(problem).color(ERROR));
        return;
    }
    summary(app, ui, &table, plane);
    if !app.error.is_empty() {
        ui.label(RichText::new(&app.error).color(ERROR));
    }
    if app.review.coverage {
        let (enough, some) = app.review.covered();
        let needed = app.review.settings.minimum_samples.max(1);
        let cells = table.shape()[0] * table.shape()[1];
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{enough} of {cells} cells have {needed} readings or more. {some} more have fewer."
                ))
                .color(TEXT),
            );
            for (colour, words) in [
                (covered_colour(0, needed), "none"),
                (covered_colour(1, needed), "not enough yet"),
                (covered_colour(needed, needed), "enough"),
                (covered_colour(needed * 10, needed), "plenty"),
            ] {
                let (swatch, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                ui.painter().rect_filled(swatch, 2.0, colour);
                ui.label(RichText::new(words).small().color(MUTED));
            }
        });
    }
    ui.horizontal(|ui| {
        if app.review.coverage {
            return;
        }
        legend(ui, app.review.knock.on);
        ui.add_space(12.0);
        ui.checkbox(&mut app.review.show_readings, "Show readings per cell")
            .on_hover_text(
                "How many log readings are behind each suggestion. More readings, more trust.",
            );
    });
    egui::ScrollArea::both()
        .id_salt("review")
        .auto_shrink([false, false])
        .show(ui, |ui| grid(app, ui, &table, plane));
}

/// The logs kept to be counted with the open one, and the way to keep it,
/// added to the line the caller is laying out.
fn kept_logs(
    live: bool,
    review: &mut crate::review::Review,
    log: &mut crate::logs::LogView,
    message: &mut String,
    ui: &mut egui::Ui,
) {
    let already = review.pool.iter().any(|kept| kept.name == log.name);
    if !review.pool.is_empty() {
        let names: Vec<String> = review
            .pool
            .iter()
            .map(|kept| {
                format!(
                    "{} ({})",
                    kept.name,
                    crate::logs::clock(kept.seconds, false)
                )
            })
            .collect();
        let also = match (review.compared.on, already) {
            (true, _) => "Before",
            (false, true) => "Counting",
            (false, false) => "Also counting",
        };
        ui.label(RichText::new(format!("{also}  {}", names.join(",  "))).color(TEXT))
            .on_hover_text(
                "Readings from these logs are counted together with the open one, cell by cell, with the same settings.",
            );
    }
    if ui
        .add_enabled(!already && !live, egui::Button::new(if review.compared.on {
            "Keep this log as the drive before"
        } else {
            "Keep this log's readings"
        }))
        .on_hover_text(
            "Remembers what this log has for this table. Open another log from another drive and the two are counted together, so more cells get enough readings. Keep as many as you like.",
        )
        .on_disabled_hover_text(if live {
            "Live data is always counted; this is for opened logs."
        } else {
            "This log is already kept."
        })
        .clicked()
        && review.keep_log(log)
    {
        *message = format!(
            "Kept {}. Open another log and it will be counted along with it.",
            log.name
        );
    }
    if !review.pool.is_empty()
        && ui
            .button("Forget kept logs")
            .on_hover_text("Goes back to counting the open log alone.")
            .clicked()
    {
        review.pool.clear();
    }
}

/// What the knock review reads and how much it takes out.
fn knock_settings(review: &mut crate::review::Review, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Readings needed per cell").color(MUTED));
        ui.add(egui::DragValue::new(&mut review.settings.minimum_samples).range(1..=1000));
        ui.add_space(10.0);
        ui.label(RichText::new("Take out").color(MUTED));
        ui.selectable_value(&mut review.knock.biggest, false, "the average pulled")
            .on_hover_text(
                "The average of what knock control was pulling while the engine was in the cell, counting the times it pulled nothing.",
            );
        ui.selectable_value(&mut review.knock.biggest, true, "the most pulled")
            .on_hover_text("The most knock control ever pulled in the cell. The cautious choice.");
        ui.add_space(10.0);
        let count = review.knock.channels.len();
        ui.label(
            RichText::new(format!(
                "Read from {count} knock channel{}, the worst cylinder at each moment.",
                if count == 1 { "" } else { "s" }
            ))
            .small()
            .color(MUTED),
        )
        .on_hover_text(review.knock.channels.join("\n"));
    });
}

fn table_picker(app: &mut App, ui: &mut egui::Ui) {
    let tables: Vec<_> = app
        .loaded
        .iter()
        .flat_map(|loaded| loaded.tables.iter())
        .filter(|table| !table.single)
        .map(|table| (table.id.clone(), crate::model::full_name(table)))
        .collect();
    let current = app
        .summary()
        .map(crate::model::full_name)
        .unwrap_or_else(|| "Choose a table".to_owned());
    let mut chosen = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Table").color(MUTED));
        egui::ComboBox::from_id_salt("review-table")
            .selected_text(current)
            .width(300.0)
            .show_ui(ui, |ui| {
                for (id, name) in &tables {
                    if ui
                        .selectable_label(app.selected.as_ref() == Some(id), name)
                        .clicked()
                    {
                        chosen = Some(id.clone());
                    }
                }
            });
        if let Some(log) = &app.log {
            ui.label(RichText::new(format!("against  {}", log.name)).color(SOFT));
        }
    });
    if let Some(id) = chosen {
        app.select_table(id);
    }
}

fn channels(
    review: &mut crate::review::Review,
    log: &crate::logs::LogView,
    table: &Table,
    roles: &[Role],
    ui: &mut egui::Ui,
) {
    let axis = |role: AxisRole| {
        table
            .axes
            .iter()
            .find(|axis| axis.role == role)
            .map(|axis| axis.name.clone())
            .unwrap_or_default()
    };
    let map = review.map.on;
    ui.horizontal_wrapped(|ui| {
        for role in roles.iter().copied() {
            let bound = review.bindings.get(&role).copied().flatten();
            let label = match role {
                Role::Across | Role::Down => {
                    let (side, role) = match role {
                        Role::Across => ("Across", AxisRole::X),
                        _ => ("Down", AxisRole::Y),
                    };
                    match axis(role) {
                        name if name.trim().is_empty() => side.to_owned(),
                        name => format!("{side} ({name})"),
                    }
                }
                _ => role.label().to_owned(),
            };
            let text = match bound.and_then(|index| log.channels.get(index)) {
                Some(channel) if channel.unit.is_empty() => channel.name.clone(),
                Some(channel) => format!("{} [{}]", channel.name, channel.unit),
                None if role.required() => "Choose…".to_owned(),
                None => "None".to_owned(),
            };
            // A fixed block each, so a long channel name cannot squeeze the
            // ones after it.
            let short: String = if text.chars().count() > 23 {
                text.chars().take(22).chain(['…']).collect()
            } else {
                text.clone()
            };
            ui.allocate_ui_with_layout(
                vec2(216.0, 50.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    let colour = if bound.is_none() && role.required() {
                        ERROR
                    } else {
                        MUTED
                    };
                    ui.label(RichText::new(label).small().color(colour))
                        .on_hover_text(role.hint());
                    egui::ComboBox::from_id_salt(("review-channel", role))
                        .selected_text(short)
                        .width(200.0)
                        .show_ui(ui, |ui| {
                            if !role.required()
                                && ui.selectable_label(bound.is_none(), "None").clicked()
                            {
                                review.bindings.insert(role, None);
                            }
                            for (index, channel) in log.channels.iter().enumerate() {
                                if ui
                                    .selectable_label(bound == Some(index), &channel.name)
                                    .clicked()
                                {
                                    review.bindings.insert(role, Some(index));
                                }
                            }
                        })
                        .response
                        .on_hover_text(text);
                },
            );
        }
        if map {
            map_pickers(review, log, ui);
        }
    });
}

/// The channel to lay over the table, and which figure to show for it.
fn map_pickers(review: &mut crate::review::Review, log: &crate::logs::LogView, ui: &mut egui::Ui) {
    use crate::review::Statistic;
    let block =
        |ui: &mut egui::Ui, label: &str, colour: Color32, add: &mut dyn FnMut(&mut egui::Ui)| {
            ui.allocate_ui_with_layout(
                vec2(216.0, 50.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.label(RichText::new(label).small().color(colour));
                    add(ui);
                },
            );
        };
    let bound = review.map.channel;
    let text = match bound.and_then(|index| log.channels.get(index)) {
        Some(channel) if channel.unit.is_empty() => channel.name.clone(),
        Some(channel) => format!("{} [{}]", channel.name, channel.unit),
        None => "Choose…".to_owned(),
    };
    let short: String = if text.chars().count() > 23 {
        text.chars().take(22).chain(['…']).collect()
    } else {
        text.clone()
    };
    let colour = if bound.is_none() { ERROR } else { MUTED };
    block(ui, "Channel to show", colour, &mut |ui| {
        egui::ComboBox::from_id_salt("review-map-channel")
            .selected_text(&short)
            .width(200.0)
            .show_ui(ui, |ui| {
                for (index, channel) in log.channels.iter().enumerate() {
                    if ui
                        .selectable_label(bound == Some(index), &channel.name)
                        .clicked()
                    {
                        review.map.channel = Some(index);
                    }
                }
            })
            .response
            .on_hover_text(&text);
    });
    let against = review.map.against;
    let other = match against.and_then(|index| log.channels.get(index)) {
        Some(channel) if channel.unit.is_empty() => channel.name.clone(),
        Some(channel) => format!("{} [{}]", channel.name, channel.unit),
        None => "Nothing".to_owned(),
    };
    let short_other: String = if other.chars().count() > 23 {
        other.chars().take(22).chain(['…']).collect()
    } else {
        other.clone()
    };
    block(ui, "Less this channel (its aim, say)", MUTED, &mut |ui| {
        egui::ComboBox::from_id_salt("review-map-against")
            .selected_text(&short_other)
            .width(200.0)
            .show_ui(ui, |ui| {
                if ui.selectable_label(against.is_none(), "Nothing").clicked() {
                    review.map.against = None;
                }
                for (index, channel) in log.channels.iter().enumerate() {
                    if ui
                        .selectable_label(against == Some(index), &channel.name)
                        .clicked()
                    {
                        review.map.against = Some(index);
                    }
                }
            })
            .response
            .on_hover_text(
                "Choose a second channel to see how far the first was from it: boost pressure less boost aim, fuel pressure less its aim.",
            );
    });
    if review.map.against.is_some() {
        block(ui, "Shown as", MUTED, &mut |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut review.map.percent, false, "the difference");
                ui.selectable_value(&mut review.map.percent, true, "a percentage");
            });
        });
    }
    block(ui, "Figure in each cell", MUTED, &mut |ui| {
        egui::ComboBox::from_id_salt("review-map-figure")
            .selected_text(review.map.statistic.label())
            .width(200.0)
            .show_ui(ui, |ui| {
                for statistic in Statistic::ALL {
                    ui.selectable_value(&mut review.map.statistic, statistic, statistic.label());
                }
            });
    });
}

/// A figure with its sign, short enough for a cell: fewer decimals as it
/// grows, and a plain nought for nothing either way.
fn with_sign(figure: f64, decimals: usize) -> String {
    let decimals = match figure.abs() {
        size if size >= 100.0 => 0,
        size if size >= 10.0 => decimals.min(1),
        _ => decimals,
    };
    let text = format!("{figure:+.decimals$}");
    if text[1..].chars().all(|digit| digit == '0' || digit == '.') {
        text[1..].to_owned()
    } else {
        text
    }
}

/// A read-only grid: the chosen channel's figure in each cell the engine
/// visited, coloured from the lowest to the highest, with the tune's own
/// value underneath.
fn map_grid(app: &mut App, ui: &mut egui::Ui, table: &Table, plane: u64) {
    use crate::review::Statistic;
    let map = &app.review.map;
    let statistic = map.statistic;
    let (low, high) = map.range().unwrap_or((0.0, 1.0));
    // With a second channel taken away the colours run either side of
    // nothing, so a cell that was on it is the green in the middle
    // whichever way the rest of the log leaned.
    let about_nothing = map.against.is_some() && statistic != Statistic::Readings;
    let (low, high) = match map.reach() {
        Some(reach) if about_nothing => (-reach, reach),
        _ => (low, high),
    };
    let largest = low.abs().max(high.abs());
    let span = (high - low).max(f64::MIN_POSITIVE);
    let decimals = match statistic {
        Statistic::Readings => 0,
        _ if largest >= 100.0 => 0,
        _ if largest >= 10.0 => 1,
        _ => 2,
    };
    let (name, unit) = map
        .channel
        .and_then(|index| app.log.as_ref()?.channels.get(index))
        .map(|channel| (channel.name.clone(), channel.unit.clone()))
        .unwrap_or_default();
    // With a second channel taken away, say so, and in what.
    let (name, unit) = match map
        .against
        .and_then(|index| app.log.as_ref()?.channels.get(index))
    {
        Some(other) if map.percent => (format!("{name} over {}", other.name), "%".to_owned()),
        Some(other) => (format!("{name} less {}", other.name), unit),
        None => (name, unit),
    };
    let readings: usize = map.cells.values().map(|cell| cell.readings).sum();
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "{name}: {} readings over {} cells.",
                readings,
                map.cells.len()
            ))
            .color(TEXT),
        );
        ui.add_space(12.0);
        ui.label(
            RichText::new(format!("{low:.decimals$}"))
                .small()
                .color(MUTED),
        );
        let (bar, _) = ui.allocate_exact_size(vec2(220.0, 10.0), Sense::hover());
        let steps = 44;
        for step in 0..steps {
            let width = bar.width() / steps as f32;
            ui.painter().rect_filled(
                Rect::from_min_size(
                    pos2(bar.left() + width * step as f32, bar.top()),
                    vec2(width + 0.5, bar.height()),
                ),
                0.0,
                crate::theme::heat(step as f32 / (steps - 1) as f32),
            );
        }
        ui.label(
            RichText::new(if about_nothing {
                format!("{high:+.decimals$} {unit}")
            } else {
                format!("{high:.decimals$} {unit}")
            })
            .small()
            .color(MUTED),
        );
        ui.add_space(12.0);
        ui.label(
            RichText::new(if about_nothing {
                "Green is on it, blue under, red over. Small figures are the tune's own values."
            } else {
                "Small figures are the tune's own values. Grey cells were never visited."
            })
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
    let place_of = |index: usize, line: usize, width: f32| {
        Rect::from_min_size(
            pos2(rect.left() + index as f32, rect.top() + row * line as f32),
            vec2(width - 1.0, row - 1.0),
        )
    };
    for index in 0..columns {
        let heading =
            place_of(0, 0, column).translate(vec2(HEADING_WIDTH + column * index as f32, 0.0));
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
        let heading = place_of(0, line + 1, HEADING_WIDTH);
        painter.rect_filled(heading, 0.0, CONTROL);
        painter.text(
            heading.right_center() - vec2(5.0, 0.0),
            Align2::RIGHT_CENTER,
            y_labels.get(*stored as usize).cloned().unwrap_or_default(),
            font.clone(),
            TEXT,
        );
        for index in 0..columns {
            let area = place_of(0, line + 1, column)
                .translate(vec2(HEADING_WIDTH + column * index as f32, 0.0));
            let tune = table
                .cell([index as u64, *stored, plane])
                .map(|cell| cell.text.clone())
                .unwrap_or_default();
            match map.cells.get(&[index as u64, *stored]) {
                Some(cell) => {
                    let figure = cell.figure(statistic);
                    let fraction = if high > low {
                        (figure - low) / span
                    } else {
                        0.5
                    };
                    painter.rect_filled(area, 0.0, crate::theme::heat(fraction as f32));
                    painter.text(
                        pos2(area.right() - 5.0, area.top() + 2.0),
                        Align2::RIGHT_TOP,
                        if about_nothing {
                            with_sign(figure, decimals)
                        } else {
                            format!("{figure:.decimals$}")
                        },
                        font.clone(),
                        crate::theme::INK,
                    );
                    painter.text(
                        pos2(area.right() - 5.0, area.bottom() - 2.0),
                        Align2::RIGHT_BOTTOM,
                        tune,
                        small.clone(),
                        crate::theme::INK,
                    );
                }
                None => {
                    painter.rect_filled(area, 0.0, NEUTRAL);
                    painter.text(
                        pos2(area.right() - 5.0, area.bottom() - 2.0),
                        Align2::RIGHT_BOTTOM,
                        tune,
                        small.clone(),
                        MUTED,
                    );
                }
            }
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
    match map.cells.get(&[site[0], site[1]]) {
        Some(cell) => lines.push(format!(
            "{name}: average {:.3}, lowest {:.3}, highest {:.3} {unit}, from {} readings.",
            cell.average, cell.low, cell.high, cell.readings
        )),
        None => lines.push("The engine was never here in this log.".to_owned()),
    }
    response.on_hover_text_at_pointer(lines.join("\n"));
}

/// The review's settings, flowing along as many lines as the window
/// needs. Returns true when the tuner asked for the lambda delay to be
/// measured from the log.
fn settings(review: &mut crate::review::Review, normalised: bool, ui: &mut egui::Ui) -> bool {
    let bound = |role: Role| review.bindings.get(&role).copied().flatten().is_some();
    let (aim, coolant, trim, can_measure) = (
        bound(Role::Aim),
        bound(Role::Coolant),
        bound(Role::Trim),
        bound(Role::FuelCut),
    );
    let mut measure = false;
    ui.horizontal_wrapped(|ui| {
        let settings = &mut review.settings;
        ui.label(RichText::new("Use lambda from").color(MUTED));
        ui.add(
            egui::DragValue::new(&mut settings.lambda_low)
                .speed(0.01)
                .range(0.3..=1.0),
        );
        ui.label(RichText::new("to").color(MUTED));
        ui.add(
            egui::DragValue::new(&mut settings.lambda_high)
                .speed(0.01)
                .range(1.0..=2.0),
        );
        ui.add_space(10.0);
        ui.label(RichText::new("Readings needed per cell").color(MUTED));
        ui.add(egui::DragValue::new(&mut settings.minimum_samples).range(1..=1000));
        ui.add_space(10.0);
        ui.label(RichText::new("Settled in the cell for").color(MUTED))
            .on_hover_text(
                "Readings taken while the engine is passing through a cell are left out.",
            );
        ui.add(
            egui::DragValue::new(&mut settings.settle_seconds)
                .speed(0.05)
                .range(0.0..=5.0)
                .suffix(" s"),
        );
        ui.add_space(10.0);
        ui.label(RichText::new("After a fuel cut, wait").color(MUTED))
            .on_hover_text(
                "Readings are left out while fuel is cut and for this long afterwards, while the exhaust and the lambda sensor catch up. Needs a fuel cut channel.",
            );
        ui.add(
            egui::DragValue::new(&mut settings.after_cut_seconds)
                .speed(0.05)
                .range(0.0..=10.0)
                .suffix(" s"),
        );
        ui.add_space(10.0);
        if !aim {
            ui.label(RichText::new("Fixed lambda aim").color(MUTED));
            ui.add(
                egui::DragValue::new(&mut settings.fixed_aim)
                    .speed(0.01)
                    .range(0.5..=1.5),
            );
            ui.add_space(10.0);
        }
        if coolant {
            ui.label(RichText::new("Coolant at least").color(MUTED));
            ui.add(egui::DragValue::new(&mut settings.coolant_minimum).range(-40.0..=150.0));
            ui.add_space(10.0);
        }
        if trim && normalised {
            ui.label(
                RichText::new("Normalised lambda already has the closed-loop trim taken out, so the trim is not counted again.")
                    .color(MUTED),
            );
        } else if trim {
            ui.checkbox(&mut settings.use_trim, "Include closed-loop trim")
                .on_hover_text("Counts the fuel the ECU was already adding or removing to hold the aim.");
        }
        ui.end_row();
        ui.checkbox(
            &mut settings.share_between_cells,
            "Share each reading between the cells around it",
        )
        .on_hover_text(
            "The ECU blends between the cells either side of where the engine is. Ticked, each reading is shared among those cells by how close the engine was to each. Unticked, it all goes to the nearest cell.",
        );
        ui.add_space(10.0);
        ui.label(RichText::new("This table holds").color(MUTED)).on_hover_text(
            "Decides how a correction is applied. An efficiency table is an amount: 5 % more fuel is the value times 1.05. A warm-up compensation is a trim: 5 % more fuel on a value of 20 is 26. The guess is from the table's name, unit and values; change it if it is wrong.",
        );
        egui::ComboBox::from_id_salt("review-holds")
            .selected_text(settings.holds.label())
            .width(250.0)
            .show_ui(ui, |ui| {
                for holds in crate::review::Holds::ALL {
                    ui.selectable_value(&mut settings.holds, holds, holds.label());
                }
            });
        ui.add_space(10.0);
        ui.label(RichText::new("Lambda delay").color(MUTED)).on_hover_text(
            "The lambda sensor reads what the engine did a moment ago. Each reading is counted against the cell, aim and trim from this long before it. Zero counts it against the moment it was read.",
        );
        ui.add(
            egui::DragValue::new(&mut settings.lambda_delay_seconds)
                .speed(0.01)
                .range(0.0..=3.0)
                .suffix(" s"),
        );
        let mut by_speed = settings.delay_at_rpm.is_some();
        if ui
            .checkbox(&mut by_speed, "shorter at higher engine speed")
            .on_hover_text(
                "Exhaust gas reaches the sensor sooner the faster the engine turns. With this ticked the delay is as set at the engine speed given, half that at twice the speed, and so on, within a quarter to four times.",
            )
            .changed()
        {
            settings.delay_at_rpm = by_speed.then_some(3000.0);
        }
        if let Some(reference) = &mut settings.delay_at_rpm {
            ui.label(RichText::new("as set at").color(MUTED));
            ui.add(
                egui::DragValue::new(reference)
                    .speed(50.0)
                    .range(500.0..=12000.0)
                    .suffix(" rpm"),
            );
        }
        ui.add_space(10.0);
        if ui
            .add_enabled(can_measure, egui::Button::new("Measure from fuel cuts"))
            .on_hover_text(
                "Times the gap between each fuel cut starting and lambda going lean, and offers the middle value.",
            )
            .on_disabled_hover_text("Needs a fuel cut channel.")
            .clicked()
        {
            measure = true;
        }
        match review.measured_delay {
            Some(Some(found)) => {
                let speed = found
                    .rpm
                    .map(|rpm| format!(" at about {} rpm", (rpm / 100.0).round() * 100.0))
                    .unwrap_or_default();
                ui.label(
                    RichText::new(format!(
                        "About {:.2} s{speed}, from {} fuel cuts.",
                        found.seconds, found.cuts
                    ))
                    .color(TEXT),
                );
                if ui
                    .button("Use it")
                    .on_hover_text("Sets the delay to this, as measured at that engine speed.")
                    .clicked()
                {
                    review.settings.lambda_delay_seconds = (found.seconds * 100.0).round() / 100.0;
                    review.settings.delay_at_rpm =
                        found.rpm.map(|rpm| (rpm / 50.0).round() * 50.0);
                }
            }
            Some(None) => {
                ui.label(
                    RichText::new("Too few fuel cuts in this data to time it.").color(MUTED),
                );
            }
            None => {}
        }
    });
    measure
}

fn summary(app: &mut App, ui: &mut egui::Ui, table: &Table, plane: u64) {
    let all = app.review.values(table, plane, &|_| true);
    let picked = app
        .review
        .values(table, plane, &|site| app.is_selected(site))
        .len();
    let changes: Vec<crate::review::Suggestion> = all
        .iter()
        .filter_map(|(site, _)| app.review.suggestion(table, *site))
        .collect();
    let outcome = &app.review.outcome;
    let knock = &app.review.knock;
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        let mut line = if knock.on {
            let readings: usize = knock.cells.values().map(|cell| cell.readings).sum();
            let pulled = knock
                .cells
                .values()
                .filter(|cell| cell.high >= crate::review::KNOCK_LEAST)
                .count();
            format!(
                "{readings} readings over {} cells; knock control pulled timing in {pulled} of them.  {} cells would change",
                knock.cells.len(),
                all.len()
            )
        } else {
            format!(
                "{} of {} lambda readings used.  {} cells would change",
                outcome.used,
                outcome.total,
                all.len()
            )
        };
        let by_amount = |a: &&crate::review::Suggestion, b: &&crate::review::Suggestion| {
            a.amount.total_cmp(&b.amount)
        };
        if let (Some(low), Some(high)) = (
            changes.iter().min_by(by_amount),
            changes.iter().max_by(by_amount),
        ) {
            line.push_str(&format!(", from {} to {}", low.label(), high.label()));
        }
        line.push('.');
        let left_out: Vec<String> = outcome
            .skipped
            .iter()
            .map(|(reason, count)| format!("{reason}: {count}"))
            .collect();
        let label = ui.label(RichText::new(line).color(TEXT));
        if !left_out.is_empty() {
            label.on_hover_text(format!("Readings left out\n{}", left_out.join("\n")));
            ui.label(
                RichText::new("Hover for what was left out.")
                    .small()
                    .color(MUTED),
            );
        }
    });
    let rough = if app.review.coverage {
        0
    } else {
        app.review.rough(table, plane).len()
    };
    if rough > 0 {
        ui.label(
            RichText::new(format!(
                "{rough} cell{} would stick out from the cells around {}, marked with a corner. Worth a look before sending.",
                if rough == 1 { "" } else { "s" },
                if rough == 1 { "it" } else { "them" },
            ))
            .color(crate::theme::ACCENT),
        )
        .on_hover_text(format!(
            "A changed cell is marked when it would sit more than {} % from the average of the cells beside it, and the change put it at least {} % further out than it was. One odd reading can do this; so can a real step in the engine.",
            crate::review::ROUGH_AT,
            crate::review::ROUGH_WORSE
        ));
    }
    let (mut send_all, mut send_picked, mut save, mut export) = (false, false, false, false);
    let (mut smooth, mut carry) = (false, false);
    let table_file = app.table_file_format();
    let tidying = !app.review.coverage;
    ui.horizontal_wrapped(|ui| {
        send_all = ui
            .add_enabled(
                !all.is_empty(),
                egui::Button::new(format!("Send to Tune tab ({})", all.len())),
            )
            .on_hover_text("Stage every change shown here in the tune and open the Tune tab")
            .clicked();
        send_picked = ui
            .add_enabled(
                picked > 0,
                egui::Button::new(format!("Send selected ({picked})")),
            )
            .on_hover_text("Stage only the cells you have selected")
            .clicked();
        save = ui
            .add_enabled(!all.is_empty(), egui::Button::new("Save tune file…"))
            .on_hover_text("Stage every change and save the tune as a new file")
            .clicked();
        if let Some((_, label, _)) = table_file {
            export = ui
                .add_enabled(!all.is_empty(), egui::Button::new("Export table file…"))
                .on_hover_text(format!("{label}: this table with every change shown here"))
                .clicked();
        }
        if tidying {
            ui.add_space(14.0);
            ui.label(RichText::new("Tidy first").color(MUTED));
            smooth = ui
                .add_enabled(rough > 0, egui::Button::new("Smooth rough cells"))
                .on_hover_text(
                    "Brings each marked cell halfway to the average of the cells beside it. Press again to bring them closer still. The results are yours to change or delete before sending.",
                )
                .on_disabled_hover_text("No cell is marked as rough.")
                .clicked();
            carry = ui
                .add_enabled(!all.is_empty(), egui::Button::new("Carry into neighbours"))
                .on_hover_text(
                    "Cells beside a changed cell that have no change of their own are given half of it, so a corrected patch does not end in a step. One cell further each press, at half strength each time.",
                )
                .clicked();
        }
    });
    if smooth {
        let count = app.review.smooth_rough(table, plane);
        app.message = format!("Smoothed {count} rough cells.");
    }
    if carry {
        let count = app.review.carry_out(table, plane);
        app.message = format!("Carried changes into {count} more cells.");
    }
    ui.label(
        RichText::new("Click or drag to select. Type a value, or right-click to adjust, before sending. Delete keeps the tune's value in a cell. Nothing is written to your original files.")
            .small()
            .color(MUTED),
    );
    if send_all || send_picked || save {
        let count = app.apply_review(send_picked);
        if count > 0 {
            app.message = format!(
                "Staged {count} reviewed values. Tweak or smooth them here, then save as a new file."
            );
            if save {
                app.mode = Mode::Review;
                crate::ui::save_dialog(app);
            }
        }
    } else if export
        && let Some((_, label, extension)) = table_file
        && let Some(path) = rfd::FileDialog::new()
            .set_title("Export the reviewed table")
            .add_filter(label, &[extension])
            .save_file()
    {
        app.export_review_table(&path);
    }
}

/// The colour of a cell on the coverage view, from how many readings it
/// has against how many are needed.
fn covered_colour(samples: usize, needed: usize) -> Color32 {
    if samples == 0 {
        return NEUTRAL;
    }
    if samples < needed {
        return Color32::from_rgb(112, 84, 28);
    }
    // Enough is a dull green, deepening up to ten times enough.
    let plenty = ((samples as f32 / needed as f32).log10()).clamp(0.0, 1.0);
    let mix =
        |from: u8, to: u8| (f32::from(from) + (f32::from(to) - f32::from(from)) * plenty) as u8;
    Color32::from_rgb(mix(34, 22), mix(96, 148), mix(62, 78))
}

fn legend(ui: &mut egui::Ui, knock: bool) {
    let (least, most) = if knock {
        (
            format!("{} deg less or more", crate::review::KNOCK_FULL_DEGREES),
            "more timing (your own values only)".to_owned(),
        )
    } else {
        ("-20% or more".to_owned(), "+20% or more".to_owned())
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(least).small().color(MUTED));
        let (rect, _) = ui.allocate_exact_size(vec2(220.0, 10.0), Sense::hover());
        let steps = 44;
        for step in 0..steps {
            let percent = (step as f64 / (steps - 1) as f64 * 2.0 - 1.0) * FULL_COLOUR_PERCENT;
            let width = rect.width() / steps as f32;
            ui.painter().rect_filled(
                Rect::from_min_size(
                    pos2(rect.left() + width * step as f32, rect.top()),
                    vec2(width + 0.5, rect.height()),
                ),
                0.0,
                change_colour(percent),
            );
        }
        ui.label(RichText::new(most).small().color(MUTED));
        ui.add_space(12.0);
        ui.label(
            RichText::new("Grey cells stay as they are. Each coloured cell shows its new value and the change.")
                .small()
                .color(MUTED),
        );
    });
}

fn grid(app: &mut App, ui: &mut egui::Ui, table: &Table, plane: u64) {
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
        .map(|cell| cell.text.chars().count())
        .chain(x_labels.iter().map(|label| label.chars().count()))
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
    let small = FontId::proportional(10.5);
    let rough = if app.review.coverage {
        BTreeMap::new()
    } else {
        app.review.rough(table, plane)
    };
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
            let Some(cell) = table.cell(site) else {
                continue;
            };
            let area = cell_rect(index, line);
            if app.memory_shown {
                let now = cell.text.trim().parse().unwrap_or(f64::NAN);
                let standing = app.memory.standing(site, now);
                painter.rect_filled(area, 0.0, standing_colour(standing));
                let known = app.memory.known(site, now);
                painter.text(
                    pos2(area.right() - 5.0, area.top() + 2.0),
                    Align2::RIGHT_TOP,
                    &cell.text,
                    font.clone(),
                    if known.is_some() {
                        Color32::WHITE
                    } else {
                        MUTED
                    },
                );
                if let (Some(known), Some(moved)) = (known, app.memory.moved(site, now)) {
                    painter.text(
                        pos2(area.right() - 5.0, area.bottom() - 2.0),
                        Align2::RIGHT_BOTTOM,
                        match known.sessions {
                            0 => "as found".to_owned(),
                            sessions => format!("{} in {sessions}", signed(moved)),
                        },
                        small.clone(),
                        Color32::from_rgb(232, 236, 240),
                    );
                }
                continue;
            }
            if app.review.coverage {
                let samples = app
                    .review
                    .outcome
                    .cells
                    .get(&[site[0], site[1]])
                    .map_or(0, |result| result.samples);
                let needed = app.review.settings.minimum_samples.max(1);
                painter.rect_filled(area, 0.0, covered_colour(samples, needed));
                if samples > 0 {
                    painter.text(
                        pos2(area.right() - 5.0, area.top() + 2.0),
                        Align2::RIGHT_TOP,
                        samples.to_string(),
                        font.clone(),
                        Color32::WHITE,
                    );
                }
                painter.text(
                    pos2(area.right() - 5.0, area.bottom() - 2.0),
                    Align2::RIGHT_BOTTOM,
                    &cell.text,
                    small.clone(),
                    if samples > 0 {
                        Color32::from_rgb(232, 236, 240)
                    } else {
                        MUTED
                    },
                );
                continue;
            }
            match app.review.suggestion(table, site) {
                Some(suggestion) => {
                    painter.rect_filled(area, 0.0, change_colour(suggestion.change_percent));
                    painter.text(
                        pos2(area.right() - 5.0, area.top() + 2.0),
                        Align2::RIGHT_TOP,
                        &suggestion.text,
                        font.clone(),
                        Color32::WHITE,
                    );
                    painter.text(
                        pos2(area.right() - 5.0, area.bottom() - 2.0),
                        Align2::RIGHT_BOTTOM,
                        if app.review.show_readings {
                            format!("{} read", suggestion.samples)
                        } else {
                            suggestion.label()
                        },
                        small.clone(),
                        Color32::from_rgb(232, 236, 240),
                    );
                }
                None => {
                    painter.rect_filled(area, 0.0, NEUTRAL);
                    painter.text(
                        area.right_center() - vec2(5.0, 0.0),
                        Align2::RIGHT_CENTER,
                        &cell.text,
                        font.clone(),
                        MUTED,
                    );
                }
            }
            if rough.contains_key(&[site[0], site[1]]) {
                // Would stick out from its neighbours.
                let corner = area.left_bottom();
                painter.add(egui::Shape::convex_polygon(
                    vec![corner, corner - vec2(0.0, 11.0), corner + vec2(11.0, 0.0)],
                    crate::theme::ACCENT,
                    Stroke::NONE,
                ));
            }
            if app.review.is_edited(site) {
                // The tuner's own value, not the log's.
                let dot = area.left_top() + vec2(6.0, 6.0);
                painter.circle_filled(dot, 3.5, Color32::WHITE);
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
    // Bring the changed cells into view when a new result arrives.
    if std::mem::take(&mut app.review.fresh) {
        let mut changed: Option<Rect> = None;
        for (line, stored) in order.iter().enumerate() {
            for index in 0..columns {
                if app
                    .review
                    .suggestion(table, [index as u64, *stored, plane])
                    .is_some()
                {
                    let area = cell_rect(index, line);
                    changed = Some(changed.map_or(area, |all| all.union(area)));
                }
            }
        }
        if let Some(changed) = changed {
            ui.scroll_to_rect(changed, Some(egui::Align::Max));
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
    // Where the engine is right now, when the review is running live.
    if app.review_live
        && let Some(point) = app.live.table_point(table)
        && let (Some((_, place_x)), Some((_, place_y))) = (point.x, point.y)
    {
        // A place counted in stored rows, turned into a place on screen
        // whichever way up the rows are drawn.
        let line_of = |stored: u64| order.iter().position(|row| *row == stored);
        let (low, high) = (place_y.floor(), place_y.ceil());
        if let (Some(from), Some(to)) = (line_of(low as u64), line_of(high as u64)) {
            let line = from as f64 + (to as f64 - from as f64) * (place_y - low);
            let at = pos2(
                rect.left() + HEADING_WIDTH + column * (place_x as f32 + 0.5),
                rect.top() + ROW * (line as f32 + 1.5),
            );
            painter.circle_stroke(at, 9.0, Stroke::new(3.0, crate::theme::INK));
            painter.circle_stroke(at, 9.0, Stroke::new(1.5, Color32::WHITE));
        }
    }
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, LINE), StrokeKind::Outside);
    ui.data_mut(|data| {
        data.insert_temp(
            egui::Id::unique("review-geometry"),
            [rect.left() + HEADING_WIDTH, rect.top() + ROW, column, ROW],
        )
    });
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
        if ui.button("Back to the log's suggestion").clicked() {
            app.review_back_to_suggested();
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
    {
        let cell = [site[0], site[1]];
        let old = table
            .cell(site)
            .map(|cell| cell.text.clone())
            .unwrap_or_default();
        let mut lines = vec![place(table, site)];
        let suggestion = app.review.suggestion(table, site);
        let needed = app.review.settings.minimum_samples.max(1);
        // What the data says about this cell, and how many readings say it.
        let (readings, saying) = if app.review.knock.on {
            match app.review.knock.cells.get(&cell) {
                Some(pulled) => (
                    pulled.readings,
                    format!(
                        "Knock control pulled {:.2} deg on average and {:.2} deg at most.",
                        pulled.average, pulled.high
                    ),
                ),
                None => (0, String::new()),
            }
        } else {
            match app.review.outcome.cells.get(&cell) {
                Some(result) => (
                    result.samples,
                    format!(
                        "Lambda averaged {:.3} against an aim of {:.3}.",
                        result.lambda, result.aim
                    ),
                ),
                None => (0, String::new()),
            }
        };
        match &suggestion {
            Some(suggestion) if app.review.is_edited(site) => lines.push(format!(
                "Tune {old}, set to {} ({}). Your own value, not the log's.",
                suggestion.text,
                suggestion.label()
            )),
            Some(suggestion) => lines.push(format!(
                "Tune {old}, suggested {} ({})",
                suggestion.text,
                suggestion.label()
            )),
            None => lines.push(format!("Tune {old}.")),
        }
        lines.push(match readings {
            0 => "The engine never settled here in this data.".to_owned(),
            few if few < needed && suggestion.is_none() => {
                format!("Only {few} readings, so no suggestion. {saying}")
            }
            count => format!("{count} readings. {saying}"),
        });
        if let Some((after, before)) = rough.get(&[site[0], site[1]]) {
            lines.push(format!(
                "Would sit {} from the cells beside it; it sits {} now.",
                signed(*after),
                signed(*before)
            ));
        }
        response.on_hover_text_at_pointer(lines.join("\n"));
    }
}
