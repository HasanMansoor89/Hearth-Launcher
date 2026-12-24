#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    hearth_launcher::logging::init();

    if let Err(err) = hearth_launcher::app::run() {
        tracing::error!(%err, "Launcher exited with error");
        std::process::exit(1);
    }
}
