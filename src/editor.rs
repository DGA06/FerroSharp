//! The code editor widget. Only visible lines and columns are laid out, so its
//! cost does not depend on the size of the file.

use crate::build::Severity;
use crate::document::{Document, Move, cell_columns};
use crate::lexer::Span;
use crate::theme;
use eframe::egui::{
    self, Align2, Color32, CursorIcon, Event, FontId, Id, ImeEvent, Key, Modifiers, Pos2, Rect,
    Response, ScrollArea, Sense, Stroke, StrokeKind, TextFormat, Ui, Vec2, pos2, vec2,
};
use std::ops::Range;

/// Per tab view state.
#[derive(Default)]
pub struct View {
    offset: Vec2,
    /// Bring the cursor into view on the next frame.
    reveal: Option<Reveal>,
    /// Widest line seen so far, in cells; sizes the horizontal scroll bar.
    widest: usize,
    /// `Ctrl+K` was pressed and waits for its second key.
    chord: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Reveal {
    Nearest,
    Center,
}

impl View {
    pub fn new(document: &Document) -> Self {
        let widest = (0..document.line_count())
            .map(|line| document.line_len(line))
            .max()
            .unwrap_or(0);
        Self {
            widest,
            ..Default::default()
        }
    }

    pub fn reveal_center(&mut self) {
        self.reveal = Some(Reveal::Center);
    }
}

/// A build message shown inside the text. Line and column are zero based.
pub struct Mark {
    pub line: usize,
    pub column: usize,
    pub severity: Severity,
    pub message: String,
}

pub struct Decorations<'a> {
    pub matches: &'a [Range<usize>],
    pub marks: &'a [Mark],
}

pub fn show(
    ui: &mut Ui,
    id: Id,
    document: &mut Document,
    view: &mut View,
    font_size: f32,
    decorations: &Decorations,
) -> Response {
    let font = FontId::monospace(font_size);
    let (cell, line_height) = ui.ctx().fonts_mut(|fonts| {
        // Averaged, because advances of a run may differ from a single glyph.
        let run = fonts.layout_no_wrap("0".repeat(100), font.clone(), Color32::WHITE);
        let height = (fonts.row_height(&font) * 1.15).round();
        (run.size().x / 100.0, height)
    });

    let full = ui.available_rect_before_wrap();
    let digits = document.line_count().max(1000).ilog10() as f32 + 1.0;
    let gutter_width = (digits + 3.0) * cell;
    let (gutter, text_rect) = full.split_left_right_at_x(full.left() + gutter_width);
    ui.painter()
        .rect_filled(full, 0.0, theme::EDITOR_BACKGROUND);

    let bar = ui.spacing().scroll.allocated_width();
    let visible = (text_rect.size() - Vec2::splat(bar)).max(vec2(cell, line_height));
    let page = ((visible.y / line_height) as usize)
        .saturating_sub(1)
        .max(1);

    if ui.memory(|m| m.has_focus(id)) {
        let filter = egui::EventFilter {
            tab: true,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        if handle_events(ui, document, view, page) {
            view.reveal.get_or_insert(Reveal::Nearest);
        }
    }

    let mut area = ScrollArea::both().id_salt(id).auto_shrink(false);
    if let Some(reveal) = view.reveal.take() {
        area = area.scroll_offset(reveal_offset(
            document,
            view.offset,
            visible,
            vec2(cell, line_height),
            reveal,
        ));
    }

    let mut text_ui = ui.new_child(egui::UiBuilder::new().max_rect(text_rect));
    let output = area.show_viewport(&mut text_ui, |ui, viewport| {
        let origin = ui.max_rect().min;
        let content = vec2(
            (view.widest + 8) as f32 * cell,
            // Allow scrolling the last line up into the middle.
            document.line_count() as f32 * line_height + visible.y * 0.5,
        );
        ui.set_min_size(content);
        let response = ui
            .interact(ui.clip_rect(), id, Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::Text);
        handle_pointer(
            ui,
            &response,
            document,
            view,
            origin,
            vec2(cell, line_height),
        );
        paint(
            ui,
            document,
            view,
            decorations,
            &Layout {
                origin,
                viewport,
                cell,
                line_height,
                font: font.clone(),
            },
            response.has_focus(),
        );
        response
    });
    view.offset = output.state.clamped_offset();
    let response = output.inner;

    paint_gutter(
        ui,
        gutter,
        document,
        decorations,
        view.offset.y,
        line_height,
        &font,
    );
    if let Some(pointer) = response.hover_pos() {
        let line = ((pointer.y - text_rect.top() + view.offset.y) / line_height) as usize;
        let messages: Vec<&str> = decorations
            .marks
            .iter()
            .filter(|mark| mark.line == line)
            .map(|mark| mark.message.as_str())
            .collect();
        if !messages.is_empty() {
            return response.on_hover_text_at_pointer(messages.join("\n"));
        }
    }
    response
}

struct Layout {
    origin: Pos2,
    viewport: Rect,
    cell: f32,
    line_height: f32,
    font: FontId,
}

fn reveal_offset(
    document: &Document,
    offset: Vec2,
    visible: Vec2,
    cell: Vec2,
    reveal: Reveal,
) -> Vec2 {
    let (line, column) = document.position(document.cursor());
    let x = cell_columns(&document.line_chars(line))[column] as f32 * cell.x;
    let y = line as f32 * cell.y;
    let follow =
        |offset: f32, start: f32, end: f32, size: f32| offset.min(start).max(end - size).max(0.0);
    let centered = reveal == Reveal::Center && (y < offset.y || y + cell.y > offset.y + visible.y);
    vec2(
        follow(offset.x, x - 4.0 * cell.x, x + 6.0 * cell.x, visible.x),
        if centered {
            (y - visible.y / 2.0).max(0.0)
        } else {
            follow(offset.y, y, y + cell.y, visible.y)
        },
    )
}

fn handle_pointer(
    ui: &Ui,
    response: &Response,
    document: &mut Document,
    view: &mut View,
    origin: Pos2,
    cell: Vec2,
) {
    let Some(pointer) = response.interact_pointer_pos() else {
        return;
    };
    let at = pointer - origin;
    let line = (at.y / cell.y).max(0.0) as usize;
    let column = (at.x / cell.x).round().max(0.0) as usize;
    let pos = if line >= document.line_count() {
        document.offset(usize::MAX, usize::MAX)
    } else {
        document.offset_at_visual(line, column)
    };
    let (pressed, secondary, shift) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.secondary_pressed(),
            i.modifiers.shift,
        )
    });
    if response.triple_clicked() {
        document.select(document.line_range(document.position(pos).0));
    } else if response.double_clicked() {
        document.select(document.word_at(pos));
    } else if pressed {
        document.set_cursor(pos, shift);
        response.request_focus();
    } else if secondary {
        // A right click inside the selection keeps it for the context menu.
        if !document.selection().contains(&pos) {
            document.set_cursor(pos, false);
        }
        response.request_focus();
    } else if response.dragged_by(egui::PointerButton::Primary)
        && response.drag_delta() != Vec2::ZERO
        || (response.dragged_by(egui::PointerButton::Primary) && !ui.clip_rect().contains(pointer))
    {
        document.set_cursor(pos, true);
        view.reveal = Some(Reveal::Nearest);
        ui.ctx().request_repaint();
    }
}

