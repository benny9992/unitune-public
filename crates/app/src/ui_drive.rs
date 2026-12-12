//! The Logs screen's drive checks: throttle stabs, starting and idling,
//! and the cylinders' exhaust temperatures side by side.

use eframe::egui::{self, RichText, Sense};

use crate::{
    drive::{BAND, MOST_TRIM},
    logs::{LogView, clock},
    theme::{ACCENT, MUTED, TEXT},
};

/// The three toggles, in a menu on the Logs toolbar. Returns what could
/// not be worked out, to show the tuner.
pub fn menu(log: &mut LogView, ui: &mut egui::Ui) -> Option<String> {
    let mut problem = None;
    let any = log.stabs.is_some() || log.start_idle.is_some() || log.balance.is_some();
    let title = if any {
        "Drive checks \u{2022}"
    } else {
        "Drive checks"
    };
    ui.menu_button(title, |ui| {
        ui.set_min_width(300.0);
        if ui
            .selectable_label(log.stabs.is_some(), "Throttle stabs")
            .on_hover_text("Finds every quick opening of the throttle and shows how far lambda swung lean or rich just after, for setting the fuel added on acceleration.")
            .clicked()
        {
            log.stabs = match log.stabs.take() {
                Some(_) => None,
                None => crate::drive::find_stabs(log)
                    .map_err(|why| problem = Some(why))
                    .ok(),
            };
            ui.close();
        }
        if ui
            .selectable_label(log.start_idle.is_some(), "Start and idle")
            .on_hover_text("How long each start cranked and what lambda did in the first 30 seconds, then how steadily the engine idled at each coolant temperature.")
            .clicked()
        {
            log.start_idle = match log.start_idle.take() {
                Some(_) => None,
                None => crate::drive::start_and_idle(log)
                    .map_err(|why| problem = Some(why))
                    .ok(),
            };
            ui.close();
        }
        if ui
            .selectable_label(log.balance.is_some(), "Cylinder balance")
            .on_hover_text("Each cylinder's exhaust temperature over the time shown, and a fuel trim for each that would pull them into line. Show a pull or a steady stretch under load first.")
            .clicked()
        {
            log.balance = match log.balance.take() {
                Some(_) => None,
                None => crate::drive::balance(log, log.view, log.balance_per)
                    .map_err(|why| problem = Some(why))
                    .ok(),
            };
            ui.close();
        }
    });
    problem
}

