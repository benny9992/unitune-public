//! ECU Workbench Next: one layout for every ECU.
//!
//! `model` holds the state and talks only to the shared ECU plugin interface.
//! `ui` draws it. Neither names a brand.

pub mod auto;
pub mod awake;
pub mod compare;
pub mod drive;
pub mod haltech_csv;
pub mod health;
pub mod limits;
pub mod live;
pub mod logs;
pub mod logtools;
pub mod memory;
pub mod mlg;
pub mod model;
pub mod report;
pub mod review;
pub mod rework;
pub mod theme;
pub mod ui;
mod ui_after;
pub mod ui_compare;
mod ui_drive;
pub mod ui_io;
pub mod ui_limits;
pub mod ui_live;
pub mod ui_logs;
pub mod ui_logtools;
pub mod ui_review;
pub mod ui_runs;
pub mod ui_scatter;
pub mod ui_surface;
pub mod watch;

#[cfg(test)]
mod snapshot;

use std::path::PathBuf;

use eframe::egui;

pub struct WorkbenchApp {
    pub state: model::App,
}

impl WorkbenchApp {
    pub fn new(ctx: &egui::Context, config_directory: Option<PathBuf>) -> Self {
        theme::install(ctx);
        Self {
            state: model::App::new(config_directory),
        }
    }
}

impl eframe::App for WorkbenchApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.state.poll();
        ui::render(&mut self.state, ui);
    }
}

/// Settings kept in files, one per line of thing remembered.
const SETTINGS_FILES: [&str; 3] = ["favourites.txt", "dbc.txt", "companions.txt"];

/// Where the app keeps its settings: a folder beside the program, so the
/// program's folder can be copied to a USB stick or another computer and
/// bring them along. Falls back to the user's own settings area when that
/// folder cannot be written, such as under Program Files.
pub fn config_directory() -> Option<PathBuf> {
    let installed = default_config_directory();
    let beside = std::env::current_exe()
        .ok()
        .and_then(|program| Some(program.parent()?.join("unitune-settings")));
    let Some(beside) = beside else {
        return installed;
    };
    let fresh = !beside.exists();
    let probe = beside.join("write-test");
    let writable = std::fs::create_dir_all(&beside).is_ok()
        && std::fs::write(&probe, b"").is_ok()
        && std::fs::remove_file(&probe).is_ok();
    if !writable {
        return installed;
    }
    // The first time, bring across what an earlier version remembered.
    if fresh && let Some(installed) = installed {
        for name in SETTINGS_FILES {
            let _ = std::fs::copy(installed.join(name), beside.join(name));
        }
    }
    Some(beside)
}

