#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    mc_launcher::logging::init();

    if let Err(err) = mc_launcher::app::run() {
        tracing::error!(%err, "Launcher exited with error");
        std::process::exit(1);
    }
}
