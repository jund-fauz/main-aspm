#![windows_subsystem = "windows"]

mod app;
mod bridge;
mod clasp;
mod clean;
mod config;
mod single_instance;
mod util;

use eframe::egui;

fn main() -> eframe::Result {
    if !single_instance::check() {
        return Ok(());
    }
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(single_instance::WINDOW_TITLE)
        .with_inner_size([920.0, 640.0])
        .with_min_inner_size([760.0, 460.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../packaging/icon-256.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("ASPM", options, Box::new(|cc| Ok(Box::new(app::AspmApp::new(cc)))))
}
