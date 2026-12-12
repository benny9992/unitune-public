//! `unitune-dash`: the dash itself, or `unitune-dash check` to compare a
//! recording with the CAN frames recorded beside it.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};

use ecuworkbench_core::log::can::DbcDocument;
use unitune_dash::channels::ChannelMap;
use unitune_dash::clock::Clock;
use unitune_dash::live::{Live, Worker};
use unitune_dash::recording::{Session, repair};
use unitune_dash::settings::{FILE_NAME, Settings};
use unitune_dash::ui::DashApp;

const HELP: &str = "\
unitune-dash [--data <folder>] [--dbc <file>] [--can <interface> | --replay <candump> [--loop] [--speed <times>]]
             [--gps <port> | --gps pretend | --gps none] [--no-record] [--window]
unitune-dash check --dbc <file> <recording.unilog> [<recording.candump.gz>]

The data folder holds dash.conf (written with defaults the first time),
the recordings in logs/, and boot-times.txt. Without --data it is
dash-data beside the program.";

/// A stop from the system (shutdown, `systemctl stop`) finishes the
/// recording cleanly instead of cutting it off.
#[cfg(target_os = "linux")]
extern "C" fn on_stop(_: libc::c_int) {
    unitune_dash::live::STOP.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn main() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    // SAFETY: the handler only stores to an atomic, which is safe in a
    // signal handler.
    unsafe {
        let handler = on_stop as extern "C" fn(libc::c_int) as libc::sighandler_t;
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
    }
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().map(String::as_str) == Some("check") {
        args.next();
        return check(args.collect());
    }
    let (mut data, mut dbc, mut can, mut replay, mut gps) = (None, None, None, None, None);
    let (mut again, mut speed, mut record, mut window) = (false, 1.0, true, false);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--data" => data = Some(PathBuf::from(value()?)),
            "--dbc" => dbc = Some(PathBuf::from(value()?)),
            "--can" => can = Some(value()?),
            "--replay" => replay = Some(PathBuf::from(value()?)),
            "--gps" => gps = Some(value()?),
            "--speed" => speed = value()?.parse().map_err(|_| "--speed needs a number")?,
            "--loop" => again = true,
            "--no-record" => record = false,
            "--window" => window = true,
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            other => return Err(format!("{other} is not an option.\n{HELP}")),
        }
    }
    let data = data.unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.join("dash-data")))
            .unwrap_or_else(|| PathBuf::from("dash-data"))
    });
    let mut settings = Settings::load_or_create(&data.join(FILE_NAME));
    if let Some(dbc) = dbc {
        settings.dbc = Some(dbc);
    }
    if let Some(can) = can {
        settings.can = can;
    }
    if let Some(gps) = gps {
        settings.gps = (gps != "none").then_some(gps);
    }
    settings.record &= record;
    let dbc_document = match &settings.dbc {
        Some(path) => match std::fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| DbcDocument::from_bytes(&bytes).map_err(|e| e.to_string()))
        {
            Ok(document) => Some(document),
            Err(error) => {
                let hint = if path.exists() {
                    ""
                } else {
                    " Put your DBC in the dash-setup folder on the card's boot drive (Windows shows it with the card in a reader) and start the dash again."
                };
                settings.problems.push(format!(
                    "The DBC {} could not be read: {error}.{hint}",
                    path.display()
                ));
                None
            }
        },
        None => None,
    };
    let map = Arc::new(ChannelMap::new(dbc_document, &settings));
    let clock = Clock::new();
    let live = Arc::new(Mutex::new(Live::new(map.channels.len())));
    let logs = data.join("logs");
    let source_name = match &replay {
        Some(path) => format!("replay of {}", path.display()),
        None => settings.can.clone(),
    };
    let session = if settings.record {
        live.lock().expect("live state").repaired = repair(&logs);
        let source = format!(
            "unitune dash {} · {} · {}",
            env!("CARGO_PKG_VERSION"),
            settings.profile,
            settings
                .dbc
                .as_ref()
                .and_then(|path| path.file_name())
                .map_or("no DBC".into(), |name| name.to_string_lossy().into_owned())
        );
        let bus = if replay.is_some() {
            "replay"
        } else {
            &settings.can
        };
        match Session::start(&logs, &settings.profile, &source, &map.channels, bus) {
            Ok(session) => Some(session),
            Err(error) => {
                live.lock().expect("live state").recording = Some(unitune_dash::live::Recording {
                    file: String::new(),
                    bytes: 0,
                    error: Some(format!("Recording could not start: {error}")),
                });
                None
            }
        }
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    if replay.is_none() {
        live.lock().expect("live state").bitrate = unitune_dash::socketcan::bitrate(&settings.can);
    }
    let (events, received) = mpsc::channel();
    match replay {
        Some(path) => {
            let (events, clock) = (events.clone(), clock);
            std::thread::spawn(move || {
                unitune_dash::replay::run(path, again, speed, clock, events)
            });
        }
        None => {
            #[cfg(target_os = "linux")]
            {
                let (events, interface) = (events.clone(), settings.can.clone());
                std::thread::spawn(move || unitune_dash::socketcan::run(interface, clock, events));
            }
            #[cfg(not(target_os = "linux"))]
            let _ = events.send(unitune_dash::live::Event::CanNote(
                "No CAN dump to play: drag one onto try-dash.cmd, or start with --replay <dump>."
                    .into(),
            ));
        }
    }
    match settings.gps.clone() {
        Some(port) if port == unitune_dash::gps::PRETEND => {
            let events = events.clone();
            std::thread::spawn(move || unitune_dash::gps::pretend(clock, events));
        }
        #[cfg(target_os = "linux")]
        Some(port) => {
            let events = events.clone();
            std::thread::spawn(move || unitune_dash::gps::run(port, clock, events));
        }
        _ => {}
    }
    // Kept until the window closes, so a replay that ends does not end the
    // recording; the dash is still on and still a power cycle.
    let stop = events;
    let worker = Worker {
        map: map.clone(),
        live: live.clone(),
        clock,
        session,
        interface: settings.can.clone(),
    };
    let worker = std::thread::spawn(move || worker.run(received));
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([800.0, 480.0])
        .with_title("unitune dash");
    if !window {
        viewport = viewport.with_fullscreen(true).with_decorations(false);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let mut app = DashApp::new(map, live, settings, Some(data), window, source_name);
    if !window && cfg!(target_os = "linux") {
        app.touch = unitune_dash::ui::touch_screen();
    }
    let result = eframe::run_native("unitune dash", options, Box::new(|_| Ok(Box::new(app))))
        .map_err(|error| error.to_string());
    // Closing the window finishes the recording; the readers stop when
    // their next send finds the worker gone.
    let _ = stop.send(unitune_dash::live::Event::Stop);
    let _ = worker.join();
    result
}

fn check(args: Vec<String>) -> Result<(), String> {
    let mut dbc = None;
    let mut files = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--dbc" {
            dbc = args.next().map(PathBuf::from);
        } else {
            files.push(PathBuf::from(arg));
        }
    }
    let (Some(dbc), Some(unilog)) = (dbc, files.first().cloned()) else {
        return Err(HELP.into());
    };
    let candump = files.get(1).cloned().unwrap_or_else(|| {
        let name = unilog.to_string_lossy();
        PathBuf::from(format!(
            "{}.candump.gz",
            name.strip_suffix(".unilog").unwrap_or(&name)
        ))
    });
    let report = unitune_dash::check::check(&dbc, &unilog, &candump)?;
    println!("{}", report.text());
    if report.passed() {
        Ok(())
    } else {
        Err("The recording does not match.".into())
    }
}
