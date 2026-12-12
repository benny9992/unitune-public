//! The four screens, in the owner's order: Dash (where it boots), Drag,
//! Tune and Settings. Drawn for the dash's 800x480 screen and scaled to
//! any other. The look follows the mockups ben picked.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Key, Pos2, Rect, RichText, Stroke, StrokeKind,
    Vec2,
};

use crate::channels::ChannelMap;
use crate::live::Live;
use crate::settings::{Settings, SpeedFrom, Warn};
use crate::units;

const BACKGROUND: Color32 = Color32::from_rgb(0x07, 0x09, 0x0c);
const TEXT: Color32 = Color32::from_rgb(0xee, 0xf2, 0xf5);
const TILE: Color32 = Color32::from_rgb(0x11, 0x16, 0x1c);
const TILE_EDGE: Color32 = Color32::from_rgb(0x1c, 0x23, 0x2b);
const PANEL: Color32 = Color32::from_rgb(0x0c, 0x10, 0x15);
const LABEL: Color32 = Color32::from_rgb(0x93, 0xa0, 0xad);
const QUIET: Color32 = Color32::from_rgb(0x7d, 0x8a, 0x96);
const TEAL: Color32 = Color32::from_rgb(0x34, 0xd3, 0xbf);
const AMBER: Color32 = Color32::from_rgb(0xff, 0xb5, 0x47);
const RED: Color32 = Color32::from_rgb(0xff, 0x5a, 0x52);
const DOT: Color32 = Color32::from_rgb(0x4a, 0x55, 0x62);

pub const PAGES: [&str; 4] = ["Dash", "Drag", "Tune", "Settings"];
/// What a gauge shows: a reading in its shown unit, "out of range" for a
/// sensor the ECU says it has no reading from, or nothing.
#[derive(Debug, Clone, PartialEq)]
enum Gauge {
    Reading(f64, String),
    OutOfRange,
    Nothing,
}

impl From<Option<(f64, String)>> for Gauge {
    fn from(value: Option<(f64, String)>) -> Self {
        value.map_or(Gauge::Nothing, |(value, unit)| Gauge::Reading(value, unit))
    }
}
const DESIGN: Vec2 = Vec2::new(800.0, 480.0);
/// In a window on a PC: buttons beside the page dots that change screen,
/// for a mouse with no touch screen. Centres in the 800x480 design.
const BACK_BUTTON: Pos2 = Pos2::new(350.0, 458.0);
const NEXT_BUTTON: Pos2 = Pos2::new(536.0, 458.0);
const BUTTON_SIZE: Vec2 = Vec2::new(30.0, 22.0);
/// Where a tap counts as on one of those buttons: bigger than drawn, for a
/// finger on the car's touch screen.
const BUTTON_HIT: Vec2 = Vec2::new(72.0, 44.0);

/// Whether the dash found its touch screen when it started.
#[derive(Clone, Debug, PartialEq)]
pub enum TouchScreen {
    /// Not looked for (a PC window, or a test).
    NotChecked,
    Found(String),
    Missing,
}

/// An alarm from the settings, matched to a channel.
struct Alarm {
    words: String,
    channel: Option<usize>,
    above: bool,
    /// In the channel's recorded unit.
    limit: f64,
    /// As typed, in the unit shown.
    shown_limit: f64,
}

pub struct DashApp {
    pub map: Arc<ChannelMap>,
    pub live: Arc<Mutex<Live>>,
    pub settings: Settings,
    pub page: usize,
    /// Where the data folder is, for the boot time note.
    pub data: Option<PathBuf>,
    pub window: bool,
    pub source: String,
    slots: Vec<(String, Option<usize>)>,
    /// Each cylinder's knock level channel, by cylinder number.
    knock: Vec<(usize, usize)>,
    knock_threshold: Option<usize>,
    alarms: Vec<Alarm>,
    press: Option<(Pos2, Pos2)>,
    started: Instant,
    draws: (u32, Instant, f64),
    pub boot_seconds: Option<f64>,
    /// Which part of the Settings screen is open.
    settings_tab: usize,
    /// Why the last change could not be saved.
    save_problem: Option<String>,
    /// The settings text changed in memory when there is no data folder.
    unsaved: Option<String>,
    pub touch: TouchScreen,
    /// Looked again for a touch screen that was missing at the start.
    touch_rechecked: bool,
    wifi: crate::wifi::Wifi,
    /// The network picked on the Wi-Fi page, waiting for its password.
    wifi_pick: Option<String>,
    wifi_password: String,
    wifi_shift: bool,
    wifi_symbols: bool,
}

/// The parts of the Settings screen.
const SETTINGS_TABS: [&str; 7] = [
    "Status",
    "Engine",
    "Warnings",
    "Units",
    "Shift lights",
    "Logging",
    "Wi-Fi",
];

impl DashApp {
    pub fn new(
        map: Arc<ChannelMap>,
        live: Arc<Mutex<Live>>,
        settings: Settings,
        data: Option<PathBuf>,
        window: bool,
        source: String,
    ) -> Self {
        let slots = settings
            .slots
            .iter()
            .map(|(slot, words)| (slot.clone(), map.find(words)))
            .collect();
        let skipped = |channel: Option<usize>| {
            channel.is_some_and(|channel| {
                let name = crate::channels::words(&map.channels[channel].name);
                let has = |word: &str| name.iter().any(|part| part == word);
                (!settings.has_knock && has("knock"))
                    || (!settings.has_egt && has("exhaust") && has("temperature"))
                    || (!settings.has_fuel_temp && has("fuel") && has("temperature"))
                    || (!settings.has_ethanol && has("composition"))
            })
        };
        let alarms = settings
            .alarms
            .iter()
            .filter(|rule| !skipped(map.find(&rule.words)))
            .map(|rule| {
                let channel = map.find(&rule.words);
                let limit = channel.map_or(rule.limit, |c| map.shown[c].to_base(rule.limit));
                Alarm {
                    words: rule.words.clone(),
                    channel,
                    above: rule.above,
                    limit,
                    shown_limit: rule.limit,
                }
            })
            .collect();
        let knock = (1..=12)
            .filter_map(|cylinder| {
                let words = format!("ignition cylinder {cylinder} knock level");
                let channel = map.find(&words)?;
                (crate::channels::words(&map.channels[channel].name)
                    == crate::channels::words(&words))
                .then_some((cylinder, channel))
            })
            .collect();
        let knock_threshold = map.find("knock threshold");
        Self {
            knock,
            knock_threshold,
            map,
            live,
            settings,
            page: 0,
            data,
            window,
            source,
            slots,
            alarms,
            press: None,
            started: Instant::now(),
            draws: (0, Instant::now(), 0.0),
            boot_seconds: None,
            settings_tab: 0,
            save_problem: None,
            unsaved: None,
            touch: TouchScreen::NotChecked,
            touch_rechecked: false,
            wifi: crate::wifi::Wifi::default(),
            wifi_pick: None,
            wifi_password: String::new(),
            wifi_shift: false,
            wifi_symbols: false,
        }
    }

    /// Change one setting from the Settings screen: save it to dash.conf
    /// straight away (key off can come at any moment) and show it at once.
    fn change(&mut self, key: &str, value: &str) {
        let text = match &self.data {
            Some(data) => {
                match crate::settings::save_line(&data.join(crate::settings::FILE_NAME), key, value)
                {
                    Ok(text) => text,
                    Err(error) => {
                        self.save_problem = Some(format!("dash.conf could not be saved: {error}"));
                        return;
                    }
                }
            }
            // No data folder (tests): change the settings in memory only.
            None => crate::settings::with_line(
                self.unsaved
                    .as_deref()
                    .unwrap_or(crate::settings::DEFAULT_FILE),
                key,
                value,
            ),
        };
        self.save_problem = None;
        let mut settings = Settings::parse(&text, self.data.as_deref());
        // Set from the command line or used only at start.
        settings.dbc = self.settings.dbc.clone();
        settings.can = self.settings.can.clone();
        settings.gps = self.settings.gps.clone();
        let mut map = (*self.map).clone();
        map.set_units(&settings);
        let fresh = DashApp::new(
            Arc::new(map),
            self.live.clone(),
            settings,
            self.data.clone(),
            self.window,
            self.source.clone(),
        );
        let old = std::mem::replace(self, fresh);
        self.page = old.page;
        self.press = old.press;
        self.started = old.started;
        self.draws = old.draws;
        self.boot_seconds = old.boot_seconds;
        self.settings_tab = old.settings_tab;
        self.touch = old.touch;
        self.touch_rechecked = old.touch_rechecked;
        self.wifi = old.wifi;
        self.wifi_pick = old.wifi_pick;
        self.wifi_password = old.wifi_password;
        self.wifi_shift = old.wifi_shift;
        self.wifi_symbols = old.wifi_symbols;
        if self.data.is_none() {
            self.unsaved = Some(text);
        }
    }

    fn slot(&self, name: &str) -> Option<usize> {
        self.slots
            .iter()
            .find(|(slot, _)| slot == name)
            .and_then(|(_, channel)| *channel)
    }

    pub fn draw(&mut self, ui: &mut egui::Ui) {
        let live = self.live.lock().expect("live state").clone();
        let screen = ui.max_rect();
        let scale = (screen.width() / DESIGN.x).min(screen.height() / DESIGN.y);
        let origin = screen.center() - DESIGN * scale / 2.0;
        let canvas = Canvas { origin, scale };
        ui.painter().rect_filled(screen, 0.0, BACKGROUND);
        if !self.window {
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        }
        self.count_draw();
        self.note_boot(&live);
        // The touch driver can come up a moment after the dash; look once
        // more before saying it is missing for good.
        if self.touch == TouchScreen::Missing
            && !self.touch_rechecked
            && self.started.elapsed() > Duration::from_secs(15)
        {
            self.touch_rechecked = true;
            self.touch = touch_screen();
        }
        self.swipe(ui, &canvas, &live);
        let alarm = self.alarm(&live);
        match self.page {
            0 => self.dash(ui, &canvas, &live, alarm.as_ref()),
            1 => self.drag(ui, &canvas, &live),
            2 => self.tune(ui, &canvas, &live),
            _ => self.settings_page(ui, &canvas, &live),
        }
        if self.page == 0 && alarm.is_none() {
            self.no_can(ui, &canvas, &live);
        }
        self.status(ui, &canvas, &live);
        if alarm.is_some() {
            ui.painter().rect_stroke(
                canvas.rect(0.0, 0.0, DESIGN.x, DESIGN.y),
                0.0,
                Stroke::new(6.0 * scale, RED),
                StrokeKind::Inside,
            );
        }
    }

