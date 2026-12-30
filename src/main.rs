#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod build;
mod document;
mod editor;
mod encoding;
mod i18n;
mod incremental;
#[cfg(windows)]
mod install;
mod lexer;
mod licenses;
mod preferences;
mod settings;
#[cfg(windows)]
mod setup;
mod solution;
mod tab;
mod theme;
mod tree;
#[cfg(test)]
mod ui_tests;
mod update;

use eframe::egui;

fn main() -> eframe::Result {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    i18n::set_language(settings::Settings::load().language.language());
    #[cfg(windows)]
    {
        if let Some(code) = install::handle(&arguments) {
            std::process::exit(code);
        }
        install::mark_running();
        install::refresh();
    }
    let path = arguments.first().map(std::path::PathBuf::from);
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
            let mut app = app::App::new(path);
            app.look_for_updates(&context.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}