/// Applies keyboard input. Returns whether the cursor should be revealed.
fn handle_events(ui: &Ui, document: &mut Document, view: &mut View, page: usize) -> bool {
    let events = ui.input(|i| i.events.clone());
    let mut acted = false;
    for event in events {
        let chord = std::mem::take(&mut view.chord);
        match event {
            Event::Copy if chord => document.toggle_comment(Some(true)),
            Event::Copy => {
                ui.ctx().copy_text(document.copy());
                continue;
            }
            Event::Cut => ui.ctx().copy_text(document.cut()),
            Event::Paste(text) => document.insert(&text),
            Event::Text(text) => document.type_text(&text),
            Event::Ime(ImeEvent::Commit(text)) => document.type_text(&text),
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                if !handle_key(key, modifiers, chord, document, view, page) {
                    continue;
                }
            }
            _ => {
                // Key releases and mouse movement do not end a chord.
                view.chord = chord;
                continue;
            }
        }
        acted = true;
    }
    acted
}

fn handle_key(
    key: Key,
    modifiers: Modifiers,
    chord: bool,
    document: &mut Document,
    view: &mut View,
    page: usize,
) -> bool {
    let Modifiers {
        ctrl, shift, alt, ..
    } = modifiers;
    if alt {
        return false;
    }
    let mut movement = |movement| document.move_cursor(movement, shift);
    match key {
        Key::C if ctrl && chord => document.toggle_comment(Some(true)),
        Key::U if ctrl && chord => document.toggle_comment(Some(false)),
        Key::K if ctrl => {
            view.chord = true;
            return false;
        }
        Key::ArrowLeft if ctrl => movement(Move::WordLeft),
        Key::ArrowRight if ctrl => movement(Move::WordRight),
        Key::ArrowLeft => movement(Move::Left),
        Key::ArrowRight => movement(Move::Right),
        Key::ArrowUp if !ctrl => movement(Move::Up(1)),
        Key::ArrowDown if !ctrl => movement(Move::Down(1)),
        Key::PageUp if !ctrl => movement(Move::Up(page)),
        Key::PageDown if !ctrl => movement(Move::Down(page)),
        Key::Home if ctrl => movement(Move::Start),
        Key::End if ctrl => movement(Move::End),
        Key::Home => movement(Move::LineStart),
        Key::End => movement(Move::LineEnd),
        Key::Backspace => document.backspace(ctrl),
        Key::Delete => document.delete(ctrl),
        Key::Enter if !ctrl => document.newline(),
        Key::Tab if shift && !ctrl => document.outdent(),
        Key::Tab if !ctrl => document.tab(),
        Key::A if ctrl => {
            document.select_all();
            return false;
        }
        Key::D if ctrl => document.duplicate(),
        Key::Z if ctrl && shift => document.redo(),
        Key::Z if ctrl => document.undo(),
        Key::Y if ctrl => document.redo(),
        _ => return false,
    }
    true
}