    fn count_draw(&mut self) {
        self.draws.0 += 1;
        let elapsed = self.draws.1.elapsed().as_secs_f64();
        if elapsed >= 1.0 {
            self.draws = (0, Instant::now(), f64::from(self.draws.0) / elapsed);
        }
    }

    /// The first time a live CAN reading is drawn, note how long it has
    /// been since Linux started, for timing boot to gauges.
    fn note_boot(&mut self, live: &Live) {
        if self.boot_seconds.is_some() || !live.any_can(self.map.can_channels) {
            return;
        }
        let since_linux = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|text| text.split_whitespace().next()?.parse::<f64>().ok());
        self.boot_seconds = Some(since_linux.unwrap_or(self.started.elapsed().as_secs_f64()));
        if let (Some(seconds), Some(folder)) = (since_linux, &self.data) {
            use std::io::Write;
            let when = live
                .utc
                .map(|utc| utc.wall().file_part())
                .unwrap_or_else(|| "no GPS time".into());
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(folder.join("boot-times.txt"))
            {
                let _ = writeln!(
                    file,
                    "{seconds:.2} s from Linux starting to live gauges ({when})"
                );
            }
        }
    }

    /// Changes screen on a sideways swipe, a tap on `<` or `>`, or an arrow
    /// key. Read from the pointer events themselves rather than the pointer
    /// state, so a quick finger swipe that starts, moves and lifts between
    /// two drawn frames still counts (a touch screen ends with the pointer
    /// gone, where a mouse stays).
    fn swipe(&mut self, ui: &egui::Ui, canvas: &Canvas, live: &Live) {
        let (events, left, right) = ui.input(|input| {
            (
                input.events.clone(),
                input.key_pressed(Key::ArrowLeft),
                input.key_pressed(Key::ArrowRight),
            )
        });
        let locked = self.page == 0
            && self.settings.lock_swipe_above.is_some_and(|limit| {
                live.fresh(self.map.gps_first)
                    .is_some_and(|speed| speed > limit)
            });
        let mut step = 0i32;
        for event in events {
            match event {
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    ..
                } => self.press = Some((pos, pos)),
                egui::Event::PointerMoved(pos) => {
                    if let Some((_, to)) = &mut self.press {
                        *to = pos;
                    }
                }
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    ..
                } => {
                    if let Some((from, to)) = self.press.take() {
                        let to = if pos == from { to } else { pos };
                        step = self.swipe_step(canvas.design(from), canvas.design(to));
                    }
                }
                _ => {}
            }
        }
        if right {
            step = 1;
        }
        if left {
            step = -1;
        }
        if step != 0 && !locked {
            self.page = (self.page as i32 + step).clamp(0, PAGES.len() as i32 - 1) as usize;
        }
    }

    /// What one press, from `from` to `to` in the 800x480 design, does: a
    /// tap on `<` or `>`, or a sideways swipe anywhere at least a fifth of
    /// the way across (left for the next screen, as on a phone).
    fn swipe_step(&self, from: Pos2, to: Pos2) -> i32 {
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        let on = |centre: Pos2| Rect::from_center_size(centre, BUTTON_HIT).contains(from);
        if dx.abs() < 12.0 && dy.abs() < 12.0 {
            if on(BACK_BUTTON) {
                return -1;
            }
            if on(NEXT_BUTTON) {
                return 1;
            }
        }
        if dx.abs() > DESIGN.x * 0.2 && dy.abs() < dx.abs() * 0.6 {
            return if dx < 0.0 { 1 } else { -1 };
        }
        0
    }

    fn alarm(&self, live: &Live) -> Option<(String, String, String)> {
        self.alarms.iter().find_map(|alarm| {
            let channel = alarm.channel?;
            let value = self.fresh(live, channel)?;
            let tripped = if alarm.above {
                value > alarm.limit
            } else {
                value < alarm.limit
            };
            tripped.then(|| {
                let shown = &self.map.shown[channel];
                (
                    self.map.channels[channel].name.to_uppercase()
                        + if alarm.above { " HIGH" } else { " LOW" },
                    reading(shown.apply(value), &shown.unit),
                    format!("Your limit: {} {}", alarm.shown_limit, shown.unit),
                )
            })
        })
    }

    /// Why no CAN channel has a value, when none has: shown on the dash
    /// screen, so a dump that did not play or a DBC that does not fit is
    /// plain to see.
    fn can_problem(&self, live: &Live) -> Option<String> {
        if live.any_can(self.map.can_channels) {
            return None;
        }
        if self.map.can_channels == 0 {
            return Some(
                self.settings
                    .problems
                    .iter()
                    .find(|problem| problem.starts_with("The DBC"))
                    .cloned()
                    .unwrap_or_else(|| "No DBC is loaded, so no CAN frame can be read.".into()),
            );
        }
        if live.frames > 0 && live.frames == live.unknown_frames {
            let (id, extended) = live.unknown_id.unwrap_or_default();
            return Some(format!(
                "{} CAN frames came, but none are in the DBC (the last was id {id:#X}{}).",
                live.frames,
                if extended { ", extended" } else { "" }
            ));
        }
        if live.frames > live.unknown_frames {
            return Some("CAN frames are coming, but the DBC reads no values from them.".into());
        }
        Some(if live.can_note.is_empty() {
            format!("Waiting for CAN frames on {}.", self.source)
        } else {
            live.can_note.clone()
        })
    }

    fn no_can(&self, ui: &egui::Ui, canvas: &Canvas, live: &Live) {
        let Some(problem) = self.can_problem(live) else {
            return;
        };
        let painter = ui.painter();
        let s = canvas.scale;
        let rect = canvas.rect(120.0, 330.0, 560.0, 98.0);
        painter.rect_filled(rect, 8.0 * s, PANEL);
        painter.rect_stroke(
            rect,
            8.0 * s,
            Stroke::new(2.0 * s, AMBER),
            StrokeKind::Inside,
        );
        painter.text(
            canvas.point(400.0, 350.0),
            Align2::CENTER_CENTER,
            "NO CAN DATA",
            FontId::proportional(16.0 * s),
            AMBER,
        );
        let galley = painter.layout(problem, FontId::proportional(14.0 * s), TEXT, 540.0 * s);
        let at = canvas.point(400.0, 392.0) - galley.size() / 2.0;
        painter.galley(at, galley, TEXT);
    }

    /// A channel's value if it came in the last two seconds and is a real
    /// reading, not the ECU's "not sent".
    fn fresh(&self, live: &Live, channel: usize) -> Option<f64> {
        live.fresh(channel)
            .filter(|value| !self.map.is_not_sent(channel, *value))
    }

    /// The road speed as chosen in the settings, its unit, and where it
    /// came from.
    fn speed(&self, live: &Live) -> (Option<(f64, String)>, &'static str) {
        let ecu = || self.value(live, "ecu speed");
        let gps = || self.value(live, "speed");
        match self.settings.speed_from {
            SpeedFrom::Gps => (gps(), "GPS"),
            SpeedFrom::Ecu => (ecu(), "ECU"),
            SpeedFrom::EcuThenGps => match ecu() {
                Some(speed) => (Some(speed), "ECU"),
                None => (gps(), "GPS"),
            },
        }
    }

    /// A place on the dash as shown: its reading, or "out of range" when
    /// the ECU sends its "not sent" value for it.
    fn gauge(&self, live: &Live, slot: &str) -> Gauge {
        match self.value(live, slot) {
            Some((value, unit)) => Gauge::Reading(value, unit),
            None => match self.slot(slot) {
                Some(channel) if live.fresh(channel).is_some() => Gauge::OutOfRange,
                _ => Gauge::Nothing,
            },
        }
    }

    /// The colour of a gauge's number from its warn line: amber, red, or
    /// the normal colour. `lambda` compares with the lambda aim.
    fn colour(&self, live: &Live, name: &str, gauge: &Gauge) -> Color32 {
        let (Gauge::Reading(value, _), Some(warn)) = (gauge, self.settings.warn(name)) else {
            return TEXT;
        };
        let from_rpm = self.settings.warn_from_rpm(name);
        if from_rpm > 0.0
            && self
                .value(live, "rpm")
                .is_none_or(|(rpm, _)| rpm < from_rpm)
        {
            return TEXT;
        }
        let value = if name == "lambda" {
            match self.value(live, "lambda aim") {
                Some((aim, _)) if aim > 0.0 => (value - aim).abs() / aim * 100.0,
                _ => return TEXT,
            }
        } else {
            *value
        };
        match warn.level(value) {
            0 => TEXT,
            1 => AMBER,
            _ => RED,
        }
    }

    fn value(&self, live: &Live, slot: &str) -> Option<(f64, String)> {
        let channel = self.slot(slot)?;
        let shown = &self.map.shown[channel];
        Some((shown.apply(self.fresh(live, channel)?), shown.unit.clone()))
    }

    fn dash(
        &self,
        ui: &egui::Ui,
        canvas: &Canvas,
        live: &Live,
        alarm: Option<&(String, String, String)>,
    ) {
        let painter = ui.painter();
        let s = canvas.scale;
        // Shift lights, engine speed bar and number.
        let rpm = self.value(live, "rpm").map(|(value, _)| value);
        let colours = [TEAL, TEAL, AMBER, RED];
        for (index, (on_at, colour)) in self.settings.shift_lights.iter().zip(colours).enumerate() {
            let lit = rpm.is_some_and(|rpm| rpm >= *on_at);
            painter.circle_filled(
                canvas.point(36.0 + index as f32 * 34.0, 30.0),
                11.0 * s,
                if lit { colour } else { DOT },
            );
        }
        let bar = canvas.rect(176.0, 16.0, 450.0, 28.0);
        painter.rect_filled(bar, 4.0 * s, TILE);
        if let Some(rpm) = rpm {
            let share = (rpm / self.settings.rpm_max).clamp(0.0, 1.0) as f32;
            let colour = if rpm >= self.settings.rpm_red {
                RED
            } else if rpm >= self.settings.shift_lights[2] {
                AMBER
            } else {
                TEAL
            };
            let mut filled = bar;
            filled.set_width(bar.width() * share);
            painter.rect_filled(filled, 4.0 * s, colour);
        }
        let red_at = bar.left()
            + bar.width() * (self.settings.rpm_red / self.settings.rpm_max).clamp(0.0, 1.0) as f32;
        painter.line_segment(
            [
                Pos2::new(red_at, bar.top() - 3.0 * s),
                Pos2::new(red_at, bar.bottom() + 3.0 * s),
            ],
            Stroke::new(2.0 * s, RED),
        );
        painter.text(
            canvas.point(784.0, 30.0),
            Align2::RIGHT_CENTER,
            rpm.map_or("—".into(), |rpm| format!("{rpm:.0}")),
            FontId::proportional(40.0 * s),
            TEXT,
        );
        painter.text(
            canvas.point(642.0, 30.0),
            Align2::LEFT_CENTER,
            "RPM",
            FontId::proportional(13.0 * s),
            LABEL,
        );

        // Left and right columns.
        let tiles_left = [
            ("WATER", "water"),
            ("OIL TEMP", "oil temp"),
            ("OIL PRESSURE", "oil pressure"),
        ];
        for (row, (label, slot)) in tiles_left.iter().enumerate() {
            let y = 72.0 + row as f32 * 104.0;
            let gauge = self.gauge(live, slot);
            let colour = self.colour(live, slot, &gauge);
            tile(
                painter,
                canvas,
                canvas.rect(16.0, y, 200.0, 92.0),
                label,
                gauge,
                colour,
                None,
            );
        }
        let lambda_aim = self
            .value(live, "lambda aim")
            .map(|(value, unit)| format!("aim {}", reading(value, &unit)));
        let lambda = self.gauge(live, "lambda");
        let colour = self.colour(live, "lambda", &lambda);
        tile(
            painter,
            canvas,
            canvas.rect(584.0, 72.0, 200.0, 92.0),
            "LAMBDA",
            lambda,
            colour,
            lambda_aim.as_deref(),
        );
        let boost = self.value(live, "boost");
        let boost_aim = self
            .value(live, "boost aim")
            .map(|(value, unit)| format!("aim {}", reading(value, &unit)));
        let boost_rect = canvas.rect(584.0, 176.0, 200.0, 92.0);
        tile(
            painter,
            canvas,
            boost_rect,
            "BOOST · MAP",
            self.gauge(live, "boost"),
            TEXT,
            boost_aim.as_deref(),
        );
        if let Some((value, _)) = boost {
            let track = Rect::from_min_size(
                boost_rect.left_bottom() + Vec2::new(12.0 * s, -10.0 * s),
                Vec2::new(boost_rect.width() - 24.0 * s, 4.0 * s),
            );
            painter.rect_filled(track, 2.0 * s, TILE_EDGE);
            let mut filled = track;
            filled.set_width(track.width() * (value / 300.0).clamp(0.0, 1.0) as f32);
            painter.rect_filled(filled, 2.0 * s, TEAL);
        }
        let intake = self.gauge(live, "intake");
        let colour = self.colour(live, "intake", &intake);
        tile(
            painter,
            canvas,
            canvas.rect(584.0, 280.0, 200.0, 92.0),
            "INTAKE",
            intake,
            colour,
            None,
        );

        // Centre: road speed, or the alarm.
        let centre = canvas.rect(228.0, 72.0, 344.0, 300.0);
        painter.rect_filled(centre, 10.0 * s, PANEL);
        if let Some((name, value, limit)) = alarm {
            painter.text(
                canvas.point(400.0, 110.0),
                Align2::CENTER_CENTER,
                name,
                FontId::proportional(22.0 * s),
                RED,
            );
            painter.text(
                canvas.point(400.0, 215.0),
                Align2::CENTER_CENTER,
                value,
                FontId::proportional(96.0 * s),
                RED,
            );
            painter.text(
                canvas.point(400.0, 320.0),
                Align2::CENTER_CENTER,
                limit,
                FontId::proportional(16.0 * s),
                LABEL,
            );
        } else {
            let (speed, from) = self.speed(live);
            let fixed = live.fix.is_some_and(|fix| fix.fix > 0);
            painter.text(
                canvas.point(400.0, 205.0),
                Align2::CENTER_CENTER,
                speed
                    .as_ref()
                    .map_or("—".into(), |(value, _)| format!("{value:.0}")),
                FontId::proportional(130.0 * s),
                TEXT,
            );
            let good = if from == "GPS" {
                fixed
            } else {
                speed.is_some()
            };
            let unit = speed.map_or("km/h".into(), |(_, unit)| unit);
            let words = if from == "GPS" && !fixed {
                format!("{unit} · no GPS fix")
            } else {
                format!("{unit} · {from}")
            };
            painter.circle_filled(
                canvas.point(338.0, 318.0),
                5.0 * s,
                if good { TEAL } else { DOT },
            );
            painter.text(
                canvas.point(350.0, 318.0),
                Align2::LEFT_CENTER,
                words,
                FontId::proportional(16.0 * s),
                LABEL,
            );
        }

        // Bottom row: fuel pressure and battery, then the hottest exhaust
        // temperature, fuel temperature, ethanol content and the highest
        // knock for the sensors the car has, sharing the row's width.
        let mut tiles: Vec<(String, Gauge, Color32)> = Vec::new();
        for (label, slot, shown) in [
            ("FUEL PRESS", "fuel pressure", true),
            ("BATTERY", "battery", true),
        ] {
            if shown {
                let gauge = self.gauge(live, slot);
                let colour = self.colour(live, slot, &gauge);
                tiles.push((label.into(), gauge, colour));
            }
        }
        if self.settings.has_egt {
            let (gauge, place) = self.hottest_egt(live);
            let label = place.map_or("EGT HOTTEST".into(), |place| {
                format!("EGT · {}", place.to_uppercase())
            });
            let colour = self.colour(live, "egt", &gauge);
            tiles.push((label, gauge, colour));
        }
        for (label, slot, shown) in [
            ("FUEL TEMP", "fuel temp", self.settings.has_fuel_temp),
            ("ETHANOL", "ethanol", self.settings.has_ethanol),
        ] {
            if shown {
                let gauge = self.gauge(live, slot);
                let colour = self.colour(live, slot, &gauge);
                tiles.push((label.into(), gauge, colour));
            }
        }
        if self.settings.has_knock {
            let (gauge, cylinder) = self.highest_knock(live);
            let label =
                cylinder.map_or("KNOCK".into(), |cylinder| format!("KNOCK · CYL {cylinder}"));
            let colour = self.colour(live, "knock", &gauge);
            tiles.push((label, gauge, colour));
        }
        let gap = 6.0;
        let width = (768.0 - gap * (tiles.len() as f32 - 1.0)) / tiles.len() as f32;
        for (index, (label, gauge, colour)) in tiles.into_iter().enumerate() {
            small_tile(
                painter,
                canvas,
                canvas.rect(16.0 + index as f32 * (width + gap), 384.0, width, 48.0),
                &label,
                gauge,
                colour,
            );
        }
    }

    /// The highest cylinder knock level as a percentage of the knock
    /// threshold (when the ECU sends one; otherwise the level as sent),
    /// and which cylinder. Out of range when the ECU sends knock channels
    /// for the engine's cylinders but none with a reading.
    fn highest_knock(&self, live: &Live) -> (Gauge, Option<usize>) {
        let threshold = self
            .knock_threshold
            .and_then(|channel| self.fresh(live, channel))
            .filter(|threshold| *threshold > 0.0);
        let cylinders: Vec<_> = self
            .knock
            .iter()
            .filter(|(cylinder, _)| *cylinder <= self.settings.cylinders)
            .collect();
        let highest = cylinders
            .iter()
            .filter_map(|(cylinder, channel)| Some((self.fresh(live, *channel)?, *cylinder)))
            .max_by(|a, b| a.0.total_cmp(&b.0));
        match highest {
            Some((level, cylinder)) => (
                Gauge::Reading(
                    threshold.map_or(level, |threshold| level / threshold * 100.0),
                    "%".into(),
                ),
                Some(cylinder),
            ),
            None if cylinders
                .iter()
                .any(|(_, channel)| live.fresh(*channel).is_some()) =>
            {
                (Gauge::OutOfRange, None)
            }
            None => (Gauge::Nothing, None),
        }
    }

    /// The hottest of the exhaust temperatures that have a value, and
    /// "cyl 4" or "bank 1". Out of range when the ECU sends exhaust
    /// temperatures but none with a reading.
    fn hottest_egt(&self, live: &Live) -> (Gauge, Option<String>) {
        let mut sent = false;
        let hottest = (1..=6)
            .filter_map(|number| {
                let channel = self.slot(&format!("egt {number}"))?;
                let name = self.map.channels[channel].name.to_lowercase();
                let bank = name.contains("bank");
                let limit = if bank {
                    self.settings.egt_banks
                } else {
                    self.settings.cylinders
                };
                if number > limit {
                    return None;
                }
                sent |= live.fresh(channel).is_some();
                let base = self.fresh(live, channel)?;
                let shown = &self.map.shown[channel];
                let place = if bank {
                    format!("bank {number}")
                } else {
                    format!("cyl {number}")
                };
                Some((base, shown.apply(base), shown.unit.clone(), place))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0));
        match hottest {
            Some((_, value, unit, place)) => (Gauge::Reading(value, unit), Some(place)),
            None if sent => (Gauge::OutOfRange, None),
            None => (Gauge::Nothing, None),
        }
    }

    fn drag(&self, ui: &egui::Ui, canvas: &Canvas, live: &Live) {
        let painter = ui.painter();
        let s = canvas.scale;
        painter.text(
            canvas.point(400.0, 70.0),
            Align2::CENTER_CENTER,
            "DRAG",
            FontId::proportional(22.0 * s),
            LABEL,
        );
        let (speed, from) = self.speed(live);
        painter.text(
            canvas.point(400.0, 210.0),
            Align2::CENTER_CENTER,
            speed
                .as_ref()
                .map_or("—".into(), |(value, _)| format!("{value:.0}")),
            FontId::proportional(130.0 * s),
            TEXT,
        );
        painter.text(
            canvas.point(400.0, 300.0),
            Align2::CENTER_CENTER,
            format!("{} · {from}", speed.map_or("km/h".into(), |(_, unit)| unit)),
            FontId::proportional(16.0 * s),
            LABEL,
        );
        painter.text(
            canvas.point(400.0, 380.0),
            Align2::CENTER_CENTER,
            "The quarter mile timer comes in a later version.",
            FontId::proportional(16.0 * s),
            QUIET,
        );
    }

    /// Live tiles of every channel with a reading, in the DBC's order.
    fn tune(&self, ui: &mut egui::Ui, canvas: &Canvas, live: &Live) {
        let s = canvas.scale;
        let area = canvas.rect(16.0, 16.0, 768.0, 412.0);
        let shown: Vec<usize> = (0..self.map.channels.len())
            .filter(|&channel| self.fresh(live, channel).is_some())
            .collect();
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        if shown.is_empty() {
            child.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                "No live channels yet.",
                FontId::proportional(18.0 * s),
                QUIET,
            );
            return;
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                let width = (area.width() - 3.0 * 10.0 * s) / 4.0;
                for row in shown.chunks(4) {
                    let (rect, _) = ui.allocate_exact_size(
                        Vec2::new(area.width(), 70.0 * s),
                        egui::Sense::hover(),
                    );
                    for (column, &channel) in row.iter().enumerate() {
                        let cell = Rect::from_min_size(
                            rect.min + Vec2::new(column as f32 * (width + 10.0 * s), 0.0),
                            Vec2::new(width, 62.0 * s),
                        );
                        let units = &self.map.shown[channel];
                        let value = self
                            .fresh(live, channel)
                            .map(|v| (units.apply(v), units.unit.clone()));
                        small_tile(
                            ui.painter(),
                            canvas,
                            cell,
                            &self.map.channels[channel].name,
                            value.into(),
                            TEXT,
                        );
                    }
                }
            });
    }

    fn settings_page(&mut self, ui: &mut egui::Ui, canvas: &Canvas, live: &Live) {
        let s = canvas.scale;
        let tabs = canvas.rect(24.0, 10.0, 752.0, 40.0);
        let mut tab_row = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(tabs)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        tab_row.spacing_mut().item_spacing.x = 6.0 * s;
        for (index, name) in SETTINGS_TABS.iter().enumerate() {
            if tab_row
                .add_sized(
                    Vec2::new(102.0, 38.0) * s,
                    chip(name, self.settings_tab == index, 15.0 * s),
                )
                .clicked()
            {
                self.settings_tab = index;
            }
        }
        let area = canvas.rect(24.0, 60.0, 752.0, 372.0);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        if let Some(problem) = &self.save_problem {
            child.label(RichText::new(problem).color(RED).size(15.0 * s));
        }
        let mut changes: Vec<(String, String)> = Vec::new();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0) * s;
                match self.settings_tab {
                    0 => self.status_rows(ui, s, live),
                    1 => self.engine_editor(ui, s, &mut changes),
                    2 => self.warn_editor(ui, s, &mut changes),
                    3 => self.unit_editor(ui, s, &mut changes),
                    4 => self.shift_editor(ui, s, &mut changes),
                    5 => self.logging_editor(ui, s, &mut changes),
                    _ => self.wifi_editor(ui, s),
                }
            });
        for (key, value) in changes {
            self.change(&key, &value);
        }
    }

    fn engine_editor(&self, ui: &mut egui::Ui, s: f32, changes: &mut Vec<(String, String)>) {
        let settings = &self.settings;
        egui::Grid::new("engine")
            .num_columns(2)
            .spacing(Vec2::new(16.0, 10.0) * s)
            .show(ui, |ui| {
                label(ui, s, "Cylinders");
                if let Some(value) =
                    stepper(ui, s, settings.cylinders as f64, 1.0, (1.0, 16.0), None)
                {
                    changes.push(("cylinders".into(), crate::settings::number(value)));
                }
                ui.end_row();
                label(ui, s, "Exhaust banks");
                if let Some(pick) = choice(ui, s, &["1", "2"], settings.egt_banks.saturating_sub(1))
                {
                    changes.push(("egt banks".into(), (pick + 1).to_string()));
                }
                ui.end_row();
                label(ui, s, "Road speed from");
                let speeds = [SpeedFrom::Gps, SpeedFrom::Ecu, SpeedFrom::EcuThenGps];
                let now = speeds.iter().position(|from| *from == settings.speed_from);
                if let Some(pick) = choice(ui, s, &["GPS", "ECU", "ECU then GPS"], now.unwrap_or(0))
                {
                    changes.push(("speed from".into(), speeds[pick].line().into()));
                }
                ui.end_row();
                for (text, key, has) in [
                    ("Knock sensing", "has knock", settings.has_knock),
                    ("Exhaust temps", "has egt", settings.has_egt),
                    ("Fuel temp sensor", "has fuel temp", settings.has_fuel_temp),
                    ("Ethanol sensor", "has ethanol", settings.has_ethanol),
                ] {
                    label(ui, s, text);
                    if let Some(pick) = choice(ui, s, &["Fitted", "Not fitted"], usize::from(!has))
                    {
                        changes.push((key.into(), if pick == 0 { "yes" } else { "no" }.into()));
                    }
                    ui.end_row();
                }
            });
        note(
            ui,
            s,
            "A sensor that is not fitted leaves its gauge off the dash and its alarms off.",
        );
    }

    fn warn_editor(&self, ui: &mut egui::Ui, s: f32, changes: &mut Vec<(String, String)>) {
        note(
            ui,
            s,
            "The number turns amber at the first level and red at the second, in the unit shown.",
        );
        egui::Grid::new("warnings")
            .num_columns(4)
            .spacing(Vec2::new(12.0, 10.0) * s)
            .show(ui, |ui| {
                for gauge in crate::settings::WARN_GAUGES {
                    let warn = self.settings.warn(gauge);
                    label(ui, s, &self.warn_title(gauge, warn));
                    if let Some(pick) = choice(ui, s, &["On", "Off"], usize::from(warn.is_none())) {
                        let value = if pick == 0 {
                            warn.or_else(|| warn_default(gauge))
                                .map_or("off".into(), |warn| warn.line())
                        } else {
                            "off".into()
                        };
                        changes.push((format!("warn {gauge}"), value));
                    }
                    match warn {
                        Some(warn) => {
                            let step = warn_step(gauge);
                            let range = (-1000.0, 10000.0);
                            if let Some(amber) =
                                stepper(ui, s, warn.amber, step, range, Some(AMBER))
                            {
                                changes
                                    .push((format!("warn {gauge}"), Warn { amber, ..warn }.line()));
                            }
                            if let Some(red) = stepper(ui, s, warn.red, step, range, Some(RED)) {
                                changes
                                    .push((format!("warn {gauge}"), Warn { red, ..warn }.line()));
                            }
                        }
                        None => {
                            ui.label(RichText::new("no colours").color(QUIET).size(15.0 * s));
                            ui.label("");
                        }
                    }
                    ui.end_row();
                    if warn.is_some() && gauge.ends_with("pressure") {
                        label(ui, s, "   only above");
                        let rpm = self.settings.warn_from_rpm(gauge);
                        let text = (rpm == 0.0).then(|| "any rpm".to_owned());
                        if let Some(rpm) =
                            stepper_text(ui, s, rpm, 250.0, (0.0, 12000.0), None, text)
                        {
                            changes.push((
                                format!("warn {gauge} from rpm"),
                                crate::settings::number(rpm),
                            ));
                        }
                        ui.label("");
                        ui.label("");
                        ui.end_row();
                    }
                }
            });
        note(
            ui,
            s,
            "Lambda is % away from the lambda aim; knock is % of the knock threshold.",
        );
    }

    /// A gauge's name on the Warnings page, with the unit its levels are
    /// in and "low" where low is bad.
    fn warn_title(&self, gauge: &str, warn: Option<Warn>) -> String {
        let unit = match gauge {
            "lambda" | "knock" => "%".to_owned(),
            "egt" => self
                .slot("egt 1")
                .map_or(String::new(), |c| self.map.shown[c].unit.clone()),
            _ => self
                .slot(gauge)
                .map_or(String::new(), |c| self.map.shown[c].unit.clone()),
        };
        let low = if warn.is_some_and(|warn| warn.low) {
            ", low"
        } else {
            ""
        };
        match unit.as_str() {
            "" => warn_label(gauge),
            unit => format!("{} ({unit}{low})", warn_label(gauge)),
        }
    }

    fn unit_editor(&self, ui: &mut egui::Ui, s: f32, changes: &mut Vec<(String, String)>) {
        let mut done = Vec::new();
        egui::Grid::new("units")
            .num_columns(2)
            .spacing(Vec2::new(16.0, 10.0) * s)
            .show(ui, |ui| {
                for (slot, words) in &self.settings.slots {
                    let Some(channel) = self.slot(slot) else {
                        continue;
                    };
                    let choices = units::choices(&self.map.channels[channel].unit);
                    if choices.is_empty() || done.contains(&channel) {
                        continue;
                    }
                    done.push(channel);
                    label(ui, s, &self.map.channels[channel].name);
                    let shown = &self.map.shown[channel].unit;
                    let now = choices.iter().position(|unit| units::same(unit, shown));
                    if let Some(pick) = choice(ui, s, choices, now.unwrap_or(usize::MAX)) {
                        changes.push((format!("unit {words}"), choices[pick].into()));
                    }
                    ui.end_row();
                }
            });
        note(
            ui,
            s,
            "Warning levels and alarms are in the unit shown, so check them after changing a unit.",
        );
    }

    fn shift_editor(&self, ui: &mut egui::Ui, s: f32, changes: &mut Vec<(String, String)>) {
        let settings = &self.settings;
        egui::Grid::new("shift")
            .num_columns(2)
            .spacing(Vec2::new(16.0, 10.0) * s)
            .show(ui, |ui| {
                for light in 0..4 {
                    label(ui, s, &format!("Light {}", light + 1));
                    let range = (0.0, settings.rpm_max);
                    if let Some(rpm) =
                        stepper(ui, s, settings.shift_lights[light], 100.0, range, None)
                    {
                        let mut lights = settings.shift_lights;
                        lights[light] = rpm;
                        let line: Vec<String> = lights
                            .iter()
                            .map(|rpm| crate::settings::number(*rpm))
                            .collect();
                        changes.push(("shift lights".into(), line.join(", ")));
                    }
                    ui.end_row();
                }
                label(ui, s, "Rev bar red from");
                if let Some(rpm) = stepper(
                    ui,
                    s,
                    settings.rpm_red,
                    100.0,
                    (0.0, settings.rpm_max),
                    None,
                ) {
                    changes.push(("rpm red".into(), crate::settings::number(rpm)));
                }
                ui.end_row();
                label(ui, s, "Rev bar top");
                if let Some(rpm) = stepper(ui, s, settings.rpm_max, 500.0, (1000.0, 20000.0), None)
                {
                    changes.push(("rpm max".into(), crate::settings::number(rpm)));
                }
                ui.end_row();
            });
        note(
            ui,
            s,
            "Engine speed each light comes on at. Shift points by gear come once the dash has gear data.",
        );
    }

    fn logging_editor(&self, ui: &mut egui::Ui, s: f32, changes: &mut Vec<(String, String)>) {
        egui::Grid::new("logging")
            .num_columns(2)
            .spacing(Vec2::new(16.0, 10.0) * s)
            .show(ui, |ui| {
                label(ui, s, "Record logs");
                if let Some(pick) =
                    choice(ui, s, &["Yes", "No"], usize::from(!self.settings.record))
                {
                    changes.push(("record".into(), if pick == 0 { "yes" } else { "no" }.into()));
                }
                ui.end_row();
            });
        note(
            ui,
            s,
            "Recording starts or stops from the next time the dash starts. The user name for Dropbox uploads comes with the upload work.",
        );
    }

    fn wifi_editor(&mut self, ui: &mut egui::Ui, s: f32) {
        let state = self.wifi.state();
        if !state.asked {
            self.wifi.refresh();
        }
        let (line, colour) = match (&state.connected, &state.address) {
            (Some(name), Some(address)) => (format!("Connected to {name} · {address}"), TEAL),
            (Some(name), None) => (format!("Connected to {name}"), TEAL),
            _ if state.ready => ("Not connected".to_owned(), LABEL),
            _ => ("Wi-Fi".to_owned(), LABEL),
        };
        ui.horizontal(|ui| {
            ui.set_min_height(40.0 * s);
            ui.label(RichText::new(line).color(colour).size(17.0 * s));
            if let Some(busy) = &state.busy {
                ui.label(RichText::new(busy).color(QUIET).size(15.0 * s));
            }
        });
        if let Some(message) = &state.message {
            ui.label(RichText::new(message).color(AMBER).size(15.0 * s));
        }
        if let Some(ssid) = self.wifi_pick.clone() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Password for {ssid}"))
                        .color(LABEL)
                        .size(15.0 * s),
                );
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0, TILE_EDGE))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_min_width(250.0 * s);
                        ui.label(
                            RichText::new(format!("{}|", self.wifi_password))
                                .monospace()
                                .size(18.0 * s)
                                .color(TEXT),
                        );
                    });
                let size = Vec2::new(110.0, 40.0) * s;
                if ui
                    .add_sized(size, chip("Connect", true, 15.0 * s))
                    .clicked()
                {
                    self.wifi.connect(&ssid, &self.wifi_password);
                    self.wifi_pick = None;
                    self.wifi_password.clear();
                }
                if ui
                    .add_sized(size, chip("Cancel", false, 15.0 * s))
                    .clicked()
                {
                    self.wifi_pick = None;
                    self.wifi_password.clear();
                }
            });
            match keyboard(ui, s, self.wifi_shift, self.wifi_symbols) {
                Some(KeyPress::Type(c)) => {
                    self.wifi_password.push(c);
                    self.wifi_shift = false;
                }
                Some(KeyPress::Back) => {
                    self.wifi_password.pop();
                }
                Some(KeyPress::Shift) => self.wifi_shift = !self.wifi_shift,
                Some(KeyPress::Symbols) => self.wifi_symbols = !self.wifi_symbols,
                None => {}
            }
            return;
        }
        if ui
            .add_enabled(
                state.busy.is_none(),
                egui::Button::new(
                    RichText::new("Look for networks")
                        .size(15.0 * s)
                        .color(TEXT),
                )
                .fill(TILE)
                .stroke(Stroke::new(1.0, TILE_EDGE))
                .corner_radius(6.0)
                .min_size(Vec2::new(200.0, 40.0) * s),
            )
            .clicked()
        {
            self.wifi.scan();
        }
        for network in &state.networks {
            let text = format!(
                "{}   {}%{}{}",
                network.ssid,
                network.signal,
                if network.secure {
                    " · locked"
                } else {
                    " · open"
                },
                if network.in_use { " · connected" } else { "" }
            );
            let tapped = ui
                .add_sized(
                    Vec2::new(520.0, 40.0) * s,
                    chip(&text, network.in_use, 15.0 * s),
                )
                .clicked();
            if tapped && !network.in_use && state.busy.is_none() {
                if network.secure {
                    self.wifi_pick = Some(network.ssid.clone());
                    self.wifi_password.clear();
                } else {
                    self.wifi.connect(&network.ssid, "");
                }
            }
        }
        note(
            ui,
            s,
            "Tap a network to join it. The dash keeps the networks it has joined and joins them again by itself. Wi-Fi can also be set in setup.txt in the dash-setup folder on the card.",
        );
    }

    fn status_rows(&self, ui: &mut egui::Ui, s: f32, live: &Live) {
        let mut rows: Vec<(String, String)> = Vec::new();
        let mut row = |label: &str, value: String| rows.push((label.to_owned(), value));
        match &self.touch {
            TouchScreen::Found(name) => row("Touch screen", name.clone()),
            TouchScreen::Missing => row(
                "Touch screen",
                "not found (arrow keys on a USB keyboard change screens)".into(),
            ),
            TouchScreen::NotChecked => {}
        }
        row("ECU profile", self.settings.profile.clone());
        let yes_no = |has: bool| if has { "yes" } else { "no" };
        row(
            "Sensors",
            format!(
                "knock {}, EGT {}, fuel temp {}, ethanol {} (has … in dash.conf)",
                yes_no(self.settings.has_knock),
                yes_no(self.settings.has_egt),
                yes_no(self.settings.has_fuel_temp),
                yes_no(self.settings.has_ethanol)
            ),
        );
        for (label, gauge) in [
            ("Water colours", "water"),
            ("Oil temp colours", "oil temp"),
            ("Fuel temp colours", "fuel temp"),
            ("Fuel press colours", "fuel pressure"),
            ("Oil press colours", "oil pressure"),
        ] {
            row(
                label,
                format!(
                    "{}{} (warn {gauge} in dash.conf)",
                    self.settings
                        .warn(gauge)
                        .map_or("off".into(), |warn| warn.to_string()),
                    match self.settings.warn_from_rpm(gauge) {
                        rpm if rpm > 0.0 => format!(", above {rpm:.0} rpm"),
                        _ => String::new(),
                    }
                ),
            );
        }
        let lights: Vec<String> = self
            .settings
            .shift_lights
            .iter()
            .map(|rpm| format!("{rpm:.0}"))
            .collect();
        row(
            "Shift lights",
            format!("{} rpm (shift lights in dash.conf)", lights.join(", ")),
        );
        row(
            "DBC",
            self.settings
                .dbc
                .as_ref()
                .map_or("none set".into(), |path| path.display().to_string()),
        );
        row(
            "Channels",
            format!(
                "{} from {} CAN messages, and {} from the GPS",
                self.map.can_channels,
                self.map.messages(),
                self.map.channels.len() - self.map.can_channels
            ),
        );
        row(
            "CAN",
            match live.bitrate {
                Some(rate) => format!("{} at {} kbit/s", self.source, rate / 1000),
                None => self.source.clone(),
            },
        );
        row(
            "Frames",
            format!(
                "{:.0} a second, {} not in the DBC",
                live.frames_per_second, live.unknown_frames
            ),
        );
        if let Some((chip, linux)) = live.missed {
            row(
                "Missed",
                format!("{chip} by the CAN chip, {linux} by Linux"),
            );
        }
        if !live.can_note.is_empty() {
            row("", live.can_note.clone());
        }
        let gps = &live.gps;
        row(
            "GPS",
            match (&self.settings.gps, gps.baud) {
                (None, _) => "off".into(),
                (Some(port), Some(baud)) => format!("{port} at {baud} baud"),
                (Some(port), None) => format!("{port}, not found yet"),
            },
        );
        if let Some(model) = &gps.model {
            row("GPS unit", model.clone());
        }
        if let Some(ten) = gps.ten_hz {
            row(
                "GPS rate",
                if ten {
                    "10 a second, accepted"
                } else {
                    "10 a second refused"
                }
                .into(),
            );
        }
        if let Some(fix) = live.fix {
            row(
                "GPS fix",
                format!(
                    "{} with {} satellites",
                    ["none", "yes", "differential"][usize::from(fix.fix.min(2))],
                    fix.satellites
                ),
            );
        }
        if !gps.note.is_empty() {
            row("", gps.note.clone());
        }
        match &live.recording {
            Some(recording) => {
                row(
                    "Recording",
                    format!("{}, {:.1} MB", recording.file, recording.bytes as f64 / 1e6),
                );
                if let Some(error) = &recording.error {
                    row("", error.clone());
                }
            }
            None => row("Recording", "off".into()),
        }
        if !live.repaired.is_empty() {
            row(
                "After a power cut",
                format!("cut back to the last seal: {}", live.repaired.join(", ")),
            );
        }
        if let Some(boot) = self.boot_seconds {
            row(
                "Boot",
                format!("{boot:.1} s from Linux starting to live gauges"),
            );
        }
        row("Screen", format!("{:.0} draws a second", self.draws.2));
        for problem in &self.settings.problems {
            row("Settings file", problem.clone());
        }
        for alarm in self.alarms.iter().filter(|alarm| alarm.channel.is_none()) {
            row("Alarm", format!("no channel found for \"{}\"", alarm.words));
        }
        row("Version", env!("CARGO_PKG_VERSION").into());
        egui::Grid::new("settings")
            .num_columns(2)
            .spacing(Vec2::new(16.0 * s, 8.0 * s))
            .show(ui, |ui| {
                for (label, value) in rows {
                    ui.label(RichText::new(label).color(LABEL).size(14.0 * s));
                    ui.label(RichText::new(value).color(TEXT).size(15.0 * s));
                    ui.end_row();
                }
            });
    }

    fn status(&self, ui: &egui::Ui, canvas: &Canvas, live: &Live) {
        let painter = ui.painter();
        let s = canvas.scale;
        let y = 458.0;
        let font = FontId::proportional(13.0 * s);
        match &live.recording {
            Some(recording) if recording.error.is_none() => {
                painter.circle_filled(canvas.point(24.0, y), 5.0 * s, RED);
                let elapsed = live.now / 1_000_000;
                painter.text(
                    canvas.point(34.0, y),
                    Align2::LEFT_CENTER,
                    format!("REC {}:{:02}", elapsed / 60, elapsed % 60),
                    font.clone(),
                    TEXT,
                );
            }
            Some(_) => {
                painter.text(
                    canvas.point(16.0, y),
                    Align2::LEFT_CENTER,
                    "NOT RECORDING",
                    font.clone(),
                    RED,
                );
            }
            None => {
                painter.text(
                    canvas.point(16.0, y),
                    Align2::LEFT_CENTER,
                    "Not recording",
                    font.clone(),
                    QUIET,
                );
            }
        }
        let gps = match (&self.settings.gps, live.fix) {
            (None, _) => "GPS off".into(),
            (Some(_), Some(fix)) if fix.fix > 0 => format!("GPS fix · {} sats", fix.satellites),
            (Some(_), _) => "GPS no fix".into(),
        };
        painter.text(
            canvas.point(130.0, y),
            Align2::LEFT_CENTER,
            gps,
            font.clone(),
            LABEL,
        );
        {
            for (centre, label, shown) in [
                (BACK_BUTTON, "<", self.page > 0),
                (NEXT_BUTTON, ">", self.page + 1 < PAGES.len()),
            ] {
                if !shown {
                    continue;
                }
                let rect = canvas.rect(
                    centre.x - BUTTON_SIZE.x / 2.0,
                    centre.y - BUTTON_SIZE.y / 2.0,
                    BUTTON_SIZE.x,
                    BUTTON_SIZE.y,
                );
                painter.rect_filled(rect, 5.0 * s, TILE);
                painter.rect_stroke(rect, 5.0 * s, Stroke::new(1.0 * s, DOT), StrokeKind::Inside);
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::proportional(15.0 * s),
                    TEXT,
                );
            }
        }
        for page in 0..PAGES.len() {
            painter.circle_filled(
                canvas.point(400.0 + (page as f32 - 1.5) * 18.0, y),
                4.0 * s,
                if page == self.page { TEXT } else { DOT },
            );
        }
        painter.text(
            canvas.point(450.0, y),
            Align2::LEFT_CENTER,
            PAGES[self.page],
            font.clone(),
            LABEL,
        );
        if self.touch == TouchScreen::Missing {
            painter.text(
                canvas.point(560.0, y),
                Align2::LEFT_CENTER,
                "No touch screen",
                font.clone(),
                AMBER,
            );
        }
        if let Some(utc) = live.utc {
            painter.text(
                canvas.point(784.0, y),
                Align2::RIGHT_CENTER,
                utc.wall().clock(),
                font,
                TEXT,
            );
        }
    }
}

