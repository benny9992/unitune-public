//! The Logs screen's extra panels: the pulls found in a log, the power
//! estimate's settings, and the same reading in several places side by
//! side.

use eframe::egui::{self, Align2, FontId, Rect, RichText, Sense, Stroke, pos2, vec2};

use crate::{
    logs::{LogView, clock},
    logtools::{Figure, PowerSettings, Pull, SpeedFrom},
    theme::{ACCENT, CONTROL, LINE, MUTED, SOFT, TEXT},
};

/// What the tuner asked of a pull in the list.
pub enum PullAsk {
    Show(usize),
    Keep(usize),
}

/// The pulls found in the log, one to a line. Nothing when they have not
/// been asked for.
pub fn pulls(log: &LogView, ui: &mut egui::Ui) -> Option<PullAsk> {
    let found: &Vec<Pull> = log.pulls.as_ref()?;
    let mut ask = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Pulls").strong().color(TEXT));
        let summary = match found.len() {
            0 => "None found in this log.".to_owned(),
            1 => "1 found.".to_owned(),
            count => format!("{count} found."),
        };
        ui.label(RichText::new(summary).color(MUTED));
        let how = match found.first() {
            Some(pull) if !pull.wide_open => {
                "This log has no throttle channel, so these are its long, quick climbs in engine speed."
            }
            Some(_) => {
                "Throttle wide open with engine speed climbing, split at each gear change. Click one to show it."
            }
            None => "A pull is the throttle wide open while engine speed climbs 1,000 rpm or more.",
        };
        ui.label(RichText::new(how).small().color(MUTED));
    });
    egui::ScrollArea::vertical()
        .id_salt("pulls")
        .max_height(150.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for (index, pull) in found.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(clock(pull.from, false))
                            .monospace()
                            .small()
                            .color(MUTED),
                    );
                    let words = RichText::new(pull.words()).color(TEXT);
                    if ui
                        .add(egui::Label::new(words).sense(Sense::click()))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        ask = Some(PullAsk::Show(index));
                    }
                    if ui
                        .small_button("Keep")
                        .on_hover_text(
                            "Shows this pull and keeps it, to lay another over with Compare runs.",
                        )
                        .clicked()
                    {
                        ask = Some(PullAsk::Keep(index));
                    }
                });
            }
        });
    ui.add_space(4.0);
    ask
}

/// The power estimate's settings. Returns true when the tuner asks for
/// the estimate to be worked out.
pub fn power(settings: &mut PowerSettings, ui: &mut egui::Ui) -> bool {
    let mut go = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Power estimate").strong().color(TEXT));
        ui.label(RichText::new("Car's mass with driver").color(MUTED));
        ui.add(
            egui::DragValue::new(&mut settings.mass)
                .speed(5.0)
                .range(100.0..=10_000.0)
                .suffix(" kg"),
        );
        ui.add_space(8.0);
        ui.label(RichText::new("Drag area").color(MUTED)).on_hover_text(
            "Drag coefficient times frontal area. About 0.6 to 0.8 for most road cars. Nought leaves the air out.",
        );
        ui.add(
            egui::DragValue::new(&mut settings.drag_area)
                .speed(0.01)
                .range(0.0..=5.0)
                .suffix(" m\u{b2}"),
        );
        ui.add_space(8.0);
        ui.label(RichText::new("Speed from").color(MUTED));
        let from_engine = matches!(settings.speed_from, SpeedFrom::PerThousand(_));
        if ui
            .selectable_label(!from_engine, "the log's vehicle speed")
            .clicked()
        {
            settings.speed_from = SpeedFrom::Channel;
        }
        if ui
            .selectable_label(from_engine, "engine speed")
            .on_hover_text(
                "For a log with no vehicle speed, or one that reads wrong. Right for one gear only.",
            )
            .clicked()
            && !from_engine
        {
            settings.speed_from = SpeedFrom::PerThousand(30.0);
        }
        if let SpeedFrom::PerThousand(per_thousand) = &mut settings.speed_from {
            ui.label(RichText::new("at").color(MUTED));
            ui.add(
                egui::DragValue::new(per_thousand)
                    .speed(0.1)
                    .range(1.0..=200.0)
                    .suffix(" km/h per 1,000 rpm"),
            )
            .on_hover_text("In the gear the pull was made in.");
        }
        ui.add_space(8.0);
        go = ui
            .button("Work it out")
            .on_hover_text(
                "Adds Estimated Wheel Power and Estimated Torque to this log as two channels. They can be graphed, kept as a run and compared like any other.",
            )
            .clicked();
    });
    ui.label(
        RichText::new("Rough. It is worked out from how fast the car gains speed, so a slope, a headwind, wheelspin or a wrong mass all change it. Good for comparing one pull with another on the same stretch of road. Not a number to quote.")
            .small()
            .color(MUTED),
    );
    ui.add_space(4.0);
    go
}

