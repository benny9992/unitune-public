#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use ecuworkbench_app::{WorkbenchApp, config_directory, model::ChosenInput};

fn main() -> eframe::Result {
    let (mut tune, mut package, mut config) = (None, None, None);
    let (mut log, mut dbc) = (None, None);
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!(
                "unitune [--tune <file>] [--package <file>] [--log <file>] [--dbc <file>] [--config-dir <directory>]"
            );
            return Ok(());
        } else if arg == "--tune" {
            tune = args.next().map(PathBuf::from);
        } else if arg == "--package" {
            package = args.next().map(PathBuf::from);
        } else if arg == "--dbc" {
            dbc = args.next().map(PathBuf::from);
        } else if arg == "--log" {
            log = args.next().map(PathBuf::from);
        } else if arg == "--config-dir" {
            config = args.next().map(PathBuf::from);
        } else if tune.is_none() {
            tune = Some(PathBuf::from(arg));
        }
    }
    // Only made when no folder was given, so a given one is the only one touched.
    let config = config.or_else(config_directory);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([960.0, 640.0])
            .with_clamp_size_to_monitor_size(true)
            .with_title(concat!("unitune · ", env!("CARGO_PKG_VERSION"))),
        renderer: eframe::Renderer::Glow,
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "unitune",
        options,
        Box::new(move |cc| {
            let mut app = WorkbenchApp::new(&cc.egui_ctx, config);
            if let Some(tune) = tune {
                let extra = package
                    .map(|path| ChosenInput {
                        key: "package",
                        path,
                    })
                    .into_iter()
                    .collect();
                app.state.open_tune(tune, extra);
            }
            if let Some(dbc) = dbc {
                app.state.set_dbc(dbc);
            }
            if let Some(log) = log {
                app.state.start_log(&log);
            }
            Ok(Box::new(app))
        }),
    )
}