impl eframe::App for DashApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
        if crate::live::stopping() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }
}

/// The 800x480 design, placed and scaled on the real screen.
struct Canvas {
    origin: Pos2,
    scale: f32,
}

impl Canvas {
    fn point(&self, x: f32, y: f32) -> Pos2 {
        self.origin + Vec2::new(x, y) * self.scale
    }
    fn rect(&self, x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect::from_min_size(self.point(x, y), Vec2::new(width, height) * self.scale)
    }
    fn design(&self, position: Pos2) -> Pos2 {
        ((position - self.origin) / self.scale).to_pos2()
    }
}

/// A reading as shown: decimals to suit the unit.
pub fn reading(value: f64, unit: &str) -> String {
    format!("{value:.*}", units::decimals(unit, value))
}

/// A touch-sized button that shows whether it is the one picked.
fn chip(text: &str, picked: bool, size: f32) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_owned()).size(size).color(if picked {
        BACKGROUND
    } else {
        TEXT
    }))
    .fill(if picked { TEAL } else { TILE })
    .stroke(Stroke::new(1.0, TILE_EDGE))
    .corner_radius(6.0)
}

/// A row's name, in line with the buttons beside it.
fn label(ui: &mut egui::Ui, s: f32, text: &str) {
    ui.horizontal(|ui| {
        ui.set_min_height(40.0 * s);
        ui.label(RichText::new(text).color(LABEL).size(15.0 * s));
    });
}