/// The colour of a bar that is not the highest.
const BAR: egui::Color32 = egui::Color32::from_rgb(91, 160, 214);

/// A scale that takes in `low` to `high` and counts in round steps: where
/// it starts, where it ends, and the step.
fn round_scale(low: f32, high: f32) -> (f32, f32, f32) {
    let span = (high - low).max(f32::EPSILON);
    let rough = span / 4.0;
    let size = 10f32.powf(rough.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|times| times * size)
        .find(|step| *step >= rough)
        .unwrap_or(size * 10.0);
    let bottom = (low / step).floor() * step;
    let mut top = (high / step).ceil() * step;
    if top <= high {
        top += step;
    }
    (bottom, top, step)
}

/// The same reading in several places, one bar each, over the time shown.
pub fn side_by_side(log: &mut LogView, ui: &mut egui::Ui, height: f32) {
    let families = crate::logtools::families(log);
    if families.is_empty() {
        ui.add_space(20.0);
        ui.label(
            RichText::new("This log has no channels that are the same thing in several places, such as one for each cylinder.")
                .color(MUTED),
        );
        ui.allocate_space(vec2(ui.available_width(), (height - 44.0).max(0.0)));
        return;
    }
    let chosen = log
        .side
        .family
        .as_ref()
        .and_then(|title| families.iter().position(|family| family.title == *title))
        .unwrap_or(0);
    let family = families[chosen].clone();
    let before = ui.cursor().top();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Show").color(MUTED));
        egui::ComboBox::from_id_salt("side-family")
            .selected_text(format!("{} ({})", family.title, family.members.len()))
            .width(320.0)
            .show_ui(ui, |ui| {
                for one in &families {
                    let words = format!("{} ({})", one.title, one.members.len());
                    if ui
                        .selectable_label(one.title == family.title, words)
                        .clicked()
                    {
                        log.side.family = Some(one.title.clone());
                    }
                }
            });
        ui.add_space(8.0);
        ui.label(RichText::new("Each bar is the").color(MUTED));
        for figure in Figure::ALL {
            ui.selectable_value(&mut log.side.figure, figure, figure.label().to_lowercase());
        }
        ui.label(
            RichText::new(
                "over the time shown. The thin line is the lowest to the highest reading.",
            )
            .small()
            .color(MUTED),
        );
    });
    let figure = log.side.figure;
    let window = log.view;
    let bars = crate::logtools::bars(log, &family, window);
    let used = ui.cursor().top() - before;
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), (height - used - 4.0).max(120.0)),
        Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, CONTROL);
    if bars.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "None of these has a reading in the time shown.",
            FontId::proportional(14.0),
            MUTED,
        );
        return;
    }
    let lowest = bars.iter().map(|bar| bar.low).fold(f32::INFINITY, f32::min);
    let highest = bars
        .iter()
        .map(|bar| bar.high)
        .fold(f32::NEG_INFINITY, f32::max);
    // Bars stand on nought when the readings sit near it. Readings a long
    // way from nought, such as exhaust temperatures, are drawn over their
    // own range as marks, so a bar's height is never a false comparison.
    let from_nought = lowest >= 0.0 && lowest <= highest * 0.5;
    let (bottom, top, step) = round_scale(if from_nought { 0.0 } else { lowest }, highest);
    let plot = Rect::from_min_max(
        pos2(rect.left() + 64.0, rect.top() + 36.0),
        pos2(rect.right() - 16.0, rect.bottom() - 34.0),
    );
    let height_of = |value: f32| plot.bottom() - (value - bottom) / (top - bottom) * plot.height();
    let decimals = match step {
        step if step >= 1.0 => 0,
        step if step >= 0.1 => 1,
        _ => 2,
    };
    // The figures themselves get the places their own size calls for.
    let fine = match highest.abs().max(lowest.abs()) {
        size if size >= 100.0 => 0,
        size if size >= 10.0 => 1,
        _ => 2,
    };
    let font = FontId::proportional(12.5);
    let small = FontId::proportional(11.0);
    let lines = ((top - bottom) / step).round() as usize;
    for line in 0..=lines {
        let value = bottom + step * line as f32;
        let y = height_of(value);
        painter.hline(plot.x_range(), y, Stroke::new(1.0, LINE));
        painter.text(
            pos2(plot.left() - 8.0, y),
            Align2::RIGHT_CENTER,
            format!("{value:.decimals$}"),
            font.clone(),
            MUTED,
        );
    }
    let figures: Vec<f32> = bars.iter().map(|bar| bar.figure(figure)).collect();
    let mean = figures.iter().sum::<f32>() / figures.len() as f32;
    let (least, most) = (
        figures.iter().copied().fold(f32::INFINITY, f32::min),
        figures.iter().copied().fold(f32::NEG_INFINITY, f32::max),
    );
    painter.text(
        pos2(rect.left() + 12.0, rect.top() + 8.0),
        Align2::LEFT_TOP,
        format!(
            "{}{}   {} to {}   {:.fine$} between the highest and the lowest. The dashed line is the average of them all, {mean:.fine$}.",
            family.title,
            if family.unit.is_empty() {
                String::new()
            } else {
                format!(" [{}]", family.unit)
            },
            clock(window.0, true),
            clock(window.1, true),
            most - least,
        ),
        font.clone(),
        TEXT,
    );
    // The average of them all, as a line to judge each against.
    let mean_y = height_of(mean);
    for dash in 0..((plot.width() / 10.0) as usize) {
        let x = plot.left() + dash as f32 * 10.0;
        painter.hline(x..=(x + 5.0), mean_y, Stroke::new(1.0, SOFT));
    }
    let slot = plot.width() / bars.len() as f32;
    let width = (slot * 0.56).min(90.0);
    for (place, bar) in bars.iter().enumerate() {
        let centre = plot.left() + slot * (place as f32 + 0.5);
        let value = bar.figure(figure);
        // One calm colour, and the highest of them picked out.
        let colour = if most > least && value == most {
            ACCENT
        } else {
            BAR
        };
        if from_nought {
            painter.rect_filled(
                Rect::from_min_max(
                    pos2(centre - width / 2.0, height_of(value)),
                    pos2(centre + width / 2.0, plot.bottom()),
                ),
                2.0,
                colour,
            );
        } else {
            painter.hline(
                (centre - width / 2.0)..=(centre + width / 2.0),
                height_of(value),
                Stroke::new(5.0, colour),
            );
        }
        // Lowest to highest reading in the time shown, with each end's
        // value beside it.
        painter.vline(
            centre,
            height_of(bar.high)..=height_of(bar.low),
            Stroke::new(1.5, TEXT.gamma_multiply(0.7)),
        );
        for (end, side) in [(bar.low, Align2::LEFT_TOP), (bar.high, Align2::LEFT_BOTTOM)] {
            let y = height_of(end);
            painter.hline((centre - 5.0)..=(centre + 5.0), y, Stroke::new(1.5, TEXT));
            if bar.high > bar.low {
                painter.text(
                    pos2(centre + 9.0, y),
                    side,
                    format!("{end:.decimals$}"),
                    small.clone(),
                    MUTED,
                );
            }
        }
        // The bar's own figure, clear of the thin line.
        painter.text(
            pos2(centre - 9.0, height_of(value) - 4.0),
            Align2::RIGHT_BOTTOM,
            format!("{value:.fine$}"),
            FontId::proportional(14.0),
            TEXT,
        );
        painter.text(
            pos2(centre, plot.bottom() + 8.0),
            Align2::CENTER_TOP,
            &bar.label,
            FontId::proportional(14.0),
            TEXT,
        );
    }
    painter.hline(plot.x_range(), plot.bottom(), Stroke::new(1.0, MUTED));
}
