//! The Limits screen: every warning and limit in the tune on one page,
//! and whether each is switched on.

use eframe::egui::{self, RichText, Sense, Stroke};

use crate::{
    limits::{Group, State},
    model::{App, Mode},
    theme::{ACCENT, GOOD, LINE, MUTED, SOFT, TEXT},
};

/// A group with more settings than this leaves out the ones that are off.
const LONG: usize = 10;

pub fn screen(app: &mut App, ui: &mut egui::Ui) {
    ui.heading("Limits and warnings");
    if app.loaded.is_none() {
        ui.label(
            RichText::new("Open a tune to see its limits and warnings on one page.").color(SOFT),
        );
        if ui.button("ECU setup").clicked() {
            app.mode = Mode::Setup;
        }
        return;
    }
    app.refresh_limits();
    let count = |warning: bool, state: Option<State>| {
        app.limits
            .iter()
            .filter(|group| {
                group.warning == warning && state.is_none_or(|state| group.state == state)
            })
            .count()
    };
    if app.limits.is_empty() {
        ui.label(
            RichText::new("Nothing in this tune is named as a warning, a protection, a limit or a cut. unitune finds them by name, so an ECU that calls them something else will show none here.")
                .color(SOFT),
        );
        return;
    }
    ui.label(
        RichText::new(format!(
            "{} warnings: {} on, {} off.   {} limits, {} of them switched off.   Found by what each setting is called. Click any value to open it on the Tune screen.",
            count(true, None),
            count(true, Some(State::On)),
            count(true, Some(State::Off)),
            count(false, None),
            count(false, Some(State::Off)),
        ))
        .color(SOFT),
    );
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.limits_query)
                .hint_text("Find…")
                .desired_width(220.0),
        );
        ui.checkbox(&mut app.limits_only_off, "Only what is switched off");
    });
    ui.add_space(4.0);
    let query = app.limits_query.trim().to_lowercase();
    let only_off = app.limits_only_off;
    let wanted = |group: &Group| {
        (!only_off || group.state == State::Off)
            && (query.is_empty()
                || group.title.to_lowercase().contains(&query)
                || group
                    .lines
                    .iter()
                    .any(|line| line.label.to_lowercase().contains(&query)))
    };
    let mut open = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (warning, heading) in [(true, "Warnings and protections"), (false, "Limits and cuts")] {
                let groups: Vec<&Group> = app
                    .limits
                    .iter()
                    .filter(|group| group.warning == warning && wanted(group))
                    .collect();
                if groups.is_empty() {
                    continue;
                }
                ui.add_space(6.0);
                ui.label(RichText::new(heading).size(12.0).strong().color(MUTED));
                for group in groups {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        // No switch of its own: a blank the same width.
                        let (words, colour, edge) = match group.state {
                            State::On => ("ON ", GOOD, LINE),
                            State::Off => ("OFF", ACCENT, LINE),
                            State::Unknown => ("   ", MUTED, egui::Color32::TRANSPARENT),
                        };
                        egui::Frame::new()
                            .stroke(Stroke::new(1.0, edge))
                            .corner_radius(3)
                            .inner_margin(egui::Margin::symmetric(6, 1))
                            .show(ui, |ui| {
                                ui.label(RichText::new(words).small().monospace().color(colour));
                            })
                            .response
                            .on_hover_text(match group.state {
                                State::On => "Its own mode or enable setting says it is on.",
                                State::Off => "Its own mode or enable setting says it is off.",
                                State::Unknown => {
                                    "It has no mode or enable setting of its own here, so whether it acts depends on its values."
                                }
                            });
                        let title = RichText::new(&group.title).strong().color(
                            if group.state == State::Off {
                                SOFT
                            } else {
                                TEXT
                            },
                        );
                        ui.label(title);
                        // A long group is mostly a list of things that
                        // are off: say how many, and show the rest.
                        let fold = group.lines.len() > LONG;
                        let lines: Vec<_> = group
                            .lines
                            .iter()
                            .filter(|line| !(fold && line.is_off()))
                            .collect();
                        let folded = group.lines.len() - lines.len();
                        for (place, line) in lines.iter().enumerate() {
                            let words = if line.label.is_empty() {
                                line.value.clone()
                            } else {
                                format!("{} {}", line.label, line.value)
                            };
                            let label = ui
                                .add(
                                    egui::Label::new(RichText::new(words).color(SOFT))
                                        .sense(Sense::click()),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("Open on the Tune screen");
                            if label.clicked() {
                                open = Some(line.id.clone());
                            }
                            if place + 1 < lines.len() {
                                ui.label(RichText::new("\u{b7}").color(MUTED));
                            }
                        }
                        if folded > 0 {
                            ui.label(
                                RichText::new(format!("and {folded} more that are switched off"))
                                    .color(MUTED),
                            );
                        }
                    });
                }
            }
        });
    if let Some(id) = open {
        app.select_table(id);
        app.mode = Mode::Tune;
    }
}