fn paint(
    ui: &Ui,
    document: &Document,
    view: &mut View,
    decorations: &Decorations,
    layout: &Layout,
    focused: bool,
) {
    let Layout {
        origin,
        viewport,
        cell,
        line_height,
        ..
    } = *layout;
    let painter = ui.painter();
    let first = (viewport.top() / line_height) as usize;
    let last = ((viewport.bottom() / line_height) as usize + 1).min(document.line_count());
    let first_cell = (viewport.left() / cell) as usize;
    let last_cell = (viewport.right() / cell) as usize + 1;

    let selection = document.selection();
    let (cursor_line, cursor_column) = document.position(document.cursor());
    let brackets = document
        .matching_brackets()
        .filter(|_| focused)
        .map(|(a, b)| [a, b])
        .unwrap_or([usize::MAX; 2]);
    let first_match = decorations
        .matches
        .partition_point(|m| m.end <= document.line_start(first.min(document.line_count() - 1)));

    for line in first..last {
        let chars = document.line_chars(line);
        let cells = cell_columns(&chars);
        view.widest = view.widest.max(cells[chars.len()]);
        let start = document.line_start(line);
        let end = start + chars.len();
        let top = origin.y + line as f32 * line_height;
        let x = |column: usize| origin.x + cells[column.min(chars.len())] as f32 * cell;
        let cell_rect = |range: &Range<usize>, extra: f32| {
            let from = x(range.start.max(start) - start);
            let to = x(range.end.min(end) - start) + extra;
            Rect::from_min_max(pos2(from, top), pos2(to, top + line_height))
        };

        if line == cursor_line && selection.is_empty() {
            let row = ui.clip_rect().x_range();
            let row = Rect::from_x_y_ranges(row, top..=top + line_height);
            painter.rect_filled(row, 0.0, theme::CURRENT_LINE);
        }
        for found in &decorations.matches[first_match..] {
            if found.start > end {
                break;
            }
            if found.end > start {
                let color = if *found == selection {
                    theme::CURRENT_MATCH
                } else {
                    theme::MATCH
                };
                painter.rect_filled(cell_rect(found, 0.0), 2.0, color);
            }
        }
        let is_match = decorations
            .matches
            .binary_search_by_key(&selection.start, |m| m.start);
        let covers_match = is_match.is_ok_and(|i| decorations.matches[i] == selection);
        if !selection.is_empty() && !covers_match && selection.start <= end && selection.end > start
        {
            // Show that the line break is selected as well.
            let extra = if selection.end > end { cell * 0.6 } else { 0.0 };
            painter.rect_filled(cell_rect(&selection, extra), 0.0, theme::SELECTION);
        }
        for bracket in brackets {
            if (start..end).contains(&bracket) {
                let rect = cell_rect(&(bracket..bracket + 1), 0.0);
                let stroke = Stroke::new(1.0, theme::WEAK_TEXT);
                painter.rect(rect, 1.0, theme::BRACKET, stroke, StrokeKind::Inside);
            }
        }

        let spans = document.line_spans(line);
        let from = cells.partition_point(|c| *c < first_cell).saturating_sub(1);
        let to = cells.partition_point(|c| *c <= last_cell).min(chars.len());
        if from < to {
            paint_text(
                ui,
                &chars,
                &cells,
                &spans,
                from..to,
                pos2(origin.x, top),
                layout,
            );
        }

        for mark in decorations.marks.iter().filter(|mark| mark.line == line) {
            let column = mark.column.min(chars.len());
            let word = document.word_at(start + column);
            let mut rect = cell_rect(&word, 0.0);
            rect.set_width(rect.width().max(cell));
            squiggle(painter, rect, severity_color(mark.severity));
        }
        if line == cursor_line && focused {
            let caret = Rect::from_min_size(pos2(x(cursor_column), top), vec2(1.5, line_height));
            painter.rect_filled(caret, 0.0, theme::TEXT);
            ui.ctx().output_mut(|output| {
                output.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Normal,
                    rect: ui.clip_rect(),
                    cursor_rect: caret,
                    should_interrupt_composition: false,
                });
            });
        }
    }
}