fn note(ui: &mut egui::Ui, s: f32, text: &str) {
    ui.add_space(6.0 * s);
    ui.label(RichText::new(text).color(QUIET).size(14.0 * s));
}

/// A row of touch-sized buttons; the one tapped, if it is not the one
/// already picked.
fn choice(ui: &mut egui::Ui, s: f32, options: &[&str], picked: usize) -> Option<usize> {
    let mut tapped = None;
    ui.horizontal(|ui| {
        for (index, option) in options.iter().enumerate() {
            let width = (option.chars().count() as f32 * 9.0 + 28.0).max(64.0);
            let button = chip(option, index == picked, 15.0 * s);
            if ui.add_sized(Vec2::new(width, 40.0) * s, button).clicked() && index != picked {
                tapped = Some(index);
            }
        }
    });
    tapped
}

/// A number with touch-sized − and + buttons; the new number when one is
/// tapped.
fn stepper(
    ui: &mut egui::Ui,
    s: f32,
    value: f64,
    step: f64,
    range: (f64, f64),
    colour: Option<Color32>,
) -> Option<f64> {
    stepper_text(ui, s, value, step, range, colour, None)
}

fn stepper_text(
    ui: &mut egui::Ui,
    s: f32,
    value: f64,
    step: f64,
    range: (f64, f64),
    colour: Option<Color32>,
    text: Option<String>,
) -> Option<f64> {
    let mut changed = None;
    ui.horizontal(|ui| {
        let size = Vec2::new(48.0, 40.0) * s;
        if ui.add_sized(size, chip("−", false, 20.0 * s)).clicked() {
            changed = Some(value - step);
        }
        let shown = text.unwrap_or_else(|| crate::settings::number(value));
        ui.add_sized(
            Vec2::new(76.0, 40.0) * s,
            egui::Label::new(
                RichText::new(shown)
                    .size(18.0 * s)
                    .color(colour.unwrap_or(TEXT)),
            ),
        );
        if ui.add_sized(size, chip("+", false, 20.0 * s)).clicked() {
            changed = Some(value + step);
        }
    });
    // Round away the drift of adding tenths.
    changed
        .map(|value| ((value / step).round() * step).clamp(range.0, range.1))
        .filter(|new| (new - value).abs() > f64::EPSILON)
}

