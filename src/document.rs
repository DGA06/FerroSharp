//! An open text file: contents, cursor, undo history and highlighting state.
//! Knows nothing about the UI or the file system.

use crate::encoding::FileEncoding;
use crate::i18n::trf;
use crate::lexer::{self, Language, Span, State, Token, is_word};
use ropey::Rope;
use std::cell::{Cell, RefCell};
use std::ops::Range;

const TAB_WIDTH: usize = 4;
/// Undo history is trimmed once it holds more text than this.
const MAX_UNDO_BYTES: usize = 16 * 1024 * 1024;
/// Bracket matching gives up after this many lines to stay cheap.
const MAX_BRACKET_LINES: usize = 2000;

#[derive(Clone, Debug)]
struct Change {
    pos: usize,
    removed: String,
    inserted: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditKind {
    Typing,
    Deleting,
    Other,
}

#[derive(Debug)]
struct Edit {
    changes: Vec<Change>,
    before: (usize, usize),
    after: (usize, usize),
    kind: EditKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up(usize),
    Down(usize),
    LineStart,
    LineEnd,
    Start,
    End,
}

/// Version and cursor position the brackets were computed for.
type BracketCache = (u64, usize, Option<(usize, usize)>);

pub struct Document {
    rope: Rope,
    pub language: Language,
    pub encoding: FileEncoding,
    eol: &'static str,
    indent: String,
    cursor: usize,
    anchor: usize,
    goal_column: Option<usize>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    break_undo_group: bool,
    version: u64,
    saved_version: u64,
    /// Closing brackets inserted automatically; typing them again skips them.
    auto_closers: Vec<usize>,
    /// Lexer state at the start of each line, valid for the first entries only.
    line_states: RefCell<Vec<State>>,
    bracket_cache: Cell<Option<BracketCache>>,
}

impl Document {
    pub fn new(text: &str, encoding: FileEncoding, language: Language) -> Self {
        Self {
            rope: Rope::from_str(text),
            language,
            encoding,
            eol: detect_eol(text),
            indent: detect_indent(text, language),
            cursor: 0,
            anchor: 0,
            goal_column: None,
            undo: Vec::new(),
            redo: Vec::new(),
            break_undo_group: false,
            version: 0,
            saved_version: 0,
            auto_closers: Vec::new(),
            line_states: RefCell::new(vec![State::Normal]),
            bracket_cache: Cell::new(None),
        }
    }

    // --- Reading ---------------------------------------------------------

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn is_dirty(&self) -> bool {
        self.version != self.saved_version
    }

    pub fn mark_saved(&mut self) {
        self.saved_version = self.version;
    }

    pub fn line_count(&self) -> usize {
        self.rope.len_lines()
    }

    pub fn eol_label(&self) -> &'static str {
        match self.eol {
            "\r\n" => "CRLF",
            "\r" => "CR",
            _ => "LF",
        }
    }