/// The panels for whichever checks are on. Returns a stretch of the log
/// the tuner asked to see.
pub fn panels(log: &mut LogView, ui: &mut egui::Ui) -> Option<(f64, f64)> {
    let mut show = None;
    if let Some((stabs, unit)) = &log.stabs {
        let real: Vec<_> = stabs.iter().filter(|stab| !stab.from_cut).collect();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Throttle stabs").strong().color(TEXT));
            let summary = match (stabs.len(), real.len()) {
                (0, _) => "None found in this log.".to_owned(),
                (all, 0) => format!("{all} found, all coming off a fuel cut."),
                (all, count) => {
                    let lean = real.iter().map(|stab| stab.lean).sum::<f32>() / count as f32;
                    let rich = real.iter().map(|stab| stab.rich).sum::<f32>() / count as f32;
                    format!("{all} found. On average lambda went {lean:.0} % lean and {rich:.0} % rich.")
                }
            };
            ui.label(RichText::new(summary).color(MUTED));
            let against = match stabs.first() {
                Some(stab) if !stab.against_aim => "Measured against lambda just before the throttle moved, as this log has no aim channel.",
                _ => "The throttle opening 20 % or more within half a second. Lambda is measured against its aim for 1.5 s after. Worst lean first. Click one to show it.",
            };
            ui.label(RichText::new(against).small().color(MUTED));
        });
        let mut order: Vec<usize> = (0..stabs.len()).collect();
        order.sort_by(|a, b| {
            (stabs[*a].from_cut, -stabs[*a].lean)
                .partial_cmp(&(stabs[*b].from_cut, -stabs[*b].lean))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        egui::ScrollArea::vertical()
            .id_salt("stabs")
            .max_height(130.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for index in order {
                    let stab = &stabs[index];
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(clock(stab.at, false))
                                .monospace()
                                .small()
                                .color(MUTED),
                        );
                        let colour = if stab.from_cut { MUTED } else { TEXT };
                        if ui
                            .add(
                                egui::Label::new(RichText::new(stab.words(unit)).color(colour))
                                    .sense(Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            show = Some((stab.at - 1.0, stab.at + 3.0));
                        }
                    });
                }
            });
        ui.add_space(4.0);
    }
    if let Some(found) = &log.start_idle {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Start and idle").strong().color(TEXT));
            if found.starts.is_empty() {
                ui.label(RichText::new("No start in this log: the engine was already running, or never ran.").color(MUTED));
            }
            ui.label(
                RichText::new("A lambda sensor takes a while to wake after a cold start, so read the first seconds with care. Idle is the throttle shut between 400 and 1,800 rpm, standing still when the log has a road speed.")
                    .small()
                    .color(MUTED),
            );
        });
        for start in &found.starts {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(clock(start.at, false))
                        .monospace()
                        .small()
                        .color(MUTED),
                );
                if ui
                    .add(
                        egui::Label::new(RichText::new(start.words()).color(TEXT))
                            .sense(Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    show = Some((start.at - 5.0, start.at + 30.0));
                }
            });
        }
        if found.idle.is_empty() {
            ui.label(RichText::new("No idling of three seconds or more was found.").color(MUTED));
        }
        egui::Grid::new("idle-bands")
            .spacing([18.0, 2.0])
            .show(ui, |ui| {
                if !found.idle.is_empty() {
                    for heading in [
                        "Coolant",
                        "Idled for",
                        "Engine speed",
                        "Wandered",
                        "Lambda against aim",
                    ] {
                        ui.label(RichText::new(heading).small().color(MUTED));
                    }
                    ui.end_row();
                }
                for band in &found.idle {
                    ui.label(
                        RichText::new(match band.from {
                            Some(from) => format!("{from:.0} to {:.0}", from + BAND),
                            None => "any".to_owned(),
                        })
                        .color(TEXT),
                    );
                    ui.label(RichText::new(clock(band.seconds, false)).color(TEXT));
                    ui.label(RichText::new(format!("{:.0} rpm", band.speed)).color(TEXT));
                    let colour = if band.wander >= 50.0 { ACCENT } else { TEXT };
                    ui.label(RichText::new(format!("\u{b1}{:.0} rpm", band.wander)).color(colour));
                    ui.label(
                        RichText::new(match band.lambda {
                            Some(error) if error >= 0.0 => format!("{error:.1} % lean"),
                            Some(error) => format!("{:.1} % rich", -error),
                            None => "no readings".to_owned(),
                        })
                        .color(TEXT),
                    );
                    ui.end_row();
                }
            });
        ui.add_space(4.0);
    }
    let mut again = false;
    if let Some(balance) = &log.balance {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Cylinder balance").strong().color(TEXT));
            ui.label(RichText::new(format!(
                "{} from {} to {}.",
                balance.title,
                clock(balance.window.0, false),
                clock(balance.window.1, false)
            )).color(MUTED));
            ui.label(RichText::new("One percent of fuel for every").color(MUTED));
            again |= ui
                .add(egui::DragValue::new(&mut log.balance_per).speed(0.5).range(1.0..=200.0).suffix(format!(" {}", balance.unit)))
                .on_hover_text("How much exhaust temperature you take one percent of fuel to be worth. It starts at a round 20, which is nobody's measured figure.")
                .changed();
            again |= ui
                .button("Use the time shown now")
                .on_hover_text("Works the averages out again over the stretch of the log the graphs show.")
                .clicked();
            ui.label(
                RichText::new(format!("A hotter cylinder is taken as a leaner one and given fuel. That holds under load, on the rich side of peak temperature, and not at a lean cruise. No trim over {MOST_TRIM:.0} % is suggested. Nothing in the tune changes: these are figures to enter yourself."))
                    .small()
                    .color(MUTED),
            );
        });
        egui::Grid::new("balance")
            .spacing([18.0, 2.0])
            .show(ui, |ui| {
                for heading in ["Cylinder", "Average", "Against the rest", "Fuel trim"] {
                    ui.label(RichText::new(heading).small().color(MUTED));
                }
                ui.end_row();
                for cylinder in &balance.cylinders {
                    ui.label(RichText::new(&cylinder.label).color(TEXT));
                    ui.label(
                        RichText::new(format!("{:.0} {}", cylinder.average, balance.unit))
                            .color(TEXT),
                    );
                    ui.label(RichText::new(format!("{:+.0}", cylinder.from_mean)).color(TEXT));
                    let colour = if cylinder.trim.abs() >= MOST_TRIM {
                        ACCENT
                    } else {
                        TEXT
                    };
                    ui.label(RichText::new(format!("{:+.1} %", cylinder.trim)).color(colour));
                    ui.end_row();
                }
            });
        ui.add_space(4.0);
    }
    if again {
        match crate::drive::balance(log, log.view, log.balance_per) {
            Ok(balance) => log.balance = Some(balance),
            Err(_) => log.balance = None,
        }
    }
    show
}