/// The touch screen, from the input devices Linux lists. The official 7"
/// display's touch shows as an FT5x06 / FT5406.
pub fn touch_screen() -> TouchScreen {
    let text = std::fs::read_to_string("/proc/bus/input/devices").unwrap_or_default();
    find_touch(&text)
}

fn find_touch(devices: &str) -> TouchScreen {
    devices
        .lines()
        .filter_map(|line| line.strip_prefix("N: Name="))
        .map(|name| name.trim_matches('"'))
        .find(|name| {
            let name = name.to_lowercase();
            name.contains("touch") || name.contains("ft5")
        })
        .map_or(TouchScreen::Missing, |name| {
            TouchScreen::Found(name.to_owned())
        })
}

/// A key on the on-screen keyboard.
enum KeyPress {
    Type(char),
    Back,
    Shift,
    Symbols,
}

/// A touch keyboard for typing a password: letters, or numbers and
/// symbols.
fn keyboard(ui: &mut egui::Ui, s: f32, shift: bool, symbols: bool) -> Option<KeyPress> {
    let rows: [&str; 4] = if symbols {
        ["1234567890", "!@#$%^&*()", "-_=+[]{}\\|`", ";:'\",.<>/?~"]
    } else {
        ["1234567890", "qwertyuiop", "asdfghjkl", "zxcvbnm"]
    };
    let key = Vec2::new(62.0, 40.0) * s;
    let mut pressed = None;
    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0) * s;
    for (index, row) in rows.iter().enumerate() {
        ui.horizontal(|ui| {
            if !symbols {
                ui.add_space([0.0, 0.0, 30.0, 64.0][index] * s);
            }
            for c in row.chars() {
                let c = if shift { c.to_ascii_uppercase() } else { c };
                if ui
                    .add_sized(key, chip(&c.to_string(), false, 19.0 * s))
                    .clicked()
                {
                    pressed = Some(KeyPress::Type(c));
                }
            }
        });
    }
    ui.horizontal(|ui| {
        if !symbols
            && ui
                .add_sized(Vec2::new(100.0, 40.0) * s, chip("Shift", shift, 15.0 * s))
                .clicked()
        {
            pressed = Some(KeyPress::Shift);
        }
        let other = if symbols { "abc" } else { "123 #" };
        if ui
            .add_sized(Vec2::new(100.0, 40.0) * s, chip(other, false, 15.0 * s))
            .clicked()
        {
            pressed = Some(KeyPress::Symbols);
        }
        if ui
            .add_sized(Vec2::new(300.0, 40.0) * s, chip("space", false, 15.0 * s))
            .clicked()
        {
            pressed = Some(KeyPress::Type(' '));
        }
        if ui
            .add_sized(Vec2::new(120.0, 40.0) * s, chip("Delete", false, 15.0 * s))
            .clicked()
        {
            pressed = Some(KeyPress::Back);
        }
    });
    pressed
}