/// Paints chars at their exact cells. Text in one font advances evenly and is
/// drawn in runs; anything else is placed one char at a time.
fn paint_text(
    ui: &Ui,
    chars: &[char],
    cells: &[usize],
    spans: &[Span],
    range: Range<usize>,
    origin: Pos2,
    layout: &Layout,
) {
    let mut job = egui::text::LayoutJob::default();
    let mut job_cell = 0;
    let flush = |job: &mut egui::text::LayoutJob, at: usize| {
        if job.text.is_empty() {
            return;
        }
        let mut job = std::mem::take(job);
        job.wrap.max_width = f32::INFINITY;
        let galley = ui.ctx().fonts_mut(|fonts| fonts.layout_job(job));
        let y = origin.y + (layout.line_height - galley.size().y) / 2.0;
        let x = origin.x + at as f32 * layout.cell;
        ui.painter().galley(pos2(x, y), galley, theme::TEXT);
    };

    let mut span = spans.partition_point(|s| s.end <= range.start);
    let mut i = range.start;
    while i < range.end {
        while span < spans.len() && spans[span].end <= i {
            span += 1;
        }
        let (mut color, mut segment_end) = match spans.get(span) {
            Some(s) if s.start <= i => (theme::token_color(s.token), s.end),
            Some(s) => (theme::TEXT, s.start),
            None => (theme::TEXT, range.end),
        };
        segment_end = segment_end.min(range.end);
        let regular = |c: char| (' '..='~').contains(&c) || ('\u{a1}'..'\u{250}').contains(&c);
        let run = chars[i..segment_end]
            .iter()
            .take_while(|c| regular(**c))
            .count();
        let text: String = if run > 0 {
            chars[i..i + run].iter().collect()
        } else {
            flush(&mut job, job_cell);
            let c = chars[i];
            if c == '\t' {
                i += 1;
                continue;
            }
            // Make invisible characters visible, they can hide malicious code.
            if unicode_width::UnicodeWidthChar::width(c).unwrap_or(0) == 0 {
                color = theme::ERROR;
                "·".into()
            } else {
                c.into()
            }
        };
        if job.text.is_empty() {
            job_cell = cells[i];
        }
        job.append(&text, 0.0, TextFormat::simple(layout.font.clone(), color));
        if run == 0 {
            flush(&mut job, job_cell);
        }
        i += run.max(1);
    }
    flush(&mut job, job_cell);
}

fn paint_gutter(
    ui: &Ui,
    rect: Rect,
    document: &Document,
    decorations: &Decorations,
    offset: f32,
    line_height: f32,
    font: &FontId,
) {
    let painter = ui.painter_at(rect);
    let current = document.position(document.cursor()).0;
    let first = (offset / line_height) as usize;
    let last = (((offset + rect.height()) / line_height) as usize + 1).min(document.line_count());
    for line in first..last {
        let y = rect.top() + (line as f32 + 0.5) * line_height - offset;
        let color = if line == current {
            theme::TEXT
        } else {
            theme::LINE_NUMBER
        };
        let right = pos2(rect.right() - font.size, y);
        painter.text(right, Align2::RIGHT_CENTER, line + 1, font.clone(), color);
        let worst = decorations
            .marks
            .iter()
            .filter(|mark| mark.line == line)
            .map(|mark| mark.severity)
            .min_by_key(|severity| *severity == Severity::Warning);
        if let Some(severity) = worst {
            painter.circle_filled(pos2(rect.left() + 8.0, y), 3.5, severity_color(severity));
        }
    }
}

pub fn severity_color(severity: Severity) -> Color32 {
    match severity {
        Severity::Error => theme::ERROR,
        Severity::Warning => theme::WARNING,
    }
}

fn squiggle(painter: &egui::Painter, rect: Rect, color: Color32) {
    let steps = (rect.width() / 2.0).ceil() as usize;
    let points = (0..=steps)
        .map(|i| {
            let up = if i % 2 == 0 { 0.0 } else { 2.0 };
            pos2(rect.left() + i as f32 * 2.0, rect.bottom() - 1.0 - up)
        })
        .collect();
    painter.line(points, Stroke::new(1.0, color));
}
