//! Colours, fonts and the window icon.

use crate::lexer::Token;
use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily};
use std::sync::Arc;

pub const EDITOR_BACKGROUND: Color32 = Color32::from_rgb(30, 30, 30);
pub const PANEL_BACKGROUND: Color32 = Color32::from_rgb(37, 37, 38);
pub const TEXT: Color32 = Color32::from_rgb(220, 220, 220);
pub const WEAK_TEXT: Color32 = Color32::from_rgb(140, 140, 140);
pub const LINE_NUMBER: Color32 = Color32::from_rgb(110, 118, 129);
pub const CURRENT_LINE: Color32 = Color32::from_rgb(40, 40, 42);
pub const SELECTION: Color32 = Color32::from_rgb(38, 79, 120);
pub const MATCH: Color32 = Color32::from_rgb(98, 72, 36);
pub const CURRENT_MATCH: Color32 = Color32::from_rgb(160, 104, 24);
pub const BRACKET: Color32 = Color32::from_rgb(70, 74, 80);
pub const ERROR: Color32 = Color32::from_rgb(244, 100, 95);
pub const WARNING: Color32 = Color32::from_rgb(220, 180, 90);
pub const SUCCESS: Color32 = Color32::from_rgb(115, 200, 125);
pub const ACCENT: Color32 = Color32::from_rgb(222, 130, 70);

pub fn token_color(token: Token) -> Color32 {
    match token {
        Token::Keyword => Color32::from_rgb(86, 156, 214),
        Token::ControlKeyword => Color32::from_rgb(216, 160, 223),
        Token::Type => Color32::from_rgb(78, 201, 176),
        Token::Method => Color32::from_rgb(220, 220, 170),
        Token::String => Color32::from_rgb(214, 157, 133),
        Token::Comment => Color32::from_rgb(106, 153, 85),
        Token::DocComment => Color32::from_rgb(96, 139, 78),
        Token::Number => Color32::from_rgb(181, 206, 168),
        Token::Preprocessor => Color32::from_rgb(155, 155, 155),
        Token::Tag => Color32::from_rgb(86, 156, 214),
        Token::Attribute => Color32::from_rgb(156, 220, 254),
    }
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.set_fonts(fonts());
    ctx.options_mut(|options| options.zoom_with_keyboard = false);
    ctx.all_styles_mut(|style| {
        style.visuals.panel_fill = PANEL_BACKGROUND;
        style.visuals.window_fill = Color32::from_rgb(45, 45, 48);
        style.visuals.extreme_bg_color = EDITOR_BACKGROUND;
        style.visuals.override_text_color = Some(TEXT);
        style.visuals.selection.bg_fill = SELECTION;
        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        // Scroll bars that reserve their space instead of covering text.
        style.spacing.scroll = egui::style::ScrollStyle::solid();
        style.interaction.selectable_labels = false;
        style.animation_time = 0.0;
    });
}

/// Uses the fonts Windows ships, so none need to be bundled. The defaults of
/// egui stay as fallback.
fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let dir = std::path::Path::new(&windows).join("Fonts");
    let candidates = [
        (FontFamily::Proportional, ["segoeui.ttf"].as_slice()),
        (
            FontFamily::Monospace,
            ["CascadiaMono.ttf", "consola.ttf"].as_slice(),
        ),
    ];
    for (family, names) in candidates {
        let found = names
            .iter()
            .find_map(|name| Some((*name, std::fs::read(dir.join(name)).ok()?)));
        if let Some((name, bytes)) = found {
            fonts
                .font_data
                .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, name.to_owned());
        }
    }
    fonts
}

/// A `#` on a rust coloured tile, drawn in code.
pub fn icon() -> egui::IconData {
    const SIZE: i32 = 64;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let corner = |v: i32| (12 - v).max(v - (SIZE - 13)).max(0);
            let outside = corner(x).pow(2) + corner(y).pow(2) > 144;
            // The vertical bars lean to the right like in the C# logo.
            let slant = x + (y - SIZE / 2) / 6;
            let bar = |v: i32| (21..27).contains(&v) || (37..43).contains(&v);
            let inside = (13..51).contains(&x) && (13..51).contains(&y);
            let pixel = if outside {
                [0; 4]
            } else if inside && (bar(slant) || bar(y)) {
                [255, 255, 255, 255]
            } else {
                [183, 82, 36, 255]
            };
            rgba.extend_from_slice(&pixel);
        }
    }
    egui::IconData {
        rgba,
        width: SIZE as u32,
        height: SIZE as u32,
    }
}
