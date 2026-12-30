//! The window of the setup, where the user chooses the folder.

use crate::i18n::{tr, trf};
use crate::install::{NAME, Places, chosen_folder};
use crate::theme;
use crate::update::Version;
use eframe::egui::{
    self, Align, Button, CentralPanel, Frame, Key, Layout, RichText, TextEdit, Ui, ViewportCommand,
};
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Setup {
    places: Places,
    /// The program file to install, which is the setup itself.
    program: PathBuf,
    /// Version that is replaced.
    old: Option<String>,
    dir: String,
    desktop: bool,
    /// Start the program when it is installed.
    pub start: bool,
    error: Option<String>,
}

impl Setup {
    pub fn new(places: Places, program: PathBuf, dir: &Path, desktop: bool) -> Self {
        Self {
            old: places.installed_version(),
            dir: dir.display().to_string(),
            places,
            program,
            desktop,
            start: true,
            error: None,
        }
    }

    fn install(&self) -> Result<(), String> {
        let program = std::fs::read(&self.program).map_err(|e| {
            trf!(
                "error.cannot_read",
                path = self.program.display(),
                error = e
            )
        })?;
        let dir = Path::new(self.dir.trim());
        let places = self.places.install(&program, dir, self.desktop)?;
        if self.start {
            Command::new(places.exe())
                .spawn()
                .map_err(|e| trf!("setup.does_not_start", error = e))?;
        }
        Ok(())
    }

    fn choose_folder(&mut self, frame: &eframe::Frame) {
        // Starts in the nearest folder that exists already.
        let current = PathBuf::from(self.dir.trim());
        let start = current.ancestors().find(|dir| dir.is_dir());
        let mut dialog = rfd::FileDialog::new().set_parent(frame);
        if let Some(start) = start {
            dialog = dialog.set_directory(start);
        }
        if let Some(folder) = dialog.set_title(tr("setup.choose_folder")).pick_folder() {
            self.dir = chosen_folder(&folder).display().to_string();
        }
    }

    fn form(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let new = Version::current();
        let title = match &self.old {
            Some(old) if *old != new.to_string() => {
                trf!("setup.title_replace", program = NAME, old = old, new = new)
            }
            Some(_) => trf!("setup.title_again", program = NAME, new = new),
            None => trf!("setup.title_install", program = NAME, new = new),
        };
        ui.label(RichText::new(title).size(20.0).color(theme::ACCENT));
        ui.add_space(14.0);
        ui.label(tr("setup.folder"));
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr("setup.change_folder")).clicked() {
                    self.choose_folder(frame);
                }
                let field = TextEdit::singleline(&mut self.dir);
                ui.add(field.desired_width(f32::INFINITY));
            });
        });
        ui.add_space(8.0);
        ui.checkbox(&mut self.desktop, tr("setup.desktop_shortcut"));
        ui.add_space(8.0);
        let hint = if self.old.is_some() && !self.places.is_in(Path::new(self.dir.trim())) {
            trf!("setup.moves_hint", path = self.places.dir().display())
        } else {
            tr("setup.start_menu_hint").into()
        };
        ui.label(RichText::new(hint).color(theme::WEAK_TEXT));
        if let Some(error) = &self.error {
            ui.add_space(8.0);
            ui.label(RichText::new(error).color(theme::ERROR));
        }
    }
}

impl eframe::App for Setup {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let panel = Frame::new()
            .fill(theme::PANEL_BACKGROUND)
            .inner_margin(20.0);
        let (mut install, mut cancel) = (false, false);
        egui::Panel::bottom("buttons")
            .frame(panel)
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    cancel = ui.button(tr("common.cancel")).clicked();
                    let text = RichText::new(tr("setup.install")).color(theme::SUCCESS);
                    install = ui.add(Button::new(text)).clicked();
                });
            });
        CentralPanel::default()
            .frame(panel)
            .show(ui, |ui| self.form(ui, frame));

        cancel |= ctx.input(|i| i.key_pressed(Key::Escape));
        if install {
            self.error = self.install().err();
        }
        if cancel || (install && self.error.is_none()) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

/// Shows the window until the user is done.
pub fn run(setup: Setup) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(tr("setup.window_title"))
            .with_inner_size([580.0, 290.0])
            .with_resizable(false)
            .with_maximize_button(false)
            .with_icon(theme::icon()),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "FerroSharp Setup",
        options,
        Box::new(|context| {
            theme::apply(&context.egui_ctx);
            Ok(Box::new(setup))
        }),
    )
    .map_err(|e| trf!("setup.window_failed", error = e))
}