pub fn default_config_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    base.filter(|path| !path.as_os_str().is_empty())
        .map(|path| path.join("ECUWorkbenchNext"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ChosenInput, Mode};

    fn frame(app: &mut model::App, ctx: &egui::Context, size: [f32; 2]) -> egui::FullOutput {
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
            ..Default::default()
        };
        // The snapshot reads the font atlas from the context, so texture
        // deltas are cleared rather than applied.
        let mut warm = ctx.run_ui(input(), |ui| ui::render(app, ui));
        warm.textures_delta.clear();
        let mut output = ctx.run_ui(input(), |ui| ui::render(app, ui));
        output.textures_delta.clear();
        output
    }

    #[test]
    fn every_screen_draws_without_a_tune() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut app = model::App::new(None);
        for mode in [
            Mode::Setup,
            Mode::Tune,
            Mode::Logs,
            Mode::Review,
            Mode::Io,
            Mode::Limits,
            Mode::Compare,
            Mode::Live,
        ] {
            app.mode = mode;
            assert!(!frame(&mut app, &ctx, [1280.0, 720.0]).shapes.is_empty());
        }
    }

    const TXT: &str = "AxisChannel1: 384\nAxisBehaviour1: 1\nAxisValues1:\t0\t2000\n\nAxisChannel2: 385\nAxisBehaviour2: 1\nAxisValues2:\t-1\t1013\t2013\n\nTableUnits: 2\n\nCellValues:\n\n440\t441\t2000\n0\t1\t1250\n\n";

    fn events(app: &mut model::App, ctx: &egui::Context, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                [1280.0, 720.0].into(),
            )),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| ui::render(app, ui));
        output.textures_delta.clear();
    }

    fn button(position: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    // Real pointer and keyboard events through the drawn table: a drag selects
    // a rectangle, and typing then Enter stages the value in the cell.
    #[test]
    fn dragging_selects_cells_and_typing_enters_a_value() {
        let directory =
            std::env::temp_dir().join(format!("ecuworkbench-app-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let tune = directory.join("SYNTHETIC-base.txt");
        std::fs::write(&tune, TXT).unwrap();
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut app = model::App::new(None);
        app.open_tune(tune, Vec::new());
        assert_eq!(app.error, "");
        let mut warm = frame(&mut app, &ctx, [1280.0, 720.0]);
        warm.textures_delta.clear();
        let [left, top, width, height]: [f32; 4] = ctx
            .data(|data| data.get_temp(egui::Id::unique("grid-geometry")))
            .expect("the table was drawn");
        // The table shows the highest load first, so display row 0 is stored row 2.
        let centre = |column: f32, line: f32| {
            egui::pos2(left + width * (column + 0.5), top + height * (line + 0.5))
        };

        events(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(centre(0.0, 0.0))],
        );
        events(&mut app, &ctx, vec![button(centre(0.0, 0.0), true)]);
        for step in 1..=6 {
            let t = step as f32 / 6.0;
            events(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(centre(t, t))],
            );
        }
        events(&mut app, &ctx, vec![button(centre(1.0, 1.0), false)]);
        assert_eq!(app.cell, Some([0, 2, 0]));
        assert_eq!(
            app.selection(),
            Some(([0, 1], [1, 2])),
            "the drag selected four cells"
        );

        events(&mut app, &ctx, vec![button(centre(1.0, 2.0), true)]);
        events(&mut app, &ctx, vec![button(centre(1.0, 2.0), false)]);
        assert_eq!(app.cell, Some([1, 0, 0]), "a click selects one cell");
        assert_eq!(app.selected_sites().len(), 1);

        events(
            &mut app,
            &ctx,
            vec![egui::Event::Text("5".into()), egui::Event::Text("5".into())],
        );
        assert_eq!(app.editing.as_deref(), Some("55"));
        events(
            &mut app,
            &ctx,
            vec![key(egui::Key::Backspace), egui::Event::Text("0".into())],
        );
        assert_eq!(app.editing.as_deref(), Some("50"));
        events(&mut app, &ctx, vec![key(egui::Key::Enter)]);
        assert_eq!(app.error, "");
        assert_eq!(app.editing, None);
        assert_eq!(app.staged([1, 0, 0]), Some("50.0"));

        // With a cell picked and a change staged, the note box beside
        // "Save as new file" still takes what is typed into it.
        let note: egui::Pos2 = ctx
            .data(|data| data.get_temp(egui::Id::unique("save-note-place")))
            .expect("the note box was drawn");
        let at = |app: &mut model::App, seconds: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    [1280.0, 720.0].into(),
                )),
                time: Some(seconds),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| ui::render(app, ui));
            output.textures_delta.clear();
        };
        at(&mut app, 100.0, vec![egui::Event::PointerMoved(note)]);
        for step in 1..=30 {
            at(&mut app, 100.0 + f64::from(step) * 0.1, Vec::new());
        }
        at(&mut app, 103.1, vec![button(note, true)]);
        at(&mut app, 103.2, vec![button(note, false)]);
        events(&mut app, &ctx, vec![egui::Event::Text("a".into())]);
        events(&mut app, &ctx, vec![egui::Event::Text("5".into())]);
        assert_eq!(app.save_note, "a5", "typed into the note, not the table");
        assert_eq!(app.editing, None);
        // A click back on the table gives typing back to it.
        events(&mut app, &ctx, vec![button(centre(1.0, 2.0), true)]);
        events(&mut app, &ctx, vec![button(centre(1.0, 2.0), false)]);

        events(&mut app, &ctx, vec![key(egui::Key::ArrowUp)]);
        assert_eq!(
            app.cell,
            Some([1, 1, 0]),
            "Up moves to the next higher load"
        );
        events(
            &mut app,
            &ctx,
            vec![egui::Event::Text("9".into()), key(egui::Key::Escape)],
        );
        assert_eq!(app.editing, None);
        assert_eq!(app.staged_count(), 1, "Escape cancels typing");
    }

    #[test]
    fn the_wheel_zooms_a_graph_at_the_pointer_and_a_click_places_the_cursor() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut app = model::App::new(None);
        app.log = Some(logs::tests::view());
        app.mode = model::Mode::Logs;
        frame(&mut app, &ctx, [1280.0, 800.0]);
        let [left, top, width, height]: [f32; 4] = ctx
            .data(|data| data.get_temp(egui::Id::unique("plot-geometry")))
            .expect("the graphs record where they are");
        // A quarter of the way along the first graph: 25 s of the 100 s log.
        let point = egui::pos2(left + width * 0.25, top + height / 2.0);
        events(&mut app, &ctx, vec![egui::Event::PointerMoved(point)]);
        events(
            &mut app,
            &ctx,
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, 3.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        for _ in 0..30 {
            events(&mut app, &ctx, vec![]);
        }
        let (from, to) = app.log.as_ref().unwrap().view;
        assert!(to - from < 99.0, "scrolling up zooms in: {from} to {to}");
        let under = from + (to - from) * 0.25;
        assert!(
            (under - 25.0).abs() < 0.5,
            "the time under the pointer stays put: {under}"
        );
        events(&mut app, &ctx, vec![button(point, true)]);
        events(&mut app, &ctx, vec![button(point, false)]);
        let cursor = app
            .log
            .as_ref()
            .unwrap()
            .cursor
            .expect("a click places the cursor");
        assert!((cursor - 25.0).abs() < 0.5, "{cursor}");
    }

    #[test]
    fn arrow_keys_walk_the_cursor_and_zoom_on_it() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut app = model::App::new(None);
        app.log = Some(logs::tests::view());
        app.mode = model::Mode::Logs;
        frame(&mut app, &ctx, [1280.0, 800.0]);
        events(&mut app, &ctx, vec![key(egui::Key::ArrowRight)]);
        let log = app.log.as_ref().unwrap();
        assert_eq!(log.cursor, Some(51.0), "starts mid-view, one step right");
        events(&mut app, &ctx, vec![key(egui::Key::ArrowLeft)]);
        events(&mut app, &ctx, vec![key(egui::Key::ArrowLeft)]);
        assert_eq!(app.log.as_ref().unwrap().cursor, Some(49.0));
        events(&mut app, &ctx, vec![key(egui::Key::ArrowUp)]);
        let (from, to) = app.log.as_ref().unwrap().view;
        assert!(
            (to - from - 80.0).abs() < 1e-6,
            "up zooms in: {from} to {to}"
        );
        assert!(
            ((49.0 - from) / (to - from) - 0.49).abs() < 1e-6,
            "on the cursor"
        );
        events(&mut app, &ctx, vec![key(egui::Key::ArrowDown)]);
        let (from, to) = app.log.as_ref().unwrap().view;
        assert!(
            (to - from - 100.0).abs() < 1e-6,
            "down zooms out: {from} to {to}"
        );
        // Walking past the edge of a zoomed view brings the view along.
        let log = app.log.as_mut().unwrap();
        log.view = (40.0, 50.0);
        log.cursor = Some(49.95);
        events(&mut app, &ctx, vec![key(egui::Key::ArrowRight)]);
        let log = app.log.as_ref().unwrap();
        let cursor = log.cursor.unwrap();
        assert!((cursor - 50.05).abs() < 1e-6);
        assert!(
            log.view.0 <= cursor && cursor <= log.view.1 + 1e-9,
            "{:?}",
            log.view
        );
    }

    /// Developer aid: set ECUWB_LOG (and optionally ECUWB_SNAPSHOT) to draw a real log.
    #[test]
    fn optional_real_log_snapshot() {
        let Some(log) = std::env::var_os("ECUWB_LOG") else {
            return;
        };
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut app = model::App::new(None);
        let started = std::time::Instant::now();
        if let Some(dbc) = std::env::var_os("ECUWB_DBC") {
            app.set_dbc(dbc.into());
        }
        // A recording that needs its ECU's tune: ECUWB_LOG_TUNE opens one first.
        if let Some(tune) = std::env::var_os("ECUWB_LOG_TUNE") {
            let extra = std::env::var_os("ECUWB_LOG_PACKAGE")
                .map(|path| ChosenInput {
                    key: "package",
                    path: path.into(),
                })
                .into_iter()
                .collect();
            app.open_tune(tune.into(), extra);
            assert_eq!(app.error, "");
        }
        app.open_log(std::path::Path::new(&log));
        assert!(app.log.is_some(), "{}", app.error);
        println!("NOTE: {}", app.message);
        if !app.error.is_empty() {
            println!("WARNING: {}", app.error);
        }
        let view = app.log.as_mut().unwrap();
        for (seconds, text) in &view.markers {
            println!("MARKER {seconds:.1} s: {text}");
        }
        println!(
            "opened in {:?}: {} channels, {} s, {} drives, shown {:?}",
            started.elapsed(),
            view.channels.len(),
            view.duration,
            view.drives.len(),
            view.shown
                .iter()
                .map(|i| view.channels[*i].name.clone())
                .collect::<Vec<_>>()
        );
        let mut kept = None;
        if let Ok(runs) = std::env::var("ECUWB_RUNS") {
            // "from,to;from,to": keep the first stretch, show the second.
            let mut spans = runs.split(';').map(|span| {
                let mut ends = span.split(',').map(|end| end.parse::<f64>().unwrap());
                (ends.next().unwrap(), ends.next().unwrap())
            });
            view.view = spans.next().unwrap();
            let started = std::time::Instant::now();
            let run = view.keep_run().unwrap();
            println!(
                "RUNS: kept {} with {} channels in {:?}",
                run.label,
                run.channels.len(),
                started.elapsed()
            );
            kept = Some(std::sync::Arc::new(run));
            view.view = spans.next().unwrap();
            view.compare_runs = true;
        }
        if std::env::var_os("ECUWB_HEALTH").is_some() {
            let started = std::time::Instant::now();
            let findings = health::check(view);
            println!("HEALTH in {:?}", started.elapsed());
            for finding in &findings {
                println!(
                    "HEALTH {:?}: {} | {}",
                    finding.level, finding.title, finding.detail
                );
            }
            view.health = Some(findings);
        }
        if let Ok(words) = std::env::var("ECUWB_FIND") {
            let wanted: Vec<&str> = words.split(' ').collect();
            let found = view.find(&wanted);
            println!(
                "FIND {wanted:?}: {found:?} {:?}",
                found.map(|index| view.channels[index].name.clone())
            );
        }
        if std::env::var_os("ECUWB_LIST").is_some() {
            for channel in &view.channels {
                println!("CHANNEL {} [{}]", channel.name, channel.unit);
            }
        }
        if std::env::var_os("ECUWB_RANGES").is_some() {
            // Every channel's lowest and highest reading, to see at a
            // glance whether a log's numbers are the right kind of size.
            for index in 0..view.channels.len() {
                view.ensure(index);
                let Some(trace) = view.trace_of(index) else {
                    continue;
                };
                println!(
                    "RANGE {} [{}]: {} to {}, {} readings",
                    view.channels[index].name,
                    view.channels[index].unit,
                    trace.low,
                    trace.high,
                    trace.len()
                );
            }
        }
        if let Ok(zoom) = std::env::var("ECUWB_ZOOM") {
            let mut parts = zoom.split(',').map(|part| part.parse::<f64>().unwrap());
            view.view = (parts.next().unwrap(), parts.next().unwrap());
            view.cursor = Some((view.view.0 + view.view.1) / 2.0);
        }
        // "words;words": show these graphs, found as Find finds them,
        // in place of the overview.
        if let Ok(names) = std::env::var("ECUWB_SHOW") {
            view.shown.clear();
            for name in names.split(';') {
                match view.find(&name.split(' ').collect::<Vec<_>>()) {
                    Some(index) => view.toggle(index),
                    None => println!("SHOW: no channel answers {name:?}"),
                }
            }
        }
        if let Ok(colour) = std::env::var("ECUWB_SCATTER") {
            view.toggle_scatter();
            let words: Vec<&str> = colour.split(' ').collect();
            view.scatter.colour = view.find(&words);
            let points = view.scatter_points(20_000).len();
            println!(
                "SCATTER: {:?} {:?} {:?}, {points} points",
                view.scatter.x, view.scatter.y, view.scatter.colour
            );
        }
        if std::env::var_os("ECUWB_PULLS").is_some() {
            let started = std::time::Instant::now();
            let pulls = logtools::find_pulls(view).unwrap();
            println!("PULLS: {} in {:?}", pulls.len(), started.elapsed());
            if let Ok(names) = std::env::var("ECUWB_DUMP") {
                // "name;name" with ECUWB_ZOOM: the readings every 0.25 s.
                let window = view.view;
                let found: Vec<usize> = names
                    .split(';')
                    .filter_map(|name| view.find(&name.split(' ').collect::<Vec<_>>()))
                    .collect();
                for index in &found {
                    view.ensure(*index);
                }
                let mut seconds = window.0;
                while seconds <= window.1 {
                    let row: Vec<String> = found
                        .iter()
                        .map(|index| {
                            view.trace_of(*index)
                                .and_then(|trace| trace.value_at(seconds))
                                .map_or("-".to_owned(), |value| format!("{value:.1}"))
                        })
                        .collect();
                    println!("DUMP {seconds:.2} {}", row.join(" "));
                    seconds += 0.25;
                }
            }
            for pull in &pulls {
                println!("PULL {} {}", logs::clock(pull.from, true), pull.words());
            }
            // ECUWB_PULLS=3 shows the third pull, as clicking it does.
            if let Some(pull) = std::env::var("ECUWB_PULLS")
                .ok()
                .and_then(|number| number.parse::<usize>().ok())
                .and_then(|number| pulls.get(number.checked_sub(1)?))
            {
                view.show_stretch(pull.from, pull.to);
            }
            view.pulls = Some(pulls);
        }
        if std::env::var_os("ECUWB_DRIVE").is_some() {
            // The drive checks: throttle stabs, start and idle, balance.
            match drive::find_stabs(view) {
                Ok((stabs, unit)) => {
                    println!("STABS: {}", stabs.len());
                    for stab in stabs.iter().take(12) {
                        println!("STAB {} {}", logs::clock(stab.at, true), stab.words(&unit));
                    }
                    view.stabs = Some((stabs, unit));
                }
                Err(problem) => println!("STABS: {problem}"),
            }
            match drive::start_and_idle(view) {
                Ok(found) => {
                    for start in &found.starts {
                        println!("START {} {}", logs::clock(start.at, true), start.words());
                    }
                    for band in &found.idle {
                        println!("IDLE {band:?}");
                    }
                    view.start_idle = Some(found);
                }
                Err(problem) => println!("START: {problem}"),
            }
            match drive::balance(view, view.view, view.balance_per) {
                Ok(found) => {
                    println!("BALANCE {found:?}");
                    view.balance = Some(found);
                }
                Err(problem) => println!("BALANCE: {problem}"),
            }
        }
        if let Ok(words) = std::env::var("ECUWB_SIDE") {
            // The family whose title holds these words, side by side.
            view.side.open = true;
            let families = logtools::families(view);
            for family in &families {
                println!(
                    "FAMILY {} [{}] x{}",
                    family.title,
                    family.unit,
                    family.members.len()
                );
            }
            let wanted = words.to_lowercase();
            if let Some(family) = families
                .iter()
                .find(|family| family.title.to_lowercase().contains(&wanted))
            {
                view.side.family = Some(family.title.clone());
                let window = view.view;
                for bar in logtools::bars(view, family, window) {
                    println!(
                        "BAR {}: average {:.2}, {:.2} to {:.2}",
                        bar.label, bar.average, bar.low, bar.high
                    );
                }
            }
            if std::env::var("ECUWB_FIGURE").as_deref() == Ok("highest") {
                view.side.figure = logtools::Figure::Highest;
            }
        }
        let stretch = std::env::var_os("ECUWB_STRETCH");
        if let Some(path) = &stretch {
            let path = std::path::PathBuf::from(path);
            let _ = std::fs::remove_file(&path);
            app.save_stretch(&path);
            println!("STRETCH: {} / {}", app.message, app.error);
        }
        if let Ok(mass) = std::env::var("ECUWB_POWER") {
            // "mass" or "mass,km/h per 1000 rpm".
            let mut parts = mass.split(',').map(|part| part.parse::<f64>().unwrap());
            app.power.mass = parts.next().unwrap();
            if let Some(per_thousand) = parts.next() {
                app.power.speed_from = logtools::SpeedFrom::PerThousand(per_thousand);
            }
            app.log.as_mut().unwrap().power_open = true;
            let started = std::time::Instant::now();
            app.estimate_power();
            println!(
                "POWER in {:?}: {} / {}",
                started.elapsed(),
                app.message,
                app.error
            );
            let view = app.log.as_mut().unwrap();
            let window = view.view;
            for name in [logtools::POWER_NAME, logtools::TORQUE_NAME] {
                let Some(index) = view.channels.iter().position(|c| c.name == name) else {
                    continue;
                };
                let points = view.pull_points(index, window);
                let peak = points
                    .iter()
                    .copied()
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .unwrap_or_default();
                println!(
                    "POWER {name}: peak {:.0} at {:.0} rpm in the pull shown",
                    peak.1, peak.0
                );
            }
        }
        if let Ok(name) = std::env::var("ECUWB_LAYOUT") {
            // Save what is shown, show something else, bring it back.
            app.layout_name = name;
            app.save_layout();
            println!("LAYOUT: {} / {}", app.message, app.error);
            let view = app.log.as_mut().unwrap();
            let before = view.shown.clone();
            view.show_overview();
            let first = view.shown[0];
            view.toggle(first);
            app.apply_layout(app.layouts.len() - 1);
            println!(
                "LAYOUT: {} / same graphs again: {}",
                app.message,
                app.log.as_ref().unwrap().shown == before
            );
        }
        if kept.is_some() {
            app.kept_run = kept;
        }
        let size = [1440u32, 900];
        let started = std::time::Instant::now();
        let output = frame(&mut app, &ctx, [size[0] as f32, size[1] as f32]);
        println!("two frames in {:?}", started.elapsed());
        if let Some(path) = std::env::var_os("ECUWB_SNAPSHOT") {
            let path = std::path::PathBuf::from(path);
            let _ = std::fs::remove_file(&path);
            snapshot::save_png(&ctx, &output, size, &path).unwrap();
        }
    }

    /// Developer aid, not a required test: reading an ECU with no tune
    /// open. ECUWB_WHOLE is a folder of package archives, and
    /// ECUWB_WHOLE_ECU a real archive whose values a stand-in ECU holds
    /// and whose package it names itself as running (ECUWB_WHOLE_SAYS,
    /// "project;version", or GPR (M130) 01.11.0203). ECUWB_SNAPSHOT draws
    /// the Live screen before reading and, with "after-" before the
    /// name, the tune that was opened.
    #[test]
    fn optional_real_whole_fetch() {
        use ecuworkbench_core::{ecu::xcp::pretend::PretendEcu, tune_file::LoadedTune};
        let (Some(packages), Some(real)) = (
            std::env::var_os("ECUWB_WHOLE"),
            std::env::var_os("ECUWB_WHOLE_ECU"),
        ) else {
            return;
        };
        let real = std::fs::read(real).unwrap();
        let image = LoadedTune::from_bytes_leaving_out(&real, "the ECU's")
            .unwrap()
            .memory
            .unwrap();
        let says =
            std::env::var("ECUWB_WHOLE_SAYS").unwrap_or_else(|_| "GPR (M130);01.11.0203".into());
        // The record a real M130 names its package in: each word in a
        // small record of its own.
        let mut record = vec![0u8; 28];
        record[..2].copy_from_slice(b"Mo");
        for word in says.split(';') {
            record.extend(b"Mo\x00\x00\x00\x01\x00\x00\x00\x00");
            record.extend((word.len() as u16).to_be_bytes());
            record.extend(word.as_bytes());
            record.extend([0, 0]);
        }
        let total = record.len() as u32;
        let ecu = PretendEcu::start(
            Box::new(move |extension, at, _| {
                let word = |bytes: &[u8], at: usize| {
                    let mut four = [0u8; 4];
                    for (place, byte) in four.iter_mut().enumerate() {
                        *byte = bytes.get(at + place).copied().unwrap_or(0);
                    }
                    u32::from_be_bytes(four)
                };
                // The stand-in reads on from where the last read ended; a
                // real ECU gives a record's start, then all of it.
                match (extension, at as usize) {
                    (0x26, 12) => total,
                    (0x26, at) if at < 16 => word(&record, at - 4),
                    (0x26, at) => word(&record, at - 16),
                    (_, at) => word(&image, at),
                }
            }),
            vec![1.0, 0.5, 0.2, 0.1, 0.05, 0.02, 0.01, 0.005, 0.002, 0.001],
            1436,
            false,
        )
        .unwrap();
        let home = std::env::temp_dir().join(format!("unitune-whole-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("packages")).unwrap();
        for entry in std::fs::read_dir(packages).unwrap().flatten() {
            std::fs::copy(entry.path(), home.join("packages").join(entry.file_name())).unwrap();
        }
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut app = model::App::new(Some(home.join("unitune-settings")));
        app.mode = model::Mode::Live;
        app.live.address = ecu.address.to_string();
        let size = [1440u32, 900];
        let draw = |app: &mut model::App, before: &str| {
            let output = frame(app, &ctx, [size[0] as f32, size[1] as f32]);
            if let Some(path) = std::env::var_os("ECUWB_SNAPSHOT") {
                let path = std::path::PathBuf::from(path);
                let name = format!("{before}{}", path.file_name().unwrap().to_string_lossy());
                let path = path.with_file_name(name);
                let _ = std::fs::remove_file(&path);
                snapshot::save_png(&ctx, &output, size, &path).unwrap();
            }
        };
        draw(&mut app, "");
        app.live_fetch();
        let began = std::time::Instant::now();
        while app.live.is_fetching() && began.elapsed() < std::time::Duration::from_secs(120) {
            std::thread::sleep(std::time::Duration::from_millis(50));
            app.take_fetched();
        }
        println!("WHOLE: took {:?}", began.elapsed());
        println!("WHOLE: message {}", app.message);
        println!("WHOLE: error {}", app.error);
        println!(
            "WHOLE: open {:?}, from the ECU {:?}",
            app.input("tune"),
            app.from_ecu()
        );
        // Reading the tune goes straight on to connecting.
        let began = std::time::Instant::now();
        while app.live.status() == crate::live::Status::Connecting
            && began.elapsed() < std::time::Duration::from_secs(30)
        {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        println!(
            "WHOLE: then {:?}, {} channels",
            app.live.status(),
            app.live.shared.lock().unwrap().channels.len()
        );
        draw(&mut app, "after-");
        // ECUWB_WHOLE_SEND="x,y,z=value;...": stage those cells of the
        // fuel table, write them to the stand-in ECU, read the tune from
        // it again to see they are there, then put them back.
        if let Ok(edits) = std::env::var("ECUWB_WHOLE_SEND") {
            let wait = |app: &mut model::App| {
                let began = std::time::Instant::now();
                std::thread::sleep(std::time::Duration::from_millis(100));
                while app.live.is_fetching()
                    && began.elapsed() < std::time::Duration::from_secs(120)
                {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    app.take_fetched();
                }
                println!("SEND: message {} / error {}", app.message, app.error);
                // Reading or writing goes on to connect: let that finish,
                // or the next step finds the connection half made.
                let began = std::time::Instant::now();
                while app.live.status() == crate::live::Status::Connecting
                    && began.elapsed() < std::time::Duration::from_secs(30)
                {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            };
            let fuel = app
                .loaded
                .iter()
                .flat_map(|loaded| loaded.tables.iter())
                .find(|table| table.id.as_str().contains("Engine.Efficiency.Value"))
                .map(|table| table.id.clone())
                .expect("the fuel table");
            app.mode = model::Mode::Tune;
            app.select_table(fuel.clone());
            let mut sites = Vec::new();
            for edit in edits.split(';') {
                let (site, value) = edit.split_once('=').expect("site=value");
                let site: Vec<u64> = site.split(',').map(|part| part.parse().unwrap()).collect();
                let site = [site[0], site[1], site[2]];
                println!("SEND: {site:?} holds {:?}", app.value(site));
                app.select_cell(site);
                app.stage_text(value);
                sites.push(site);
            }
            let again = fuel.clone();
            let show = |app: &mut model::App, when: &str| {
                app.select_table(again.clone());
                for site in &sites {
                    println!("SEND: {when}, {site:?} reads {:?}", app.value(*site));
                }
            };
            println!("SEND: can send {}", app.can_send());
            app.send_asked = true;
            draw(&mut app, "ask-");
            // A recording across the send shows it was made on the live
            // connection: one file, no gap, and the moment marked.
            let recording = app.live.record(&home, "send").ok();
            app.live_send();
            wait(&mut app);
            std::thread::sleep(std::time::Duration::from_millis(600));
            {
                let shared = app.live.shared.lock().unwrap();
                println!(
                    "SEND: then {:?}, reconnected {} times, {} blocks",
                    shared.status, shared.reconnects, shared.blocks
                );
            }
            app.live.stop_recording();
            std::thread::sleep(std::time::Duration::from_millis(300));
            if let Some(capture) = recording
                .and_then(|path| std::fs::File::open(path).ok())
                .and_then(|file| ecuworkbench_core::ecu::live::Capture::read(file).ok())
            {
                println!("SEND: the recording marks {:?}", capture.markers);
            }
            draw(&mut app, "sent-");
            println!("SEND: put back offered {}", app.put_back.is_some());
            // The table read afresh on the live connection.
            println!("SEND: can look {}", app.can_look());
            app.live_look();
            wait(&mut app);
            show(&mut app, "read on the live connection");
            println!(
                "SEND: put back still offered {}, {:?}",
                app.put_back.is_some(),
                app.live.status()
            );
            // Read the ECU afresh: what it holds, not what was sent.
            app.live.disconnect();
            std::thread::sleep(std::time::Duration::from_millis(900));
            let kept = app.put_back.clone();
            app.live_fetch();
            wait(&mut app);
            show(&mut app, "read from the ECU after sending");
            app.put_back = kept;
            app.live_put_back();
            wait(&mut app);
            app.live.disconnect();
            std::thread::sleep(std::time::Duration::from_millis(900));
            app.live_fetch();
            wait(&mut app);
            show(&mut app, "read from the ECU after putting back");
        }
        app.live.disconnect();
        app.mode = model::Mode::Tune;
        draw(&mut app, "tune-");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Developer aid, not a required test: set ECUWB_TUNE (and optionally
    /// ECUWB_PACKAGE or ECUWB_DEFINITION, ECUWB_TABLE, ECUWB_SNAPSHOT) to
    /// draw a real tune.
    #[test]
    fn optional_real_tune_snapshot() {
        let Some(tune) = std::env::var_os("ECUWB_TUNE") else {
            return;
        };
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut app =
            model::App::new(std::env::var_os("ECUWB_SETTINGS").map(std::path::PathBuf::from));
        // The second file a tune needs: a MoTeC package or, for a
        // TunerStudio tune, its definition file.
        let extra = [
            ("ECUWB_PACKAGE", "package"),
            ("ECUWB_DEFINITION", "definition"),
            // Values read from the ECU, kept by "Get the tune from the ECU".
            ("ECUWB_MEMORY", "memory"),
        ]
        .into_iter()
        .filter_map(|(variable, key)| {
            std::env::var_os(variable).map(|path| ChosenInput {
                key,
                path: path.into(),
            })
        })
        .collect();
        app.open_tune(tune.into(), extra);
        assert_eq!(app.error, "");
        if let Ok(table) = std::env::var("ECUWB_TABLE") {
            // The exact id, else the first table whose id contains the text.
            let id = app
                .loaded
                .iter()
                .flat_map(|loaded| loaded.tables.iter())
                .map(|summary| summary.id.clone())
                .filter(|id| id.as_str().contains(&table))
                .min_by_key(|id| (id.as_str() != table, id.as_str().len()))
                .unwrap_or_else(|| ecuworkbench_core::ecu::TableId::new(table));
            println!("TABLE: {}", id.as_str());
            app.select_table(id);
        }
        app.help_open = std::env::var_os("ECUWB_HELP").is_some();
        if let Ok(edits) = std::env::var("ECUWB_SET") {
            // "x,y,z=value;x,y,z=value": type values into cells of the
            // chosen table, then save with ECUWB_SAVE_AS.
            for edit in edits.split(';') {
                let (site, value) = edit.split_once('=').expect("site=value");
                let site: Vec<u64> = site.split(',').map(|part| part.parse().unwrap()).collect();
                let site = [site[0], site[1], site[2]];
                let before = app.value(site);
                app.select_cell(site);
                app.stage_text(value);
                println!(
                    "SET {site:?}: {before:?} -> {:?}  message {:?} error {:?}",
                    app.value(site),
                    app.message,
                    app.error
                );
                app.error.clear();
            }
            if let Some(path) = std::env::var_os("ECUWB_SAVE_AS") {
                let path = std::path::PathBuf::from(path);
                let _ = std::fs::remove_file(&path);
                app.export_to(&path);
                println!("SAVED AS: {} / {}", app.message, app.error);
            }
        }
        if std::env::var_os("ECUWB_EDIT").is_some() {
            app.select_cell([5, 22, 0]);
            app.stage_text("98");
            app.select_cell([8, 14, 0]);
            app.extend_to([12, 10, 0]);
            app.editing = Some("101.5".into());
            app.details_open = true;
        }
        if let Ok(points) = std::env::var("ECUWB_AXIS") {
            // "across points|down points" (either side empty to leave it):
            // the chosen table on new axis points, saved to ECUWB_SAVE_AS
            // and opened again.
            app.toggle_axis_edit();
            let (across, down) = points.split_once('|').expect("across|down");
            let edit = app
                .axis_edit
                .as_mut()
                .expect("this table's axes can change");
            println!("AXIS rooms {:?}", edit.rooms);
            println!("AXIS now {:?}", edit.points);
            if !across.is_empty() {
                edit.points[0] = across.to_owned();
            }
            if !down.is_empty() {
                edit.points[1] = down.to_owned();
            }
            match app.reshape() {
                Ok(reshape) => println!(
                    "AXIS reshape: axes {:?}, {} values",
                    reshape.axes,
                    reshape.body.len()
                ),
                Err(problem) => println!("AXIS problem: {problem}"),
            }
            if let Some(path) = std::env::var_os("ECUWB_SAVE_AS") {
                let path = std::path::PathBuf::from(path);
                let _ = std::fs::remove_file(&path);
                app.save_reshaped(&path);
                println!("AXIS saved: {} / {}", app.message, app.error);
                if let Some(table) = &app.table {
                    println!(
                        "AXIS reopened: shape {:?}, across {:?}, values {:?}",
                        table.shape(),
                        table.axes.first().map(|axis| axis.labels.join(" ")),
                        table
                            .cells
                            .iter()
                            .take(14)
                            .map(|cell| cell.text.as_str())
                            .collect::<Vec<_>>()
                    );
                }
            }
        }
        if std::env::var_os("ECUWB_LIMITS").is_some() {
            app.mode = model::Mode::Limits;
            app.refresh_limits();
            for group in &app.limits {
                println!(
                    "LIMITS {} {:?} {}: {}",
                    if group.warning { "warning" } else { "limit" },
                    group.state,
                    group.title,
                    group
                        .lines
                        .iter()
                        .map(|line| format!("{} {}", line.label, line.value))
                        .collect::<Vec<_>>()
                        .join(" | ")
                );
            }
        }
        if std::env::var_os("ECUWB_IO").is_some() {
            app.mode = model::Mode::Io;
            let map = app.loaded.as_ref().unwrap().io.clone().expect("an I/O map");
            if map.functions.is_empty() {
                println!("IO: none. {}", map.note);
            } else {
                let count = |direction| {
                    map.functions
                        .iter()
                        .filter(|f| f.direction == direction)
                        .count()
                };
                println!(
                    "IO: {} functions, {} in use, {} in, {} out, {} unknown, {} pins",
                    map.functions.len(),
                    map.functions.iter().filter(|f| f.in_use).count(),
                    count(ecuworkbench_core::ecu::IoDirection::Input),
                    count(ecuworkbench_core::ecu::IoDirection::Output),
                    count(ecuworkbench_core::ecu::IoDirection::Unknown),
                    map.pins.len()
                );
                for function in map
                    .functions
                    .iter()
                    .filter(|f| f.in_use && map.pin_of(f).is_none())
                {
                    println!("  no pin: {} => {}", function.name, function.assigned);
                }
                // `ECUWB_IO_LIKE=<words>`: every function with this in its
                // name, in use or not, and what it is given.
                if let Ok(like) = std::env::var("ECUWB_IO_LIKE") {
                    for function in map
                        .functions
                        .iter()
                        .filter(|f| f.name.to_lowercase().contains(&like.to_lowercase()))
                    {
                        println!(
                            "  like: {} => {} (in use {}, pin {:?})",
                            function.name,
                            function.assigned,
                            function.in_use,
                            map.pin_of(function).map(|pin| pin.label())
                        );
                    }
                }
                let boost = map
                    .functions
                    .iter()
                    .find(|f| f.name == "Boost Normal Output")
                    .unwrap();
                app.io_view.selected = Some(boost.id.clone());
                app.io_view.pin = map.pin_of(boost).map(|pin| pin.label());
                if std::env::var("ECUWB_IO").as_deref() == Ok("edit") {
                    app.set_io(&boost.id, "Half Bridge Output 1");
                    app.io_view.pin = Some("A18".to_owned());
                    println!("staged {} changes: {:?}", app.staged_count(), app.changes());
                }
            }
        }
        if let Some(other) = std::env::var_os("ECUWB_COMPARE") {
            app.open_reference(std::path::Path::new(&other));
            assert_eq!(app.error, "");
            app.refresh_comparison();
            let comparison = app.comparison.clone().unwrap();
            println!(
                "COMPARE: {} differ, {} same, {} io, only mine {}, only other {}",
                comparison.tables.len(),
                comparison.same,
                comparison.io.len(),
                comparison.only_mine.len(),
                comparison.only_other.len()
            );
            for table in &comparison.tables {
                println!("  {} {} {}", table.name, table.changed, table.note);
            }
            for (function, mine, other) in &comparison.io {
                println!("  IO {function}: {mine} | {other}");
            }
            if let Some(first) = comparison.tables.iter().max_by_key(|table| table.changed) {
                app.select_table(first.id.clone());
            }
            if std::env::var_os("ECUWB_FIT").is_some() {
                // Fit the other tune's values where the axis points differ.
                for table in comparison
                    .tables
                    .iter()
                    .filter(|table| !table.note.is_empty())
                {
                    app.select_table(table.id.clone());
                    app.mode = model::Mode::Compare;
                    app.refresh_comparison();
                    let count = app.take_reference_fitted();
                    println!(
                        "FIT: {} staged {count}: {:?} {}",
                        table.name,
                        app.changes().iter().take(6).collect::<Vec<_>>(),
                        app.error
                    );
                }
            }
        }
        if let Ok(seconds) = std::env::var("ECUWB_REVIEW_LIVE") {
            app.live_connect(true);
            app.mode = model::Mode::Review;
            let began = std::time::Instant::now();
            let seconds: u64 = seconds.parse().unwrap();
            let mut frames = 0;
            let mut slowest = std::time::Duration::ZERO;
            while began.elapsed() < std::time::Duration::from_secs(seconds) {
                let started = std::time::Instant::now();
                frame(&mut app, &ctx, [1440.0, 900.0]);
                slowest = slowest.max(started.elapsed());
                frames += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            println!(
                "REVIEW LIVE: {frames} frames, slowest pair {slowest:?}, live {} error {:?}",
                app.review_live, app.error
            );
            println!("REVIEW LIVE: left out {:?}", app.review.outcome.skipped);
        }
        if std::env::var_os("ECUWB_TRACE").is_some() {
            app.live_connect(true);
            let began = std::time::Instant::now();
            while app.live.shared.lock().unwrap().blocks < 40 {
                assert!(began.elapsed() < std::time::Duration::from_secs(20));
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let table = app.table.clone().unwrap();
            for _ in 0..100 {
                app.live.table_point(&table);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            println!("TRACE: {:?}", app.live.table_point(&table));
        }
        if let Ok(found) = std::env::var("ECUWB_FOUND") {
            // The Live screen before connecting, as after a search that
            // found these ECUs: "name=address;name=address".
            app.mode = model::Mode::Live;
            app.live.take_found(
                found
                    .split(';')
                    .filter_map(|one| one.split_once('='))
                    .map(|(name, address)| (name.to_owned(), address.to_owned()))
                    .collect(),
            );
        }
        if let Some(folder) = std::env::var_os("ECUWB_LIVE") {
            use std::time::{Duration, Instant};
            let wait = |app: &model::App, what: &dyn Fn(&crate::live::Shared) -> bool| {
                let began = Instant::now();
                while !what(&app.live.shared.lock().unwrap()) {
                    assert!(began.elapsed() < Duration::from_secs(20), "live timed out");
                    std::thread::sleep(Duration::from_millis(10));
                }
            };
            app.mode = model::Mode::Live;
            app.live.rate = 20.0;
            if std::env::var("ECUWB_VIEW").as_deref() == Ok("3d") {
                app.table_view = ui_surface::TableView::Surface;
            }
            app.live_connect(true);
            wait(&app, &|shared| shared.blocks > 40);
            app.live.set_alarms(vec![crate::watch::Alarm {
                enabled: true,
                limit: crate::watch::Limit {
                    channel: "Engine Speed".into(),
                    above: true,
                    value: 2500.0,
                },
                only_when: Some(crate::watch::Limit {
                    channel: "Inlet Manifold Pressure".into(),
                    above: true,
                    value: 60.0,
                }),
            }]);
            let path = app
                .live
                .record(std::path::Path::new(&folder), "sample.m1cfg")
                .unwrap();
            app.live.mark("pull one");
            app.live.sensor_check = std::env::var_os("ECUWB_SENSOR_CHECK").is_some();
            if app.table_view == ui_surface::TableView::Surface {
                app.mode = model::Mode::Tune;
            }
            let began = Instant::now();
            let seconds = std::env::var("ECUWB_LIVE_SECONDS")
                .ok()
                .and_then(|seconds| seconds.parse().ok())
                .unwrap_or(6);
            while began.elapsed() < Duration::from_secs(seconds) {
                frame(&mut app, &ctx, [1440.0, 900.0]);
                std::thread::sleep(Duration::from_millis(40));
            }
            // `ECUWB_LOGS_LIVE=<picture>`: the Logs screen on the live
            // data for a few seconds, then scrolled back to see it stay.
            if let Some(shot) = std::env::var_os("ECUWB_LOGS_LIVE") {
                for name in ["Engine Speed", "Inlet Manifold Pressure", "Exhaust Lambda"] {
                    if !app.live.pinned.contains(name) {
                        app.live.toggle_pin(name);
                    }
                }
                app.logs_follow_live();
                app.mode = model::Mode::Logs;
                let mut seen = Vec::new();
                for round in 0..120 {
                    frame(&mut app, &ctx, [1440.0, 900.0]);
                    std::thread::sleep(Duration::from_millis(50));
                    if round % 40 == 39
                        && let Some(log) = &app.log
                    {
                        seen.push((log.duration, log.view, log.shown.len()));
                    }
                }
                println!("LOGS LIVE: {} / following: {seen:?}", app.logs_live);
                let output = frame(&mut app, &ctx, [1440.0, 900.0]);
                let shot = std::path::PathBuf::from(shot);
                let _ = std::fs::remove_file(&shot);
                snapshot::save_png(&ctx, &output, [1440, 900], &shot).unwrap();
                // Scrolled back, the time shown stays put as more arrives.
                if let Some(log) = &mut app.log {
                    log.view = (1.0, 4.0);
                }
                for _ in 0..40 {
                    frame(&mut app, &ctx, [1440.0, 900.0]);
                    std::thread::sleep(Duration::from_millis(50));
                }
                println!(
                    "LOGS LIVE: scrolled back: {:?}",
                    app.log.as_ref().map(|log| (log.duration, log.view))
                );
                app.logs_opened_log();
                println!(
                    "LOGS LIVE: back: live {} log {}",
                    app.logs_live,
                    app.log.is_some()
                );
                app.mode = model::Mode::Live;
                // And the Live screen as it is left, beside the first picture.
                for _ in 0..5 {
                    frame(&mut app, &ctx, [1440.0, 900.0]);
                }
                let output = frame(&mut app, &ctx, [1440.0, 900.0]);
                let beside = shot.with_extension("live.png");
                let _ = std::fs::remove_file(&beside);
                snapshot::save_png(&ctx, &output, [1440, 900], &beside).unwrap();
            }
            // The live review applied to the ECU as it goes, for
            // `ECUWB_AUTO` seconds, on the table `ECUWB_TABLE` names.
            if let Some(seconds) = std::env::var("ECUWB_AUTO")
                .ok()
                .and_then(|seconds| seconds.parse::<u64>().ok())
            {
                app.mode = model::Mode::Review;
                app.review_live = true;
                for _ in 0..80 {
                    frame(&mut app, &ctx, [1440.0, 900.0]);
                    std::thread::sleep(Duration::from_millis(50));
                }
                println!(
                    "AUTO: can {} / {}",
                    app.can_auto(),
                    app.review.outcome.problem
                );
                app.auto.limits.readings = 20;
                app.auto.limits.hold_on_knock = false;
                // The stand-in's closed loop is made up and mostly off:
                // `ECUWB_AUTO_CLOSED_LOOP` keeps the auto tune to it all
                // the same, and `ECUWB_AUTO_THROTTLE` ticks the other box.
                app.auto.limits.closed_loop_only =
                    std::env::var_os("ECUWB_AUTO_CLOSED_LOOP").is_some();
                app.auto.limits.after_throttle = std::env::var_os("ECUWB_AUTO_THROTTLE").is_some();
                // `ECUWB_AUTO_SAVE`: save in the ECU when it is stopped.
                app.auto.limits.save_when_stopped = std::env::var_os("ECUWB_AUTO_SAVE").is_some();
                app.auto_start();
                println!("AUTO: on {} / {}", app.auto.on, app.error);
                let began = Instant::now();
                let mut said = String::new();
                while began.elapsed() < Duration::from_secs(seconds) {
                    frame(&mut app, &ctx, [1440.0, 900.0]);
                    std::thread::sleep(Duration::from_millis(50));
                    if app.auto.note != said {
                        said.clone_from(&app.auto.note);
                        println!("AUTO: {:5.1} s  {said}", began.elapsed().as_secs_f64());
                    }
                }
                println!(
                    "AUTO: on {}, wrote {}, {} cells applied, {} staged, error {:?}",
                    app.auto.on,
                    app.auto.written,
                    app.auto.applied.len(),
                    app.staged_count(),
                    app.error
                );
                for (site, text) in app.auto.applied.iter().take(8) {
                    println!(
                        "AUTO: {site:?} began {:?} now {text}",
                        app.auto.base.get(site)
                    );
                }
                println!("AUTO: skipped {:?}", app.review.outcome.skipped);
                {
                    let shared = app.live.shared.lock().unwrap();
                    println!(
                        "AUTO: {:?}, reconnected {}, marks {:?}",
                        shared.status,
                        shared.reconnects,
                        shared
                            .marks
                            .iter()
                            .map(|(_, text)| text)
                            .collect::<Vec<_>>()
                    );
                }
                // `ECUWB_AUTO_MEMORY`: show what the sessions did.
                if std::env::var_os("ECUWB_AUTO_MEMORY").is_some() {
                    app.memory_shown = true;
                    println!(
                        "MEMORY: {:?}: {} cells, sessions {:?}",
                        app.memory.file(),
                        app.memory.cells.len(),
                        app.memory.log()
                    );
                    for (site, cell) in app.memory.cells.iter().take(6) {
                        println!("MEMORY: {site:?} {cell:?}");
                    }
                }
                if let Some(shot) = std::env::var_os("ECUWB_AUTO_SNAPSHOT") {
                    let output = frame(&mut app, &ctx, [1440.0, 900.0]);
                    let shot = std::path::PathBuf::from(shot);
                    let _ = std::fs::remove_file(&shot);
                    snapshot::save_png(&ctx, &output, [1440, 900], &shot).unwrap();
                }
                app.auto_stop_by_hand();
                for _ in 0..60 {
                    frame(&mut app, &ctx, [1440.0, 900.0]);
                    std::thread::sleep(Duration::from_millis(50));
                }
                println!(
                    "AUTO: stopped by hand: {} / {} / marks {:?}",
                    app.message,
                    app.error,
                    app.live
                        .shared
                        .lock()
                        .unwrap()
                        .marks
                        .iter()
                        .map(|(_, text)| text.clone())
                        .collect::<Vec<_>>()
                );
                app.mode = model::Mode::Live;
            }
            // `ECUWB_SAVE_IN_ECU="x,y,z=value"`: send that cell of the table
            // `ECUWB_TABLE` names to the stand-in ECU, then save in it.
            if let Ok(edit) = std::env::var("ECUWB_SAVE_IN_ECU") {
                let settle = |app: &mut model::App| {
                    std::thread::sleep(Duration::from_millis(100));
                    let began = Instant::now();
                    while app.live.is_fetching() && began.elapsed() < Duration::from_secs(30) {
                        std::thread::sleep(Duration::from_millis(50));
                        app.take_fetched();
                    }
                    println!("KEEP: message {} / error {}", app.message, app.error);
                };
                app.mode = model::Mode::Tune;
                let (site, value) = edit.split_once('=').expect("site=value");
                let site: Vec<u64> = site.split(',').map(|part| part.parse().unwrap()).collect();
                app.select_cell([site[0], site[1], site[2]]);
                app.stage_text(value);
                // The stand-in has no address to type; a send asks for one.
                if app.live.address.trim().is_empty() {
                    app.live.address = "the stand-in".to_owned();
                }
                app.live_send();
                settle(&mut app);
                // `ECUWB_SEND_AGAIN=value`: change the same cell once more.
                if let Ok(again) = std::env::var("ECUWB_SEND_AGAIN") {
                    app.mode = model::Mode::Tune;
                    app.select_cell([site[0], site[1], site[2]]);
                    app.stage_text(&again);
                    app.live_send();
                    settle(&mut app);
                }
                println!("KEEP: can {}", app.can_keep());
                app.keep_ask();
                println!(
                    "KEEP: asked {:?} / {}",
                    app.keep_asked
                        .as_ref()
                        .map(|keep| (keep.file.as_ref().map(Vec::len), keep.serial)),
                    app.error
                );
                if let Some(shot) = std::env::var_os("ECUWB_SAVE_IN_ECU_SNAPSHOT") {
                    // Once for the bottom bar to make room, once to draw.
                    frame(&mut app, &ctx, [1440.0, 900.0]);
                    let output = frame(&mut app, &ctx, [1440.0, 900.0]);
                    let shot = std::path::PathBuf::from(shot);
                    let _ = std::fs::remove_file(&shot);
                    snapshot::save_png(&ctx, &output, [1440, 900], &shot).unwrap();
                }
                app.live_keep();
                settle(&mut app);
                let shared = app.live.shared.lock().unwrap();
                println!(
                    "KEEP: {:?}, reconnected {}, notes {:?}",
                    shared.status,
                    shared.reconnects,
                    shared.notes.iter().rev().take(6).collect::<Vec<_>>()
                );
                drop(shared);
                app.mode = model::Mode::Live;
            }
            if let Some(shot) = std::env::var_os("ECUWB_LIVE_SNAPSHOT") {
                let output = frame(&mut app, &ctx, [1440.0, 900.0]);
                let shot = std::path::PathBuf::from(shot);
                let _ = std::fs::remove_file(&shot);
                snapshot::save_png(&ctx, &output, [1440, 900], &shot).unwrap();
            }
            if let Some(shot) = std::env::var_os("ECUWB_DRIVING_SNAPSHOT") {
                app.live.driving = true;
                frame(&mut app, &ctx, [1440.0, 900.0]);
                let output = frame(&mut app, &ctx, [1440.0, 900.0]);
                let shot = std::path::PathBuf::from(shot);
                let _ = std::fs::remove_file(&shot);
                snapshot::save_png(&ctx, &output, [1440, 900], &shot).unwrap();
                app.live.driving = false;
            }
            println!("LIVE: tripped {:?}", app.live.tripped());
            app.live.stop_recording();
            wait(&app, &|shared| {
                shared.recording.as_ref().is_some_and(|r| !r.running)
            });
            let recording = app.live.shared.lock().unwrap().recording.clone().unwrap();
            println!(
                "LIVE: recorded {:.1} s, {} bytes raw, {} bytes on disk",
                recording.seconds,
                recording.bytes,
                std::fs::metadata(&path).unwrap().len()
            );
            app.live.disconnect();
            wait(&app, &|shared| {
                matches!(shared.status, crate::live::Status::Ended(_))
            });
            let opened = Instant::now();
            app.open_log(&path);
            assert_eq!(app.error, "");
            println!(
                "LIVE: capture opened in {:?}: {}",
                opened.elapsed(),
                app.message
            );
            if std::env::var_os("ECUWB_LIVE_REVIEW").is_some() {
                app.mode = model::Mode::Review;
            }
        }
        if let Some(log) = std::env::var_os("ECUWB_REVIEW_LOG") {
            if let Some(dbc) = std::env::var_os("ECUWB_DBC") {
                app.set_dbc(dbc.into());
            }
            app.open_log(std::path::Path::new(&log));
            assert_eq!(app.error, "");
            app.mode = model::Mode::Review;
        }
        if let Ok(seconds) = std::env::var("ECUWB_REPLAY") {
            // "log path" in ECUWB_REPLAY_LOG, and the moment to stand at:
            // the log played back on the Tune screen's table.
            let log = std::env::var_os("ECUWB_REPLAY_LOG").expect("ECUWB_REPLAY_LOG");
            if let Some(dbc) = std::env::var_os("ECUWB_DBC") {
                app.set_dbc(dbc.into());
            }
            app.open_log(std::path::Path::new(&log));
            assert_eq!(app.error, "");
            app.mode = model::Mode::Tune;
            app.log.as_mut().unwrap().cursor = Some(seconds.parse().unwrap());
            let table = app.table.clone().unwrap();
            let placed = app.table_point(&table);
            println!(
                "REPLAY: channels {:?}, point {:?}, tail of {}",
                app.replay_channels(&table),
                placed.as_ref().map(|placed| &placed.point),
                placed.as_ref().map_or(0, |placed| placed.trail.len())
            );
        }
        if let Some(path) = std::env::var_os("ECUWB_REPORT") {
            // Draw once so the Review screen has worked its result out.
            frame(&mut app, &ctx, [1440.0, 900.0]);
            let path = std::path::PathBuf::from(path);
            let _ = std::fs::remove_file(&path);
            app.save_report(&path);
            println!("REPORT: {} / {}", app.message, app.error);
        }
        let height = std::env::var("ECUWB_HEIGHT")
            .ok()
            .and_then(|height| height.parse().ok())
            .unwrap_or(900);
        let size = [1440u32, height];
        match std::env::var("ECUWB_VIEW").as_deref() {
            Ok("graph") => app.table_view = ui_surface::TableView::Graph,
            Ok("3d") => app.table_view = ui_surface::TableView::Surface,
            _ => {}
        }
        if let Some(steps) = std::env::var("ECUWB_STEP")
            .ok()
            .and_then(|steps| steps.parse::<usize>().ok())
        {
            // Select a cell and step it up, as Page Up does.
            app.select_cell([10, 10, 0]);
            let before = app.value([10, 10, 0]);
            for _ in 0..steps {
                app.adjust(model::Adjust::Step {
                    up: true,
                    pace: model::Pace::Normal,
                });
            }
            println!("STEP: {before:?} -> {:?}", app.value([10, 10, 0]));
        }
        if std::env::var_os("ECUWB_COVERAGE").is_some() {
            app.review.coverage = true;
        }
        if let Ok(wanted) = std::env::var("ECUWB_TABLES") {
            if let Some(loaded) = &app.loaded {
                println!("IDENTITY: {:?}", loaded.identity);
            }
            // Every table with this in its id: shape, unit and whether it
            // can be edited.
            let ids: Vec<_> = app
                .loaded
                .iter()
                .flat_map(|loaded| loaded.tables.iter())
                .filter(|summary| {
                    // `ECUWB_SINGLES` lists the single settings as well.
                    (!summary.single || std::env::var_os("ECUWB_SINGLES").is_some())
                        && summary
                            .id
                            .as_str()
                            .to_lowercase()
                            .contains(&wanted.to_lowercase())
                })
                .map(|summary| summary.id.clone())
                .collect();
            for id in ids {
                app.select_table(id.clone());
                match &app.table {
                    Some(table) => println!(
                        "TABLES: {} shape {:?} unit {:?} editable {} axes {:?} first {:?} help {}",
                        id.as_str(),
                        table.shape(),
                        table.summary.unit,
                        matches!(
                            table.summary.edit,
                            ecuworkbench_core::ecu::EditPolicy::Editable
                        ),
                        table
                            .axes
                            .iter()
                            .map(|axis| format!(
                                "{:?} {} [{}] x{}{}",
                                axis.role,
                                axis.name,
                                axis.unit,
                                axis.labels.len(),
                                axis.channel
                                    .as_ref()
                                    .map_or(String::new(), |channel| format!(" follows {channel}"))
                            ))
                            .collect::<Vec<_>>(),
                        table.cells.first().map(|cell| cell.text.clone()),
                        table
                            .notes
                            .iter()
                            .find(|(key, _)| key == "help")
                            .map_or(0, |(_, help)| help.len())
                    ),
                    None => println!("TABLES: {} did not open: {}", id.as_str(), app.table_error),
                }
            }
        }
        if let Ok(wanted) = std::env::var("ECUWB_REVIEW_TABLE") {
            // Review picks the fuel table the first time; choose after that.
            frame(&mut app, &ctx, [size[0] as f32, size[1] as f32]);
            let id = app
                .loaded
                .iter()
                .flat_map(|loaded| loaded.tables.iter())
                .filter(|summary| !summary.single && summary.id.as_str().contains(&wanted))
                .map(|summary| summary.id.clone())
                .min_by_key(|id| id.as_str().len())
                .expect("a table with that in its id");
            app.select_table(id);
            frame(&mut app, &ctx, [size[0] as f32, size[1] as f32]);
            let table = app.table.clone().expect("the table opens");
            println!(
                "REVIEW TABLE: {} shape {:?} unit {:?} axes {:?}",
                table.summary.id.as_str(),
                table.shape(),
                table.summary.unit,
                table
                    .axes
                    .iter()
                    .map(|axis| (axis.role, axis.name.clone(), axis.labels.len()))
                    .collect::<Vec<_>>()
            );
            println!(
                "REVIEW TABLE: holds {:?}, bound {:?}, used {} of {}, {} cells, {} would change, problem {:?}",
                app.review.settings.holds,
                app.review.bindings,
                app.review.outcome.used,
                app.review.outcome.total,
                app.review.outcome.cells.len(),
                app.review.values(&table, app.plane, &|_| true).len(),
                app.review.outcome.problem
            );
        }
        // `ECUWB_CLOSED_LOOP` and `ECUWB_AFTER_THROTTLE=<seconds>`: what
        // applying as it goes leaves out, tried on a log.
        if std::env::var_os("ECUWB_CLOSED_LOOP").is_some() {
            app.review.settings.closed_loop_only = true;
        }
        if let Some(seconds) = std::env::var("ECUWB_AFTER_THROTTLE")
            .ok()
            .and_then(|seconds| seconds.parse().ok())
        {
            app.review.settings.after_throttle_seconds = seconds;
        }
        if std::env::var_os("ECUWB_KNOCK").is_some() {
            app.review.knock.on = true;
            app.review.wants_timing_table = true;
        }
        if std::env::var_os("ECUWB_HIDE").is_some() {
            app.review.hide_setup = true;
        }
        if std::env::var_os("ECUWB_SHARE").is_some() {
            app.review.settings.share_between_cells = true;
        }
        if std::env::var_os("ECUWB_CARRY").is_some() {
            // Smooth what is rough, then carry the changes one cell out.
            frame(&mut app, &ctx, [size[0] as f32, size[1] as f32]);
            if let Some(table) = app.table.clone() {
                let before = app.review.values(&table, app.plane, &|_| true).len();
                let smoothed = app.review.smooth_rough(&table, app.plane);
                let carried = app.review.carry_out(&table, app.plane);
                println!(
                    "CARRY: {before} changes, smoothed {smoothed}, carried into {carried}, rough left {}",
                    app.review.rough(&table, app.plane).len()
                );
            }
        }
        if let Ok(other) = std::env::var("ECUWB_AFTER") {
            // The open log is the drive before; this one is the drive after.
            frame(&mut app, &ctx, [size[0] as f32, size[1] as f32]);
            if let Some(log) = app.log.as_mut() {
                app.review.keep_log(log);
            }
            app.open_log(std::path::Path::new(&other));
            assert_eq!(app.error, "");
            app.mode = model::Mode::Review;
            app.review.compared.on = true;
            frame(&mut app, &ctx, [size[0] as f32, size[1] as f32]);
            println!(
                "AFTER: {} cells, tally {:?}, average {:?}, problem {:?}",
                app.review.compared.cells.len(),
                app.review.compared.tally(),
                app.review.compared.average(),
                app.review.compared.problem
            );
        }
        if let Ok(other) = std::env::var("ECUWB_KEEP") {
            // Keep the open log's readings, then open another to count with it.
            frame(&mut app, &ctx, [size[0] as f32, size[1] as f32]);
            let alone = app.review.outcome.used;
            if let Some(log) = app.log.as_mut() {
                app.review.keep_log(log);
            }
            app.open_log(std::path::Path::new(&other));
            assert_eq!(app.error, "");
            app.mode = model::Mode::Review;
            frame(&mut app, &ctx, [size[0] as f32, size[1] as f32]);
            println!(
                "KEEP: {alone} readings alone, {} with the second log, {} cells",
                app.review.outcome.used,
                app.review.outcome.cells.len()
            );
        }
        if std::env::var_os("ECUWB_DELAY").is_some() {
            frame(&mut app, &ctx, [size[0] as f32, size[1] as f32]);
            if let Some(log) = app.log.as_mut() {
                app.review.measure_delay(log);
            }
            println!("DELAY: {:?}", app.review.measured_delay);
            let span = |app: &model::App| {
                let ratios = || app.review.outcome.cells.values().map(|cell| cell.ratio);
                (
                    app.review.outcome.cells.len(),
                    ratios().fold(f64::INFINITY, f64::min),
                    ratios().fold(f64::NEG_INFINITY, f64::max),
                )
            };
            println!("DELAY: cells and ratio span before {:?}", span(&app));
            let before = app.review.outcome.used;
            if let Some(Some(found)) = app.review.measured_delay {
                app.review.settings.lambda_delay_seconds = found.seconds;
                app.review.settings.delay_at_rpm = found.rpm;
            }
            frame(&mut app, &ctx, [size[0] as f32, size[1] as f32]);
            println!("DELAY: used {before} -> {}", app.review.outcome.used);
            println!("DELAY: cells and ratio span after {:?}", span(&app));
        }
        if let Ok(wanted) = std::env::var("ECUWB_MAP") {
            app.review.map.on = true;
            frame(&mut app, &ctx, [size[0] as f32, size[1] as f32]);
            let words: Vec<&str> = wanted.split(' ').collect();
            if let Some(found) = app.log.as_ref().and_then(|log| log.find(&words)) {
                app.review.map.channel = Some(found);
            }
            if let Ok(less) = std::env::var("ECUWB_LESS") {
                let words: Vec<&str> = less.split(' ').collect();
                app.review.map.against = app.log.as_ref().and_then(|log| log.find(&words));
                app.review.map.percent = std::env::var_os("ECUWB_PERCENT").is_some();
                println!("LESS: {:?}", app.review.map.against);
            }
            println!(
                "MAP: channel {:?}, {} cells, problem {:?}",
                app.review.map.channel,
                app.review.map.cells.len(),
                app.review.map.problem
            );
        }
        let output = frame(&mut app, &ctx, [size[0] as f32, size[1] as f32]);
        if app.mode == model::Mode::Review {
            if let Some(path) = std::env::var_os("ECUWB_TABLE_FILE") {
                let path = std::path::PathBuf::from(path);
                let _ = std::fs::remove_file(&path);
                app.export_review_table(&path);
                println!("TABLE FILE: {} / {}", app.message, app.error);
                let count = app.apply_review(false);
                println!(
                    "APPLIED {count}: staged {} error {:?}",
                    app.staged_count(),
                    app.error
                );
                if let Some(tune) = std::env::var_os("ECUWB_SAVE") {
                    let tune = std::path::PathBuf::from(tune);
                    let _ = std::fs::remove_file(&tune);
                    app.export_to(&tune);
                    println!("SAVED: {} / {}", app.message, app.error);
                }
                app.mode = model::Mode::Review;
            }
            if let Some(log) = if app.review_live {
                &app.live_log
            } else {
                &app.log
            } {
                for (role, index) in &app.review.bindings {
                    match index.map(|index| &log.channels[index]) {
                        Some(channel) => {
                            println!("  {role:?} = {} [{}]", channel.name, channel.unit)
                        }
                        None => println!("  {role:?} = none"),
                    }
                }
            }
            let outcome = &app.review.outcome;
            println!(
                "review of {:?}: used {} of {}, {} cells, skipped {:?}, problem {:?}, bindings {:?}",
                app.summary().map(|table| table.name.clone()),
                outcome.used,
                outcome.total,
                outcome.cells.len(),
                outcome.skipped,
                outcome.problem,
                app.review.bindings
            );
        }
        if let Some(path) = std::env::var_os("ECUWB_SNAPSHOT") {
            let path = std::path::PathBuf::from(path);
            let _ = std::fs::remove_file(&path);
            snapshot::save_png(&ctx, &output, size, &path).unwrap();
        }
    }
}
