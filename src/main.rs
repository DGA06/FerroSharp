#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod build;
mod document;
mod editor;
mod encoding;
mod lexer;
mod settings;
mod solution;
mod tab;
mod theme;
mod tree;
#[cfg(test)]
mod ui_tests;

use eframe::egui;

fn main() -> eframe::Result {
    let path = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FerroSharp")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([640.0, 400.0])
            .with_icon(theme::icon()),
        ..Default::default()
    };
    eframe::run_native(
        "FerroSharp",
        options,
        Box::new(|context| {
            theme::apply(&context.egui_ctx);
            Ok(Box::new(app::App::new(path)))
        }),
    )
}
