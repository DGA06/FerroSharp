//! The settings page. Changes apply at once, there is nothing to confirm.

use crate::i18n::{Choice, Language, tr, trf};
use crate::settings::{AUTOSAVE_SECONDS, FONT_SIZES, Settings, ZOOMS};
use crate::theme;
use crate::update::Version;
use eframe::egui::{
    self, Align, ComboBox, DragValue, Layout, RichText, ScrollArea, Ui, UiBuilder, vec2,
};

const WIDTH: f32 = 640.0;
const CONTROL_WIDTH: f32 = 180.0;

/// What the window has to do after showing the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Request {
    Close,
    CheckUpdates,
    Licenses,
}

/// `checking` is true while a search for updates is running.
pub fn show(ui: &mut Ui, settings: &mut Settings, checking: bool) -> Option<Request> {
    let mut request = None;
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        // Not a margin of a frame, those are limited to 127.
        let side = ((ui.available_width() - WIDTH) / 2.0).max(16.0);
        let area = ui.available_rect_before_wrap().shrink2(vec2(side, 0.0));
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            ui.add_space(20.0);
            ui.horizontal(|ui| {
                let title = tr("settings.title");
                ui.label(RichText::new(title).size(24.0).color(theme::ACCENT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(tr("common.close")).clicked() {
                        request = Some(Request::Close);
                    }
                });
            });
            general(ui, settings);
            editor(ui, settings);
            build(ui, settings);
            about(ui, settings, checking, &mut request);
            ui.add_space(24.0);
            let reset = tr("settings.reset");
            if ui.button(reset).clicked() {
                settings.reset();
            }
            ui.add_space(20.0);
        });
    });
    request
}

fn general(ui: &mut Ui, settings: &mut Settings) {
    section(ui, tr("settings.general"));
    let automatic = trf!(
        "settings.language_automatic",
        name = Choice::Automatic.language().name()
    );
    let name = |choice: Choice| match choice {
        Choice::Automatic => automatic.clone(),
        Choice::Fixed(language) => language.name().to_owned(),
    };
    let hint = tr("settings.language_hint");
    // Whoever cannot read the current language has to find this one.
    row(ui, tr("settings.language"), hint, |ui| {
        let choices: Vec<Choice> = std::iter::once(Choice::Automatic)
            .chain(Language::all().map(Choice::Fixed))
            .collect();
        choose(ui, "language", &mut settings.language, &choices, name);
    });
    row(ui, tr("settings.zoom"), "", |ui| {
        let name = |zoom: f32| format!("{:.0} %", zoom * 100.0);
        choose(ui, "zoom", &mut settings.zoom, &ZOOMS, name);
    });
    check(
        ui,
        &mut settings.reopen_last,
        tr("settings.reopen"),
        tr("settings.reopen_hint"),
    );
}

fn editor(ui: &mut Ui, settings: &mut Settings) {
    section(ui, tr("settings.editor"));
    let hint = tr("settings.font_size_hint");
    row(ui, tr("settings.font_size"), hint, |ui| {
        let value = DragValue::new(&mut settings.font_size)
            .range(FONT_SIZES)
            .max_decimals(1)
            .speed(0.1);
        ui.add(value);
    });
    let hint = tr("settings.autosave_hint");
    let title = tr("settings.autosave");
    row(ui, title, hint, |ui| {
        let value = DragValue::new(&mut settings.autosave_seconds)
            .range(AUTOSAVE_SECONDS)
            .fixed_decimals(1)
            .speed(0.02)
            .suffix(" s");
        ui.add(value);
    });
}

fn build(ui: &mut Ui, settings: &mut Settings) {
    section(ui, tr("settings.build"));
    check(
        ui,
        &mut settings.show_output,
        tr("settings.show_output"),
        tr("settings.show_output_hint"),
    );
}

fn about(ui: &mut Ui, settings: &mut Settings, checking: bool, request: &mut Option<Request>) {
    section(ui, tr("settings.about"));
    check(
        ui,
        &mut settings.check_updates,
        tr("settings.check_updates"),
        tr("settings.check_updates_hint"),
    );
    let version = format!("FerroSharp {}", Version::current());
    row(ui, &version, "", |ui| {
        if ui.button(tr("common.licenses")).clicked() {
            *request = Some(Request::Licenses);
        }
        let search = egui::Button::new(tr("settings.check_now"));
        if ui.add_enabled(!checking, search).clicked() {
            *request = Some(Request::CheckUpdates);
        }
    });
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(20.0);
    ui.label(RichText::new(title).size(17.0));
    ui.separator();
}

fn hint_label(ui: &mut Ui, hint: &str) {
    if !hint.is_empty() {
        let hint = RichText::new(hint).size(12.0).color(theme::WEAK_TEXT);
        ui.add(egui::Label::new(hint).wrap());
    }
}

/// Text on the left, the control on the right.
fn row(ui: &mut Ui, title: &str, hint: &str, control: impl FnOnce(&mut Ui)) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let width = (ui.available_width() - CONTROL_WIDTH).max(120.0);
        ui.vertical(|ui| {
            ui.set_width(width);
            ui.add(egui::Label::new(title).wrap());
            hint_label(ui, hint);
        });
        ui.with_layout(Layout::right_to_left(Align::Center), control);
    });
}

fn check(ui: &mut Ui, value: &mut bool, title: &str, hint: &str) {
    ui.add_space(6.0);
    ui.checkbox(value, title);
    ui.horizontal(|ui| {
        // Lines the hint up with the text of the checkbox.
        ui.add_space(ui.spacing().icon_width + ui.spacing().icon_spacing);
        ui.vertical(|ui| hint_label(ui, hint));
    });
}

fn choose<T: Copy + PartialEq, N: Into<egui::WidgetText>>(
    ui: &mut Ui,
    id: &str,
    value: &mut T,
    choices: &[T],
    name: impl Fn(T) -> N,
) {
    ComboBox::from_id_salt(id)
        .width(CONTROL_WIDTH - 16.0)
        .selected_text(name(*value))
        .show_ui(ui, |ui| {
            for choice in choices {
                ui.selectable_value(value, *choice, name(*choice));
            }
        });
}