/// How a gauge is named on the Warnings page.
fn warn_label(gauge: &str) -> String {
    match gauge {
        "egt" => "EGT".into(),
        other => {
            let mut text = other.to_owned();
            text[..1].make_ascii_uppercase();
            text
        }
    }
}

/// The steps a gauge's warning levels move in.
fn warn_step(gauge: &str) -> f64 {
    match gauge {
        "battery" => 0.1,
        "egt" => 10.0,
        _ => 1.0,
    }
}

/// Levels for a gauge turned on that has none: the default file's, or a
/// starting point for the ones it leaves off.
fn warn_default(gauge: &str) -> Option<Warn> {
    Settings::default().warn(gauge).or(match gauge {
        "fuel temp" => Some(Warn {
            low: false,
            amber: 50.0,
            red: 60.0,
        }),
        "egt" => Some(Warn {
            low: false,
            amber: 850.0,
            red: 950.0,
        }),
        "ethanol" => Some(Warn {
            low: true,
            amber: 60.0,
            red: 50.0,
        }),
        _ => None,
    })
}

fn tile(
    painter: &egui::Painter,
    canvas: &Canvas,
    rect: Rect,
    label: &str,
    gauge: Gauge,
    colour: Color32,
    extra: Option<&str>,
) {
    let s = canvas.scale;
    painter.rect_filled(rect, CornerRadius::same((8.0 * s) as u8), TILE);
    painter.rect_stroke(
        rect,
        8.0 * s,
        Stroke::new(1.0 * s, TILE_EDGE),
        StrokeKind::Inside,
    );
    painter.text(
        rect.min + Vec2::new(12.0, 10.0) * s,
        Align2::LEFT_TOP,
        label,
        FontId::proportional(13.0 * s),
        LABEL,
    );
    let (text, unit, size) = match &gauge {
        Gauge::Reading(value, unit) => (reading(*value, unit), unit.clone(), 40.0),
        Gauge::OutOfRange => ("out of range".into(), String::new(), 24.0),
        Gauge::Nothing => ("—".into(), String::new(), 40.0),
    };
    let number = painter.text(
        rect.left_bottom() + Vec2::new(12.0, -14.0) * s,
        Align2::LEFT_BOTTOM,
        text,
        FontId::proportional(size * s),
        colour,
    );
    painter.text(
        Pos2::new(number.right() + 6.0 * s, number.bottom() - 6.0 * s),
        Align2::LEFT_BOTTOM,
        unit,
        FontId::proportional(13.0 * s),
        QUIET,
    );
    if let Some(extra) = extra {
        painter.text(
            rect.right_top() + Vec2::new(-12.0, 10.0) * s,
            Align2::RIGHT_TOP,
            extra,
            FontId::proportional(12.0 * s),
            QUIET,
        );
    }
}

