#![windows_subsystem = "windows"]

mod app;
mod bridge;
mod clasp;
mod claspignore;
mod clean;
mod compat;
mod config;
mod recycle;
mod single_instance;
mod sync;
mod util;

fn main() {
    if !single_instance::check() {
        return;
    }
    if let Err(err) = windows_reactor::App::run_component::<app::AspmApp>(()) {
        single_instance::show_startup_error(
            "ASPM failed to start",
            &format!("Could not start the Windows UI runtime:\n\n{err}"),
        );
    }
}