    pub fn indent_label(&self) -> String {
        if self.indent == "\t" {
            "Tabs".into()
        } else {
            trf!("status.indent_spaces", count = self.indent.len())
        }
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn selection(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    pub fn selected_text(&self) -> String {
        self.rope.slice(self.selection()).to_string()
    }

    /// The characters of a line without its line ending.
    pub fn line_chars(&self, line: usize) -> Vec<char> {
        let slice = self.rope.line(line);
        slice.chars().take(self.line_len(line)).collect()
    }

    pub fn line_len(&self, line: usize) -> usize {
        let slice = self.rope.line(line);
        let len = slice.len_chars();
        let mut end = len;
        if end > 0 && slice.char(end - 1) == '\n' {
            end -= 1;
        }
        if end > 0 && slice.char(end - 1) == '\r' {
            end -= 1;
        }
        end
    }

    pub fn line_start(&self, line: usize) -> usize {
        self.rope.line_to_char(line)
    }

    /// Line and char column of a position.
    pub fn position(&self, pos: usize) -> (usize, usize) {
        let line = self.rope.char_to_line(pos.min(self.rope.len_chars()));
        let column = pos.min(self.rope.len_chars()) - self.rope.line_to_char(line);
        (line, column.min(self.line_len(line)))
    }

    pub fn offset(&self, line: usize, column: usize) -> usize {
        let line = line.min(self.line_count() - 1);
        self.line_start(line) + column.min(self.line_len(line))
    }

    /// Position for a line and a visual column, as used by mouse and up/down.
    pub fn offset_at_visual(&self, line: usize, visual: usize) -> usize {
        let line = line.min(self.line_count() - 1);
        let cells = cell_columns(&self.line_chars(line));
        let column = cells.partition_point(|&cell| cell < visual);
        // Snap to the closer side of tabs and wide characters.
        let column = if column > 0
            && column < cells.len()
            && visual - cells[column - 1] < cells[column] - visual
        {
            column - 1
        } else {
            column
        };
        self.offset(line, column)
    }

    fn visual_column(&self, pos: usize) -> usize {
        let (line, column) = self.position(pos);
        cell_columns(&self.line_chars(line))[column]
    }

    /// Highlighting for a line. Lexes all lines above it that changed.
    pub fn line_spans(&self, line: usize) -> Vec<Span> {
        let mut states = self.line_states.borrow_mut();
        while states.len() <= line {
            let current = states.len() - 1;
            let chars = self.line_chars(current);
            let next = lexer::lex_line(self.language, states[current], &chars).1;
            states.push(next);
        }
        lexer::lex_line(self.language, states[line], &self.line_chars(line)).0
    }

    // --- Cursor ----------------------------------------------------------

    pub fn set_cursor(&mut self, pos: usize, extend: bool) {
        self.goal_column = None;
        self.place_cursor(pos, extend);
    }

    fn place_cursor(&mut self, pos: usize, extend: bool) {
        self.cursor = pos.min(self.rope.len_chars());
        if !extend {
            self.anchor = self.cursor;
        }
        self.break_undo_group = true;
    }

    pub fn select(&mut self, range: Range<usize>) {
        self.set_cursor(range.start, false);
        self.set_cursor(range.end, true);
    }

    pub fn select_all(&mut self) {
        self.select(0..self.rope.len_chars());
    }

    pub fn word_at(&self, pos: usize) -> Range<usize> {
        let (line, column) = self.position(pos);
        let chars = self.line_chars(line);
        let start = self.line_start(line);
        let mut from = column.min(chars.len());
        let mut to = from;
        while from > 0 && is_word(chars[from - 1]) {
            from -= 1;
        }
        while to < chars.len() && is_word(chars[to]) {
            to += 1;
        }
        if from == to && to < chars.len() {
            to += 1;
        }
        start + from..start + to
    }

    /// The whole line including its line ending.
    pub fn line_range(&self, line: usize) -> Range<usize> {
        let end = if line + 1 < self.line_count() {
            self.line_start(line + 1)
        } else {
            self.rope.len_chars()
        };
        self.line_start(line)..end
    }

    pub fn move_cursor(&mut self, movement: Move, extend: bool) {
        // Without shift, left/right collapse a selection to its edge.
        if !extend && self.cursor != self.anchor {
            match movement {
                Move::Left => return self.set_cursor(self.selection().start, false),
                Move::Right => return self.set_cursor(self.selection().end, false),
                _ => {}
            }
        }
        let (line, column) = self.position(self.cursor);
        let target = match movement {
            Move::Left => self.previous(self.cursor),
            Move::Right => self.next(self.cursor),
            Move::WordLeft => self.word_left(self.cursor),
            Move::WordRight => self.word_right(self.cursor),
            Move::LineStart => {
                let chars = self.line_chars(line);
                let first = chars.iter().take_while(|c| c.is_whitespace()).count();
                self.offset(line, if column == first { 0 } else { first })
            }
            Move::LineEnd => self.offset(line, usize::MAX),
            Move::Start => 0,
            Move::End => self.rope.len_chars(),
            Move::Up(count) | Move::Down(count) => {
                let goal = self
                    .goal_column
                    .unwrap_or_else(|| self.visual_column(self.cursor));
                let last = self.line_count() - 1;
                let pos = match movement {
                    Move::Up(_) if line == 0 => 0,
                    Move::Down(_) if line == last => self.rope.len_chars(),
                    Move::Up(_) => self.offset_at_visual(line.saturating_sub(count), goal),
                    _ => self.offset_at_visual((line + count).min(last), goal),
                };
                self.place_cursor(pos, extend);
                self.goal_column = Some(goal);
                return;
            }
        };
        self.set_cursor(target, extend);
    }

    fn previous(&self, pos: usize) -> usize {
        let crlf = pos >= 2 && self.rope.char(pos - 1) == '\n' && self.rope.char(pos - 2) == '\r';
        pos.saturating_sub(if crlf { 2 } else { 1 })
    }

    fn next(&self, pos: usize) -> usize {
        let len = self.rope.len_chars();
        let crlf = pos + 1 < len && self.rope.char(pos) == '\r' && self.rope.char(pos + 1) == '\n';
        (pos + if crlf { 2 } else { 1 }).min(len)
    }

    fn word_left(&self, pos: usize) -> usize {
        let (line, column) = self.position(pos);
        if column == 0 {
            return self.previous(pos);
        }
        let chars = self.line_chars(line);
        let mut i = column;
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        if i > 0 {
            let word = is_word(chars[i - 1]);
            while i > 0 && !chars[i - 1].is_whitespace() && is_word(chars[i - 1]) == word {
                i -= 1;
            }
        }
        self.offset(line, i)
    }

    fn word_right(&self, pos: usize) -> usize {
        let (line, column) = self.position(pos);
        let chars = self.line_chars(line);
        if column >= chars.len() {
            return self.next(pos);
        }
        let mut i = column;
        let word = is_word(chars[i]);
        while i < chars.len() && !chars[i].is_whitespace() && is_word(chars[i]) == word {
            i += 1;
        }
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        self.offset(line, i)
    }

    // --- Editing ---------------------------------------------------------

    fn apply_raw(&mut self, change: &Change) {
        let removed = change.removed.chars().count();
        let inserted = change.inserted.chars().count();
        let line = self.rope.char_to_line(change.pos);
        self.rope.remove(change.pos..change.pos + removed);
        self.rope.insert(change.pos, &change.inserted);
        self.version += 1;
        // A `\r` left of the change may have become part of a new line break.
        self.line_states.get_mut().truncate(line.max(1));
        self.auto_closers.retain_mut(|closer| {
            if *closer >= change.pos + removed {
                *closer = *closer - removed + inserted;
                true
            } else {
                *closer < change.pos
            }
        });
    }

    /// Applies replacements as one undo step. Ranges must be sorted and must
    /// not overlap. `cursor` maps to (anchor, cursor) after the edit.
    fn edit(
        &mut self,
        replacements: Vec<(Range<usize>, String)>,
        after: Option<(usize, usize)>,
        kind: EditKind,
    ) {
        let before = (self.anchor, self.cursor);
        let mut changes = Vec::with_capacity(replacements.len());
        let map = |pos: usize| {
            let (mut shift, mut result) = (0isize, pos);
            for (range, text) in &replacements {
                let inserted = text.chars().count();
                if pos >= range.end {
                    shift += inserted as isize - range.len() as isize;
                    result = pos.saturating_add_signed(shift);
                } else if pos > range.start {
                    result = range.start.saturating_add_signed(shift) + inserted;
                }
            }
            result
        };
        let after = after.unwrap_or_else(|| (map(self.anchor), map(self.cursor)));
        for (range, inserted) in replacements.into_iter().rev() {
            let change = Change {
                pos: range.start,
                removed: self.rope.slice(range).to_string(),
                inserted,
            };
            if change.removed != change.inserted {
                self.apply_raw(&change);
                changes.push(change);
            }
        }
        (self.anchor, self.cursor) = after;
        self.goal_column = None;
        if changes.is_empty() {
            return;
        }
        self.redo.clear();
        if !self.merge_into_last(&changes, after, kind) {
            self.undo.push(Edit {
                changes,
                before,
                after,
                kind,
            });
            self.trim_undo();
        }
        self.break_undo_group = false;
    }

    /// Joins consecutive typing or deleting so undo works in words.
    fn merge_into_last(
        &mut self,
        changes: &[Change],
        after: (usize, usize),
        kind: EditKind,
    ) -> bool {
        let ([change], Some(last)) = (changes, self.undo.last_mut()) else {
            return false;
        };
        let [previous] = last.changes.as_mut_slice() else {
            return false;
        };
        if self.break_undo_group || last.kind != kind {
            return false;
        }
        match kind {
            EditKind::Typing => {
                let end = previous.pos + previous.inserted.chars().count();
                let new_word = previous.inserted.ends_with(char::is_whitespace)
                    && !change.inserted.starts_with(char::is_whitespace);
                if change.pos != end || !change.removed.is_empty() || new_word {
                    return false;
                }
                previous.inserted.push_str(&change.inserted);
            }
            EditKind::Deleting => {
                let end = change.pos + change.removed.chars().count();
                if end != previous.pos || previous.removed.len() > 200 {
                    return false;
                }
                previous.pos = change.pos;
                previous.removed.insert_str(0, &change.removed);
            }
            EditKind::Other => return false,
        }
        last.after = after;
        true
    }

    fn trim_undo(&mut self) {
        let mut bytes = 0;
        let keep = self
            .undo
            .iter()
            .rev()
            .take_while(|edit| {
                bytes += edit
                    .changes
                    .iter()
                    .map(|c| c.removed.len() + c.inserted.len())
                    .sum::<usize>();
                bytes <= MAX_UNDO_BYTES
            })
            .count();
        // The newest step always stays, however large it is.
        self.undo.drain(..self.undo.len() - keep.max(1));
    }

    pub fn undo(&mut self) {
        if let Some(edit) = self.undo.pop() {
            for change in edit.changes.iter().rev() {
                self.apply_raw(&Change {
                    pos: change.pos,
                    removed: change.inserted.clone(),
                    inserted: change.removed.clone(),
                });
            }
            (self.anchor, self.cursor) = edit.before;
            self.finish_history_step();
            self.redo.push(edit);
        }
    }

    pub fn redo(&mut self) {
        if let Some(edit) = self.redo.pop() {
            for change in &edit.changes {
                self.apply_raw(change);
            }
            (self.anchor, self.cursor) = edit.after;
            self.finish_history_step();
            self.undo.push(edit);
        }
    }

    fn finish_history_step(&mut self) {
        self.goal_column = None;
        self.auto_closers.clear();
        self.break_undo_group = true;
    }

    fn replace_selection(&mut self, text: String, kind: EditKind) {
        let range = self.selection();
        let end = range.start + text.chars().count();
        self.edit(vec![(range, text)], Some((end, end)), kind);
    }

    /// Inserts text such as clipboard contents, adapting line endings.
    pub fn insert(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.replace_selection(text.replace('\n', self.eol), EditKind::Other);
    }

    /// Replaces everything, e.g. after the file changed on disk. Undoable.
    pub fn replace_all_text(&mut self, text: &str) {
        let (line, column) = self.position(self.cursor);
        let end = self.rope.len_chars();
        self.edit(
            vec![(0..end, text.to_owned())],
            Some((0, 0)),
            EditKind::Other,
        );
        self.eol = detect_eol(text);
        let cursor = self.offset(line, column);
        self.set_cursor(cursor, false);
    }

    fn char_at(&self, pos: usize) -> Option<char> {
        self.rope.get_char(pos)
    }

    pub fn type_text(&mut self, text: &str) {
        let mut chars = text.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return self.insert(text);
        };
        if self.language != Language::CSharp || !self.selection().is_empty() {
            return self.replace_selection(text.to_owned(), EditKind::Typing);
        }
        let next = self.char_at(self.cursor);
        if next == Some(c)
            && let Some(index) = self.auto_closers.iter().position(|p| *p == self.cursor)
        {
            self.auto_closers.remove(index);
            self.cursor += 1;
            self.anchor = self.cursor;
            return;
        }
        if c == '}' && self.align_closing_brace() {
            return;
        }
        let closer = match c {
            '(' => Some(')'),
            '[' => Some(']'),
            '{' => Some('}'),
            '"' => Some('"'),
            _ => None,
        };
        let has_room = next.is_none_or(|n| n.is_whitespace() || ")]};,".contains(n));
        let quote_ok = c != '"'
            || !self
                .cursor
                .checked_sub(1)
                .and_then(|p| self.char_at(p))
                .is_some_and(|p| is_word(p) || p == '"' || p == '\\');
        match closer {
            Some(closer) if has_room && quote_ok && !self.in_literal(self.cursor) => {
                let pos = self.cursor;
                self.edit(
                    vec![(pos..pos, format!("{c}{closer}"))],
                    Some((pos + 1, pos + 1)),
                    EditKind::Other,
                );
                self.auto_closers.push(pos + 1);
            }
            _ => self.replace_selection(text.to_owned(), EditKind::Typing),
        }
    }

    /// Whether a position is inside a string or comment.
    fn in_literal(&self, pos: usize) -> bool {
        let (line, column) = self.position(pos);
        let len = self.line_len(line);
        self.line_spans(line).iter().any(|span| {
            let literal = matches!(
                span.token,
                Token::Comment | Token::DocComment | Token::String
            );
            let open_end = span.end == len && span.token != Token::String;
            literal && span.start < column && (column < span.end || (open_end && column == len))
        })
    }

    /// Typing `}` on an otherwise empty line lines it up with its `{`.
    fn align_closing_brace(&mut self) -> bool {
        let (line, column) = self.position(self.cursor);
        let chars = self.line_chars(line);
        if !chars.iter().all(|c| c.is_whitespace()) || column != chars.len() {
            return false;
        }
        let Some(open) = self.scan_bracket(self.cursor, '}', '{', false) else {
            return false;
        };
        let indent = self.leading_whitespace(self.position(open).0);
        let start = self.line_start(line);
        let end = start + indent.chars().count() + 1;
        self.edit(
            vec![(start..start + column, indent + "}")],
            Some((end, end)),
            EditKind::Other,
        );
        true
    }

    fn leading_whitespace(&self, line: usize) -> String {
        let chars = self.line_chars(line);
        chars
            .into_iter()
            .take_while(|c| c.is_whitespace())
            .collect()
    }

    pub fn newline(&mut self) {
        let range = self.selection();
        let (line, column) = self.position(range.start);
        let chars = self.line_chars(line);
        let indent: String = chars[..column]
            .iter()
            .take_while(|c| c.is_whitespace())
            .collect();
        let previous = chars[..column].iter().rev().find(|c| !c.is_whitespace());
        let opens = self.language == Language::CSharp && previous == Some(&'{');
        let mut text = format!("{}{indent}", self.eol);
        if opens {
            text.push_str(&self.indent);
        }
        let end = range.start + text.chars().count();
        if opens && self.char_at(range.end) == Some('}') {
            text.push_str(self.eol);
            text.push_str(&indent);
        }
        self.edit(vec![(range, text)], Some((end, end)), EditKind::Other);
    }

    pub fn backspace(&mut self, word: bool) {
        if !self.selection().is_empty() {
            return self.replace_selection(String::new(), EditKind::Other);
        }
        let pos = self.cursor;
        let (line, column) = self.position(pos);
        let mut range = self.previous(pos)..pos;
        if word {
            range.start = self.word_left(pos);
        } else if self.auto_closers.contains(&pos) {
            range.end = pos + 1;
        } else if self.indent != "\t" && column > 0 {
            let chars = self.line_chars(line);
            if chars[..column].iter().all(|c| *c == ' ') {
                let width = self.indent.len();
                range.start = pos - ((column - 1) % width + 1);
            }
        }
        self.delete_range(range);
    }

    pub fn delete(&mut self, word: bool) {
        if !self.selection().is_empty() {
            return self.replace_selection(String::new(), EditKind::Other);
        }
        let end = if word {
            self.word_right(self.cursor)
        } else {
            self.next(self.cursor)
        };
        self.delete_range(self.cursor..end);
    }

    fn delete_range(&mut self, range: Range<usize>) {
        let pos = range.start;
        self.edit(
            vec![(range, String::new())],
            Some((pos, pos)),
            EditKind::Deleting,
        );
    }

    fn selected_lines(&self) -> Range<usize> {
        let range = self.selection();
        let first = self.position(range.start).0;
        let (mut last, column) = self.position(range.end);
        if last > first && column == 0 {
            last -= 1;
        }
        first..last + 1
    }

    pub fn tab(&mut self) {
        let lines = self.selected_lines();
        if self.selection().is_empty() || lines.len() == 1 {
            let text = if self.indent == "\t" {
                "\t".to_owned()
            } else {
                let width = self.indent.len();
                let column = self.visual_column(self.selection().start);
                " ".repeat(width - column % width)
            };
            return self.replace_selection(text, EditKind::Typing);
        }
        let edits = lines
            .filter(|line| self.line_len(*line) > 0)
            .map(|line| {
                let start = self.line_start(line);
                (start..start, self.indent.clone())
            })
            .collect();
        self.edit(edits, None, EditKind::Other);
    }

    pub fn outdent(&mut self) {
        let edits = self
            .selected_lines()
            .filter_map(|line| {
                let chars = self.line_chars(line);
                let remove = if chars.first() == Some(&'\t') {
                    1
                } else {
                    let width = if self.indent == "\t" {
                        TAB_WIDTH
                    } else {
                        self.indent.len()
                    };
                    chars.iter().take(width).take_while(|c| **c == ' ').count()
                };
                let start = self.line_start(line);
                (remove > 0).then(|| (start..start + remove, String::new()))
            })
            .collect();
        self.edit(edits, None, EditKind::Other);
    }

    pub fn can_comment(&self) -> bool {
        self.language == Language::CSharp
    }

    /// Adds or removes `//`. Without `comment` it depends on the lines.
    pub fn toggle_comment(&mut self, comment: Option<bool>) {
        if !self.can_comment() {
            return;
        }
        let lines: Vec<(usize, Vec<char>)> = self
            .selected_lines()
            .map(|line| (self.line_start(line), self.line_chars(line)))
            .filter(|(_, chars)| chars.iter().any(|c| !c.is_whitespace()))
            .collect();
        let first = |chars: &[char]| chars.iter().take_while(|c| c.is_whitespace()).count();
        let commented = |chars: &[char]| chars[first(chars)..].starts_with(&['/', '/']);
        let add = comment.unwrap_or_else(|| !lines.iter().all(|(_, chars)| commented(chars)));
        let column = lines
            .iter()
            .map(|(_, chars)| first(chars))
            .min()
            .unwrap_or(0);
        let edits = lines
            .iter()
            .filter(|(_, chars)| add || commented(chars))
            .map(|(start, chars)| {
                if add {
                    (start + column..start + column, "// ".to_owned())
                } else {
                    let at = first(chars);
                    let len = if chars.get(at + 2) == Some(&' ') {
                        3
                    } else {
                        2
                    };
                    (start + at..start + at + len, String::new())
                }
            })
            .collect();
        self.edit(edits, None, EditKind::Other);
    }

    pub fn duplicate(&mut self) {
        let range = self.selection();
        if !range.is_empty() {
            let text = self.selected_text();
            let len = range.len();
            return self.edit(
                vec![(range.end..range.end, text)],
                Some((range.end, range.end + len)),
                EditKind::Other,
            );
        }
        let (line, column) = self.position(self.cursor);
        let end = self.offset(line, usize::MAX);
        let content: String = self.line_chars(line).iter().collect();
        let cursor = end + self.eol.len() + column;
        self.edit(
            vec![(end..end, format!("{}{content}", self.eol))],
            Some((cursor, cursor)),
            EditKind::Other,
        );
    }

    /// Text for the clipboard; the whole line if nothing is selected.
    pub fn copy(&self) -> String {
        if self.selection().is_empty() {
            let range = self.line_range(self.position(self.cursor).0);
            self.rope.slice(range).to_string()
        } else {
            self.selected_text()
        }
    }

    pub fn cut(&mut self) -> String {
        let text = self.copy();
        let mut range = self.selection();
        if range.is_empty() {
            range = self.line_range(self.position(self.cursor).0);
        }
        let start = range.start;
        self.edit(
            vec![(range, String::new())],
            Some((start, start)),
            EditKind::Other,
        );
        text
    }

    // --- Search ----------------------------------------------------------

    pub fn find_all(&self, query: &str, match_case: bool) -> Vec<Range<usize>> {
        // Folding char by char keeps positions valid.
        let fold = |c: char| {
            if match_case {
                c
            } else {
                c.to_lowercase().next().unwrap_or(c)
            }
        };
        let needle: Vec<char> = query.chars().map(fold).collect();
        let Some(&first) = needle.first() else {
            return Vec::new();
        };
        let text: Vec<char> = self.rope.chars().map(fold).collect();
        let mut matches = Vec::new();
        let mut i = 0;
        while i + needle.len() <= text.len() {
            if text[i] == first && text[i..].starts_with(&needle) {
                matches.push(i..i + needle.len());
                i += needle.len();
            } else {
                i += 1;
            }
        }
        matches
    }

    pub fn replace_ranges(&mut self, ranges: &[Range<usize>], text: &str) {
        let edits = ranges
            .iter()
            .map(|r| (r.clone(), text.to_owned()))
            .collect();
        self.edit(edits, None, EditKind::Other);
    }

    // --- Brackets --------------------------------------------------------

    /// The bracket next to the cursor and its partner.
    pub fn matching_brackets(&self) -> Option<(usize, usize)> {
        let key = (self.version, self.cursor);
        if let Some((version, cursor, result)) = self.bracket_cache.get()
            && (version, cursor) == key
        {
            return result;
        }
        let result = [Some(self.cursor), self.cursor.checked_sub(1)]
            .into_iter()
            .flatten()
            .find_map(|pos| {
                let c = self.char_at(pos)?;
                let (partner, forward) = match c {
                    '(' => (')', true),
                    '[' => (']', true),
                    '{' => ('}', true),
                    ')' => ('(', false),
                    ']' => ('[', false),
                    '}' => ('{', false),
                    _ => return None,
                };
                let from = if forward { pos + 1 } else { pos };
                Some((pos, self.scan_bracket(from, c, partner, forward)?))
            });
        self.bracket_cache.set(Some((key.0, key.1, result)));
        result
    }

    /// Finds the `partner` that closes `own`, ignoring strings and comments.
    fn scan_bracket(&self, from: usize, own: char, partner: char, forward: bool) -> Option<usize> {
        let (first, column) = self.position(from);
        let mut depth = 0usize;
        for step in 0..MAX_BRACKET_LINES {
            let line = if forward {
                first + step
            } else {
                first.checked_sub(step)?
            };
            if line >= self.line_count() {
                return None;
            }
            let chars = self.line_chars(line);
            let spans = self.line_spans(line);
            let start = self.line_start(line);
            let mut check = |i: usize| {
                let c = chars[i];
                if c != own && c != partner {
                    return None;
                }
                let literal = spans.iter().any(|s| {
                    (s.start..s.end).contains(&i)
                        && matches!(s.token, Token::String | Token::Comment | Token::DocComment)
                });
                if literal {
                    return None;
                }
                if c == own {
                    depth += 1;
                } else if depth == 0 {
                    return Some(start + i);
                } else {
                    depth -= 1;
                }
                None
            };
            let found = if forward {
                let begin = if step == 0 { column } else { 0 };
                (begin..chars.len()).find_map(&mut check)
            } else {
                let end = if step == 0 { column } else { chars.len() };
                (0..end).rev().find_map(&mut check)
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }
}

/// Visual start column of every char, plus the end of the line. Tabs advance to
/// the next tab stop and wide characters take two cells.
pub fn cell_columns(chars: &[char]) -> Vec<usize> {
    let mut column = 0;
    let mut columns = Vec::with_capacity(chars.len() + 1);
    for &c in chars {
        columns.push(column);
        column += match c {
            '\t' => TAB_WIDTH - column % TAB_WIDTH,
            c if c.is_ascii() => 1,
            c => unicode_width::UnicodeWidthChar::width(c)
                .unwrap_or(1)
                .max(1),
        };
    }
    columns.push(column);
    columns
}

fn detect_eol(text: &str) -> &'static str {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    let cr = text.matches('\r').count() - crlf;
    if crlf == 0 && lf == 0 && cr == 0 {
        if cfg!(windows) { "\r\n" } else { "\n" }
    } else if crlf >= lf && crlf >= cr {
        "\r\n"
    } else if lf >= cr {
        "\n"
    } else {
        "\r"
    }
}

fn detect_indent(text: &str, language: Language) -> String {
    let (mut tabs, mut spaces, mut width) = (0, 0, usize::MAX);
    for line in text.lines().take(2000) {
        if line.starts_with('\t') {
            tabs += 1;
        } else {
            let count = line.len() - line.trim_start_matches(' ').len();
            // Single spaces are comment continuations, not indentation.
            if count >= 2 && line.len() > count {
                spaces += 1;
                width = width.min(count);
            }
        }
    }
    let default = if matches!(language, Language::Xml | Language::Json) {
        2
    } else {
        4
    };
    if tabs > spaces {
        "\t".into()
    } else if spaces == 0 {
        " ".repeat(default)
    } else {
        " ".repeat(if matches!(width, 2 | 3 | 4 | 8) {
            width
        } else {
            default
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Document {
        Document::new(text, FileEncoding::Utf8, Language::CSharp)
    }

    fn type_all(doc: &mut Document, text: &str) {
        for c in text.chars() {
            if c == '\n' {
                doc.newline()
            } else {
                doc.type_text(&c.to_string())
            }
        }
    }

    #[test]
    fn typing_undo_and_redo() {
        let mut d = doc("");
        type_all(&mut d, "int foo");
        assert_eq!(d.text(), "int foo");
        d.undo();
        assert_eq!(d.text(), "int ");
        d.undo();
        assert_eq!(d.text(), "");
        d.redo();
        d.redo();
        assert_eq!((d.text().as_str(), d.cursor()), ("int foo", 7));
    }

    #[test]
    fn auto_close_and_skip() {
        let mut d = doc("");
        type_all(&mut d, "f(\"a\")");
        assert_eq!(d.text(), "f(\"a\")");
        let mut d = doc("");
        type_all(&mut d, "f(");
        assert_eq!(d.text(), "f()");
        d.backspace(false);
        assert_eq!(d.text(), "f");
        // No pairs inside comments, and existing brackets are not swallowed.
        let mut d = doc("");
        type_all(&mut d, "// (");
        assert_eq!(d.text(), "// (");
        let mut d = doc(")");
        type_all(&mut d, ")");
        assert_eq!(d.text(), "))");
    }

    #[test]
    fn allman_block() {
        let mut d = doc("class A\r\n");
        d.move_cursor(Move::End, false);
        type_all(&mut d, "{\nint x;\n");
        assert_eq!(d.text(), "class A\r\n{\r\n    int x;\r\n    \r\n}");
        let mut d = doc("void A()\r\n{\r\n    if (x)\r\n    {\r\n        ");
        d.move_cursor(Move::End, false);
        type_all(&mut d, "}");
        assert!(d.text().ends_with("{\r\n    }"));
    }

    #[test]
    fn crlf_is_one_step() {
        let mut d = doc("a\r\nb");
        d.move_cursor(Move::Right, false);
        d.move_cursor(Move::Right, false);
        assert_eq!(d.position(d.cursor()), (1, 0));
        d.backspace(false);
        assert_eq!(d.text(), "ab");
        d.undo();
        d.set_cursor(1, false);
        d.delete(false);
        assert_eq!(d.text(), "ab");
        // Clicking past the end of a line never lands between \r and \n.
        assert_eq!(doc("a\r\nb").offset_at_visual(0, 99), 1);
    }

    #[test]
    fn insert_adapts_line_endings() {
        let mut d = doc("a\r\n");
        d.insert("x\ny\r\n");
        assert_eq!(d.text(), "x\r\ny\r\na\r\n");
        let mut d = doc("a\nb\n");
        d.insert("x\r\n");
        assert_eq!(d.text(), "x\na\nb\n");
    }

    #[test]
    fn indent_outdent_and_comment() {
        let mut d = doc("a\n\nb\n");
        d.select_all();
        d.tab();
        assert_eq!(d.text(), "    a\n\n    b\n");
        d.outdent();
        assert_eq!(d.text(), "a\n\nb\n");
        d.undo();
        d.toggle_comment(None);
        assert_eq!(d.text(), "    // a\n\n    // b\n");
        d.toggle_comment(None);
        assert_eq!(d.text(), "    a\n\n    b\n");
    }

    #[test]
    fn up_down_keep_column_across_tabs() {
        let mut d = doc("abcdef\n\tx\n\nabcdef");
        d.set_cursor(5, false);
        d.move_cursor(Move::Down(1), false);
        assert_eq!(d.position(d.cursor()), (1, 2));
        d.move_cursor(Move::Down(1), false);
        d.move_cursor(Move::Down(1), false);
        assert_eq!(d.position(d.cursor()), (3, 5));
    }

    #[test]
    fn search_and_replace() {
        let mut d = doc("Foo foo ÄFOO");
        assert_eq!(d.find_all("foo", true).len(), 1);
        let all = d.find_all("foo", false);
        assert_eq!(all.len(), 3);
        d.replace_ranges(&all, "quux");
        assert_eq!(d.text(), "quux quux Äquux");
        d.undo();
        assert_eq!(d.text(), "Foo foo ÄFOO");
        assert!(d.find_all("", false).is_empty());
    }

    #[test]
    fn brackets_ignore_literals() {
        let mut d = doc("{ \"}\" // }\n '}' }");
        d.set_cursor(0, false);
        assert_eq!(d.matching_brackets(), Some((0, 16)));
        d.set_cursor(17, false);
        assert_eq!(d.matching_brackets(), Some((16, 0)));
    }

    #[test]
    fn highlighting_follows_edits_above() {
        let mut d = doc("a\nint b;\n");
        assert_eq!(d.line_spans(1)[0].token, Token::Keyword);
        d.set_cursor(0, false);
        d.type_text("/");
        d.type_text("*");
        assert_eq!(d.line_spans(1)[0].token, Token::Comment);
        d.undo();
        assert_eq!(d.line_spans(1)[0].token, Token::Keyword);
    }

    #[test]
    fn dirty_tracking_and_reload() {
        let mut d = doc("a\nb");
        assert!(!d.is_dirty());
        d.type_text("x");
        assert!(d.is_dirty());
        d.mark_saved();
        assert!(!d.is_dirty());
        d.replace_all_text("neu\r\n");
        d.undo();
        assert_eq!(d.text(), "xa\nb");
        assert!(d.is_dirty());
    }

    #[test]
    fn cut_copy_duplicate_lines() {
        let mut d = doc("a\nbc\nd");
        d.set_cursor(3, false);
        assert_eq!(d.copy(), "bc\n");
        d.duplicate();
        assert_eq!((d.text().as_str(), d.cursor()), ("a\nbc\nbc\nd", 6));
        assert_eq!(d.cut(), "bc\n");
        assert_eq!(d.text(), "a\nbc\nd");
    }

    /// Random edits must undo back to the start and never panic.
    #[test]
    fn random_edits_round_trip() {
        let start = "class A\r\n{\r\n\tint x = 1; // ü\r\n\n  \"s\"\r}\r\n";
        let mut seed = 0x2545_F491u64;
        let mut random = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for _ in 0..200 {
            let mut d = doc(start);
            for _ in 0..60 {
                let len = d.rope.len_chars();
                let (a, b) = (random(len + 1), random(len + 1));
                match random(16) {
                    0 => d.set_cursor(a, false),
                    1 => d.select(a.min(b)..a.max(b)),
                    2 => d.newline(),
                    3 => d.backspace(random(2) == 0),
                    4 => d.delete(random(2) == 0),
                    5 => d.tab(),
                    6 => d.outdent(),
                    7 => d.toggle_comment(None),
                    8 => d.duplicate(),
                    9 => drop(d.cut()),
                    10 => d.insert("日本\r\n\t{"),
                    11 => d.move_cursor(Move::Down(3), random(2) == 0),
                    12 => d.move_cursor(Move::WordLeft, random(2) == 0),
                    13 => d.undo(),
                    n => d.type_text(["{", "}", "\"", "(", ")", "a"][(n + a) % 6]),
                }
                d.matching_brackets();
                d.line_spans(d.line_count() - 1);
                assert!(d.cursor <= d.rope.len_chars() && d.anchor <= d.rope.len_chars());
            }
            let end = d.text();
            let steps = d.undo.len();
            (0..steps).for_each(|_| d.undo());
            assert_eq!(d.text(), start);
            (0..steps).for_each(|_| d.redo());
            assert_eq!(d.text(), end);
        }
    }
}