fn small_tile(
    painter: &egui::Painter,
    canvas: &Canvas,
    rect: Rect,
    label: &str,
    gauge: Gauge,
    colour: Color32,
) {
    let s = canvas.scale;
    painter.rect_filled(rect, 8.0 * s, TILE);
    painter.rect_stroke(
        rect,
        8.0 * s,
        Stroke::new(1.0 * s, TILE_EDGE),
        StrokeKind::Inside,
    );
    painter.text(
        rect.min + Vec2::new(10.0, 7.0) * s,
        Align2::LEFT_TOP,
        label,
        FontId::proportional(10.0 * s),
        LABEL,
    );
    let text = match &gauge {
        Gauge::Reading(value, unit) => format!("{} {unit}", reading(*value, unit)),
        Gauge::OutOfRange => "out of range".into(),
        Gauge::Nothing => "—".into(),
    };
    painter.text(
        rect.left_bottom() + Vec2::new(10.0, -6.0) * s,
        Align2::LEFT_BOTTOM,
        text,
        FontId::proportional(19.0 * s),
        colour,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::tests::map;

    fn frame(
        app: &mut DashApp,
        ctx: &egui::Context,
        size: [f32; 2],
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = |events: Vec<egui::Event>| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size.into())),
            events,
            ..Default::default()
        };
        let mut warm = ctx.run_ui(input(Vec::new()), |ui| app.draw(ui));
        warm.textures_delta.clear();
        let mut output = ctx.run_ui(input(events), |ui| app.draw(ui));
        output.textures_delta.clear();
        output
    }

    fn app(values: &[(usize, f32)]) -> DashApp {
        let map = Arc::new(map());
        let mut live = Live::new(map.channels.len());
        live.now = 10_000_000;
        for &(channel, value) in values {
            live.values[channel] = value;
            live.seen[channel] = 9_900_000;
        }
        let settings = Settings::parse(crate::settings::DEFAULT_FILE, None);
        DashApp::new(
            map,
            Arc::new(Mutex::new(live)),
            settings,
            None,
            true,
            "can0".into(),
        )
    }

    #[test]
    fn every_screen_draws() {
        let ctx = egui::Context::default();
        let mut app = app(&[(0, 6200.0), (2, 92.5), (4, 400.0), (8, 87.0)]);
        for page in 0..PAGES.len() {
            app.page = page;
            assert!(
                !frame(&mut app, &ctx, [800.0, 480.0], Vec::new())
                    .shapes
                    .is_empty()
            );
        }
    }

    #[test]
    fn an_alarm_shows_in_the_shown_unit() {
        let app = app(&[(2, 117.0)]);
        let live = app.live.lock().unwrap().clone();
        let (name, value, limit) = app.alarm(&live).unwrap();
        assert_eq!(name, "COOLANT TEMPERATURE HIGH");
        assert_eq!(value, "117");
        assert_eq!(limit, "Your limit: 115 °C");
        let calm = self::app(&[(2, 90.0)]);
        let live = calm.live.lock().unwrap().clone();
        assert!(calm.alarm(&live).is_none());
    }

    #[test]
    fn a_sideways_swipe_anywhere_changes_screen() {
        let ctx = egui::Context::default();
        let mut app = app(&[]);
        let at = |x: f32, y: f32| Pos2::new(x, y);
        let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        // As a finger on the touch screen arrives: press, moves, lift, and
        // the pointer gone.
        let finger = |from: Pos2, to: Pos2| {
            let mid = from + (to - from) / 2.0;
            vec![
                vec![egui::Event::PointerMoved(from), button(from, true)],
                vec![egui::Event::PointerMoved(mid)],
                vec![egui::Event::PointerMoved(to)],
                vec![button(to, false), egui::Event::PointerGone],
            ]
        };
        let run = |app: &mut DashApp, steps: Vec<Vec<egui::Event>>| {
            for events in steps {
                frame(app, &ctx, [800.0, 480.0], events);
            }
        };
        // A thumb on a gauge, moved a little: nothing.
        run(&mut app, finger(at(300.0, 240.0), at(380.0, 250.0)));
        assert_eq!(app.page, 0);
        // Mostly up and down: nothing.
        run(&mut app, finger(at(400.0, 60.0), at(250.0, 400.0)));
        assert_eq!(app.page, 0);
        // From the middle to the left, like a phone: next screen.
        run(&mut app, finger(at(500.0, 240.0), at(250.0, 260.0)));
        assert_eq!(app.page, 1);
        // A quick flick that starts, moves and lifts in one frame.
        run(
            &mut app,
            vec![vec![
                egui::Event::PointerMoved(at(600.0, 200.0)),
                button(at(600.0, 200.0), true),
                egui::Event::PointerMoved(at(450.0, 205.0)),
                egui::Event::PointerMoved(at(300.0, 210.0)),
                button(at(300.0, 210.0), false),
                egui::Event::PointerGone,
            ]],
        );
        assert_eq!(app.page, 2);
        // To the right: back.
        run(&mut app, finger(at(200.0, 300.0), at(600.0, 280.0)));
        assert_eq!(app.page, 1);
    }

    #[test]
    fn the_buttons_beside_the_dots_change_screen() {
        let ctx = egui::Context::default();
        let mut app = app(&[]);
        let click = |at: Pos2| {
            vec![
                vec![
                    egui::Event::PointerMoved(at),
                    egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ],
                vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
            ]
        };
        for events in click(NEXT_BUTTON) {
            frame(&mut app, &ctx, [800.0, 480.0], events);
        }
        assert_eq!(app.page, 1);
        for events in click(BACK_BUTTON) {
            frame(&mut app, &ctx, [800.0, 480.0], events);
        }
        assert_eq!(app.page, 0);
        // On the car's screen too, for a finger: a tap near the button.
        app.window = false;
        for events in click(NEXT_BUTTON + Vec2::new(25.0, 15.0)) {
            frame(&mut app, &ctx, [800.0, 480.0], events);
        }
        assert_eq!(app.page, 1);
    }

    #[test]
    fn the_touch_screen_is_found_by_its_name() {
        let devices = "I: Bus=0019 Vendor=0000\nN: Name=\"vc4-hdmi\"\n\nI: Bus=0018\nN: Name=\"generic ft5x06 (79)\"\n";
        assert_eq!(
            find_touch(devices),
            TouchScreen::Found("generic ft5x06 (79)".into())
        );
        assert_eq!(find_touch("N: Name=\"vc4-hdmi\"\n"), TouchScreen::Missing);
    }

    #[test]
    fn the_wifi_keyboard_types_a_password() {
        let ctx = egui::Context::default();
        let mut app = app(&[]);
        app.page = 3;
        app.settings_tab = 6;
        app.wifi_pick = Some("Home".into());
        frame(&mut app, &ctx, [800.0, 480.0], vec![]);
        assert_eq!(app.wifi_pick.as_deref(), Some("Home"));
    }

    #[test]
    fn the_dash_says_why_there_is_no_can_data() {
        let app = app(&[]);
        app.live.lock().unwrap().can_note = "No CAN dump to play.".into();
        let live = app.live.lock().unwrap().clone();
        assert_eq!(
            app.can_problem(&live).as_deref(),
            Some("No CAN dump to play.")
        );
        {
            let mut live = app.live.lock().unwrap();
            live.frames = 40;
            live.unknown_frames = 40;
            live.unknown_id = Some((0x123, false));
        }
        let live = app.live.lock().unwrap().clone();
        assert_eq!(
            app.can_problem(&live).as_deref(),
            Some("40 CAN frames came, but none are in the DBC (the last was id 0x123).")
        );
        let with_rpm = self::app(&[(0, 6200.0)]);
        let live = with_rpm.live.lock().unwrap().clone();
        assert_eq!(with_rpm.can_problem(&live), None);
    }

    #[test]
    fn the_bottom_row_picks_the_highest_knock_and_hottest_egt() {
        let dbc: &[u8] = b"VERSION \"SYNTHETIC knock\"\n\
BO_ 1603 Knock: 8 ECU\n SG_ Ignition_Cylinder_1_Knock_Level : 7|8@0+ (1,0) [0|255] \"%\" ECU\n SG_ Ignition_Cylinder_2_Knock_Level : 15|8@0+ (1,0) [0|255] \"%\" ECU\n SG_ Ignition_Cylinder_3_Knock_Level : 23|8@0+ (1,0) [0|255] \"%\" ECU\n SG_ Knock_Threshold : 39|16@0+ (0.1,0) [0|6553.5] \"%\" ECU\n\
BO_ 1604 Exhaust: 8 ECU\n SG_ Exhaust_Temperature_Bank_1 : 7|16@0+ (1,0) [0|65535] \"C\" ECU\n SG_ Exhaust_Temperature_Bank_2 : 23|16@0+ (1,0) [0|65535] \"C\" ECU\n";
        let mut settings = Settings::parse(crate::settings::DEFAULT_FILE, None);
        settings.egt_banks = 2;
        let map = Arc::new(ChannelMap::new(
            Some(ecuworkbench_core::log::can::DbcDocument::from_bytes(dbc).unwrap()),
            &settings,
        ));
        let mut live = Live::new(map.channels.len());
        live.now = 10_000_000;
        // Cylinders 1 to 3 at 20, 45 and 30; threshold 50; banks 640 and 702.
        for (channel, value) in [
            (0, 20.0),
            (1, 45.0),
            (2, 30.0),
            (3, 50.0),
            (4, 640.0),
            (5, 702.0),
        ] {
            live.values[channel] = value;
            live.seen[channel] = 9_900_000;
        }
        let app = DashApp::new(
            map,
            Arc::new(Mutex::new(live.clone())),
            settings,
            None,
            true,
            "can0".into(),
        );
        let reading = |value: f64, unit: &str| Gauge::Reading(value, unit.into());
        assert_eq!(app.highest_knock(&live), (reading(90.0, "%"), Some(2)));
        // Knock at 90% of the threshold is amber with the default warn knock.
        assert_eq!(app.colour(&live, "knock", &reading(90.0, "%")), AMBER);
        assert_eq!(app.colour(&live, "knock", &reading(60.0, "%")), TEXT);
        let (value, place) = app.hottest_egt(&live);
        assert_eq!(
            (value, place.as_deref()),
            (reading(702.0, "°C"), Some("bank 2"))
        );
        // EGT has no colours by default.
        assert_eq!(app.colour(&live, "egt", &reading(1200.0, "°C")), TEXT);
        // All ones is the ECU's "not sent": bank 2 at 6553.5 and cylinder 2
        // at 255 drop out. Cylinder 3 is past a 2-cylinder engine.
        let mut quiet = live.clone();
        quiet.values[1] = 255.0;
        quiet.values[5] = 65535.0;
        let mut app = app;
        assert_eq!(app.highest_knock(&quiet), (reading(60.0, "%"), Some(3)));
        assert_eq!(app.hottest_egt(&quiet).0, reading(640.0, "°C"));
        app.settings.cylinders = 2;
        assert_eq!(app.highest_knock(&quiet), (reading(40.0, "%"), Some(1)));
        // One bank: bank 2 is left out even with a real reading.
        app.settings.egt_banks = 1;
        assert_eq!(app.hottest_egt(&live).0, reading(640.0, "°C"));
        // Nothing fitted: every channel comes as "not sent", shown as out of
        // range rather than as a number or a gap.
        let mut empty = live.clone();
        for channel in [0, 1, 2] {
            empty.values[channel] = 255.0;
        }
        empty.values[4] = 65535.0;
        assert_eq!(app.highest_knock(&empty), (Gauge::OutOfRange, None));
        assert_eq!(app.hottest_egt(&empty), (Gauge::OutOfRange, None));
        assert_eq!(app.colour(&empty, "egt", &Gauge::OutOfRange), TEXT);
    }

    #[test]
    fn gauges_take_their_colours_from_the_warn_lines() {
        let app = app(&[(2, 112.0), (4, 6553.5)]);
        let live = app.live.lock().unwrap().clone();
        let water = app.gauge(&live, "water");
        assert_eq!(water, Gauge::Reading(112.0, "°C".into()));
        assert_eq!(app.colour(&live, "water", &water), AMBER);
        let hot = Gauge::Reading(116.0, "°C".into());
        assert_eq!(app.colour(&live, "water", &hot), RED);
        let fine = Gauge::Reading(90.0, "°C".into());
        assert_eq!(app.colour(&live, "water", &fine), TEXT);
        // A sensor sending its "not sent" value is out of range, in the
        // normal colour.
        let oil = app.gauge(&live, "oil pressure");
        assert_eq!(oil, Gauge::OutOfRange);
        assert_eq!(app.colour(&live, "oil pressure", &oil), TEXT);
        // Low oil pressure is amber below 10 psi and red below 5, at any
        // engine speed unless "from rpm" is set.
        let mut app = app;
        let low = Gauge::Reading(8.0, "psi".into());
        assert_eq!(app.colour(&live, "oil pressure", &low), AMBER);
        let lower = Gauge::Reading(4.0, "psi".into());
        assert_eq!(app.colour(&live, "oil pressure", &lower), RED);
        app.settings.warn_rpm = vec![("oil pressure".into(), 1500.0)];
        assert_eq!(app.colour(&live, "oil pressure", &lower), TEXT);
        let mut revving = live.clone();
        revving.values[0] = 3000.0;
        revving.seen[0] = 9_900_000;
        assert_eq!(app.colour(&revving, "oil pressure", &lower), RED);
        // Lambda has no colour without an aim to compare with.
        let rich = Gauge::Reading(0.70, "λ".into());
        assert_eq!(app.colour(&live, "lambda", &rich), TEXT);
        // Fuel temp is off by default.
        assert_eq!(
            app.colour(&live, "fuel temp", &Gauge::Reading(80.0, "°C".into())),
            TEXT
        );
    }

    #[test]
    fn every_settings_tab_draws() {
        let ctx = egui::Context::default();
        let mut app = app(&[(0, 3000.0), (2, 92.5)]);
        app.page = 3;
        for tab in 0..SETTINGS_TABS.len() {
            app.settings_tab = tab;
            frame(&mut app, &ctx, [800.0, 480.0], Vec::new());
        }
    }

    #[test]
    fn tapping_the_settings_screen_changes_a_setting() {
        let ctx = egui::Context::default();
        let mut app = app(&[]);
        app.page = 3;
        let tap = |app: &mut DashApp, at: Pos2| {
            for pressed in [true, false] {
                let mut events = vec![egui::Event::PointerMoved(at)];
                events.push(egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
                frame(app, &ctx, [800.0, 480.0], events);
            }
        };
        // The Engine tab, then + beside Cylinders and "2" exhaust banks.
        tap(&mut app, Pos2::new(210.0, 30.0));
        assert_eq!(app.settings_tab, 1);
        tap(&mut app, Pos2::new(318.0, 90.0));
        assert_eq!(app.settings.cylinders, 7);
        tap(&mut app, Pos2::new(258.0, 140.0));
        assert_eq!(app.settings.egt_banks, 2);
        assert_eq!(app.page, 3);
    }

    #[test]
    fn a_change_on_the_settings_screen_shows_at_once_and_is_saved() {
        let mut app = app(&[(2, 112.0)]);
        app.page = 3;
        app.settings_tab = 3;
        app.change("cylinders", "4");
        app.change("has knock", "no");
        app.change("unit coolant temperature", "F");
        app.change("warn water", "off");
        assert_eq!(app.settings.cylinders, 4);
        assert!(!app.settings.has_knock);
        assert_eq!(app.map.shown[2].unit, "F");
        assert_eq!(app.settings.warn("water"), None);
        // The screen stays where it was.
        assert_eq!((app.page, app.settings_tab), (3, 3));
        let live = app.live.lock().unwrap().clone();
        let water = app.gauge(&live, "water");
        assert!(matches!(water, Gauge::Reading(value, _) if (value - 233.6).abs() < 0.01));

        // With a data folder the change goes into dash.conf.
        let folder = std::env::temp_dir().join(format!("dash-ui-save-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(crate::settings::FILE_NAME);
        std::fs::write(&path, crate::settings::DEFAULT_FILE).unwrap();
        let mut app = self::app(&[]);
        app.data = Some(folder.clone());
        app.change("warn oil temp", "95, 105");
        let saved = Settings::load_or_create(&path);
        assert_eq!(saved.warn("oil temp").unwrap().line(), "95, 105");
        assert_eq!(app.settings.warn("oil temp").unwrap().amber, 95.0);
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// Developer aid, not a required test: with UNITUNE_DASH_SNAPSHOT set
    /// to a folder, draws each screen to a PNG there.
    #[test]
    fn optional_snapshot() {
        let Some(folder) = std::env::var_os("UNITUNE_DASH_SNAPSHOT") else {
            return;
        };
        let folder = PathBuf::from(folder);
        let ctx = egui::Context::default();
        let mut app = app(&[
            (0, 6200.0),
            (1, 182.0),
            (2, 92.5),
            (4, 400.0),
            (5, 380.0),
            (6, 0.86),
            (8, 87.0),
        ]);
        {
            let mut live = app.live.lock().unwrap();
            live.fix = Some(crate::gps::Reading {
                speed_kmh: 87.0,
                latitude: -33.86,
                longitude: 151.21,
                heading: 0.0,
                altitude: 45.0,
                satellites: 9.0,
                fix: 1,
                utc: None,
            });
            live.recording = Some(crate::live::Recording {
                file: "0012 car.unilog".into(),
                bytes: 1_234_567,
                error: None,
            });
        }
        for (page, name) in PAGES.iter().enumerate() {
            app.page = page;
            let output = frame(&mut app, &ctx, [800.0, 480.0], Vec::new());
            let path = folder.join(format!("{name}.png"));
            let _ = std::fs::remove_file(&path);
            crate::snapshot::save_png(&ctx, &output, [800, 480], &path).unwrap();
        }
        app.page = 3;
        for (tab, name) in SETTINGS_TABS.iter().enumerate() {
            app.settings_tab = tab;
            frame(&mut app, &ctx, [800.0, 480.0], Vec::new());
            let output = frame(&mut app, &ctx, [800.0, 480.0], Vec::new());
            let path = folder.join(format!("Settings {name}.png"));
            let _ = std::fs::remove_file(&path);
            crate::snapshot::save_png(&ctx, &output, [800, 480], &path).unwrap();
        }
        app.settings_tab = 6;
        app.wifi.pretend(crate::wifi::WifiState {
            networks: crate::wifi::parse_list(
                "*:78:WPA2:Ben's phone\n :52:WPA2:Shed\n :31:--:Cafe free wifi\n",
            ),
            connected: Some("Ben's phone".into()),
            address: Some("10.0.0.23".into()),
            ready: true,
            asked: true,
            ..Default::default()
        });
        for (name, pick) in [
            ("Wi-Fi list", None),
            ("Wi-Fi password", Some("Shed".to_owned())),
        ] {
            app.wifi_pick = pick;
            app.wifi_password = "hunter2".into();
            frame(&mut app, &ctx, [800.0, 480.0], Vec::new());
            let output = frame(&mut app, &ctx, [800.0, 480.0], Vec::new());
            let path = folder.join(format!("Settings {name}.png"));
            let _ = std::fs::remove_file(&path);
            crate::snapshot::save_png(&ctx, &output, [800, 480], &path).unwrap();
        }
        app.touch = TouchScreen::Missing;
        app.page = 0;
        let output = frame(&mut app, &ctx, [800.0, 480.0], Vec::new());
        let path = folder.join("Dash no touch.png");
        let _ = std::fs::remove_file(&path);
        crate::snapshot::save_png(&ctx, &output, [800, 480], &path).unwrap();
        let mut hot = self::app(&[(0, 7600.0), (2, 117.0)]);
        let output = frame(&mut hot, &ctx, [800.0, 480.0], Vec::new());
        let path = folder.join("Alarm.png");
        let _ = std::fs::remove_file(&path);
        crate::snapshot::save_png(&ctx, &output, [800, 480], &path).unwrap();
    }
}
