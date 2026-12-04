#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod renamer;
mod worker;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1020.0, 800.0])
            .with_min_inner_size([840.0, 650.0]),
        ..Default::default()
    };

    eframe::run_native(
        "音MAD用 高精度セリフ自動リネームツール (Rust版)",
        options,
        Box::new(|cc| Ok(Box::new(app::OtoMadRenamerApp::new(cc)))),
    )
}
