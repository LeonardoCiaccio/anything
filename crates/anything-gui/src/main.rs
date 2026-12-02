//! Anything — instant desktop search for file names and file contents.
// No console window on Windows for the release build.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod icon_art;
mod icons;
mod platform;
mod preview;
mod results;
mod settings;
mod theme;
mod workers;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anything_core::config::DataPaths;
use anything_core::engine::{Engine, EngineOptions};
use eframe::egui;

const RENDERER_VAR: &str = "ANYTHING_RENDERER";

const USAGE: &str = "\
Anything — find files by name and by content, instantly.

Usage: anything [OPTIONS] [QUERY]

Options:
      --data-dir <DIR>  Keep configuration and index in DIR
  -v, --verbose         Also write log messages to the terminal
  -h, --help            Show this help
  -V, --version         Show the version

Use anything-cli to search and index from the command line.
";

struct Args {
    data_dir: Option<PathBuf>,
    query: Option<String>,
    verbose: bool,
}

enum Parsed {
    Run(Args),
    /// Print this and exit successfully.
    Print(String),
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Parsed, String> {
    let mut parsed = Args {
        data_dir: None,
        query: None,
        verbose: false,
    };
    let mut words: Vec<String> = Vec::new();
    let mut args = args;
    let mut only_words = false;
    while let Some(arg) = args.next() {
        if only_words {
            words.push(arg);
            continue;
        }
        match arg.as_str() {
            "--" => only_words = true,
            "-h" | "--help" => return Ok(Parsed::Print(USAGE.to_string())),
            "-V" | "--version" => {
                return Ok(Parsed::Print(format!(
                    "anything {}\n",
                    env!("CARGO_PKG_VERSION")
                )))
            }
            "-v" | "--verbose" => parsed.verbose = true,
            "--data-dir" => {
                let dir = args.next().ok_or("--data-dir needs a folder")?;
                parsed.data_dir = Some(PathBuf::from(dir));
            }
            other => {
                if let Some(dir) = other.strip_prefix("--data-dir=") {
                    parsed.data_dir = Some(PathBuf::from(dir));
                } else if other.starts_with("--") {
                    return Err(format!("unknown option {other}"));
                } else {
                    words.push(arg);
                }
            }
        }
    }
    if !words.is_empty() {
        parsed.query = Some(words.join(" "));
    }
    Ok(Parsed::Run(parsed))
}

/// Tell the user about a problem that prevents the program from starting.
fn fatal(message: &str) {
    log::error!("{message}");
    eprintln!("anything: {message}");
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Anything")
        .set_description(message)
        .show();
}

fn main() -> ExitCode {
    // Must come first: the same executable serves as extraction worker.
    anything_core::worker::run_if_worker();

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(raw_args.iter().cloned()) {
        Ok(Parsed::Run(args)) => args,
        Ok(Parsed::Print(text)) => {
            print!("{text}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("anything: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let paths = match &args.data_dir {
        Some(dir) => DataPaths::in_dir(dir),
        None => DataPaths::default_locations(),
    };
    anything_core::logging::init(
        if args.verbose {
            log::LevelFilter::Debug
        } else {
            log::LevelFilter::Info
        },
        Some(&paths.log_file()),
        args.verbose || cfg!(debug_assertions),
    );
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("panic: {info}");
        default_hook(info);
    }));
    log::info!("Anything {} starting", env!("CARGO_PKG_VERSION"));

    let window_state = paths.config_file.with_file_name("window.ron");
    let engine = match Engine::open(EngineOptions {
        paths,
        read_only: false,
        worker_exe: std::env::current_exe().ok(),
        live: true,
    }) {
        Ok(engine) => Arc::new(engine),
        Err(e) => {
            fatal(&format!("Anything cannot open its index.\n\n{e}"));
            return ExitCode::FAILURE;
        }
    };

    let forced = std::env::var(RENDERER_VAR).ok();
    let renderer = match forced.as_deref() {
        Some("glow") | Some("opengl") => eframe::Renderer::Glow,
        _ => eframe::Renderer::Wgpu,
    };
    let viewport = egui::ViewportBuilder::default()
        .with_title("Anything")
        .with_app_id("anything")
        .with_inner_size([1180.0, 720.0])
        .with_min_inner_size([680.0, 380.0])
        .with_icon(Arc::new(icons::app_icon(256)));
    let options = eframe::NativeOptions {
        viewport,
        renderer,
        persist_window: true,
        persistence_path: Some(window_state),
        ..Default::default()
    };
    let app_engine = engine.clone();
    let query = args.query.clone();
    let result = eframe::run_native(
        "Anything",
        options,
        Box::new(move |cc| Ok(Box::new(app::AnythingApp::new(cc, app_engine, query)))),
    );
    engine.shutdown();
    drop(engine);

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::error!("cannot show the window ({renderer:?}): {e}");
            if forced.is_none() && matches!(renderer, eframe::Renderer::Wgpu) {
                // No usable GPU API for the default renderer: try OpenGL.
                if let Ok(exe) = std::env::current_exe() {
                    let relaunched = std::process::Command::new(exe)
                        .args(&raw_args)
                        .env(RENDERER_VAR, "glow")
                        .spawn();
                    if relaunched.is_ok() {
                        return ExitCode::SUCCESS;
                    }
                }
            }
            fatal(&format!("Anything cannot create its window.\n\n{e}"));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(list: &[&str]) -> Result<Parsed, String> {
        parse_args(list.iter().map(|s| s.to_string()))
    }

    #[test]
    fn arguments() {
        let Ok(Parsed::Run(args)) = parse(&["--data-dir", "/tmp/x", "quarterly", "report"]) else {
            panic!("expected a run");
        };
        assert_eq!(
            args.data_dir.as_deref(),
            Some(std::path::Path::new("/tmp/x"))
        );
        assert_eq!(args.query.as_deref(), Some("quarterly report"));
        assert!(!args.verbose);

        let Ok(Parsed::Run(args)) = parse(&["--data-dir=/d", "-v", "--", "--odd"]) else {
            panic!("expected a run");
        };
        assert_eq!(args.data_dir.as_deref(), Some(std::path::Path::new("/d")));
        assert_eq!(args.query.as_deref(), Some("--odd"));
        assert!(args.verbose);

        assert!(matches!(parse(&["--help"]), Ok(Parsed::Print(_))));
        assert!(matches!(parse(&["--version"]), Ok(Parsed::Print(_))));
        assert!(parse(&["--nope"]).is_err());
        assert!(parse(&["--data-dir"]).is_err());
    }
}
