//! Line based syntax highlighting. Every line is lexed on its own, starting in
//! the state the previous line ended in, so an edit only affects lines below it.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    CSharp,
    Xml,
    Json,
    Plain,
}

impl Language {
    pub fn from_path(path: &Path) -> Self {
        let extension = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        match extension.as_str() {
            "cs" | "csx" => Self::CSharp,
            "csproj" | "vbproj" | "fsproj" | "props" | "targets" | "xml" | "xaml" | "axaml"
            | "config" | "resx" | "slnx" | "nuspec" | "html" | "htm" | "cshtml" | "razor"
            | "svg" | "ruleset" | "settings" | "manifest" | "pubxml" | "user" => Self::Xml,
            "json" | "slnf" => Self::Json,
            _ => Self::Plain,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CSharp => "C#",
            Self::Xml => "XML",
            Self::Json => "JSON",
            Self::Plain => "Text",
        }
    }
}

/// What is still open at the end of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Normal,
    BlockComment,
    Verbatim {
        interpolated: bool,
    },
    Raw {
        quotes: usize,
        dollars: usize,
    },
    XmlComment,
    XmlCdata,
    XmlTag,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Keyword,
    ControlKeyword,
    Type,
    Method,
    String,
    Comment,
    DocComment,
    Number,
    Preprocessor,
    Tag,
    Attribute,
}

/// A highlighted range in char columns. Gaps between spans are plain text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub token: Token,
}

pub fn lex_line(language: Language, state: State, line: &[char]) -> (Vec<Span>, State) {
    let mut spans = Vec::new();
    let state = match language {
        Language::CSharp => CSharp::new(line, &mut spans).run(state),
        Language::Xml => lex_xml(line, state, &mut spans),
        Language::Json => {
            lex_json(line, &mut spans);
            State::Normal
        }
        Language::Plain => State::Normal,
    };
    (spans, state)
}

const KEYWORDS: &[&str] = &[
    "abstract",
    "and",
    "as",
    "async",
    "await",
    "base",
    "bool",
    "byte",
    "char",
    "checked",
    "class",
    "const",
    "decimal",
    "delegate",
    "double",
    "dynamic",
    "enum",
    "event",
    "explicit",
    "extern",
    "false",
    "fixed",
    "float",
    "get",
    "global",
    "implicit",
    "init",
    "int",
    "interface",
    "internal",
    "is",
    "lock",
    "long",
    "nameof",
    "namespace",
    "new",
    "not",
    "null",
    "object",
    "operator",
    "or",
    "out",
    "override",
    "params",
    "partial",
    "private",
    "protected",
    "public",
    "readonly",
    "record",
    "ref",
    "required",
    "sbyte",
    "sealed",
    "set",
    "short",
    "sizeof",
    "stackalloc",
    "static",
    "string",
    "struct",
    "this",
    "true",
    "typeof",
    "uint",
    "ulong",
    "unchecked",
    "unsafe",
    "ushort",
    "using",
    "var",
    "virtual",
    "void",
    "volatile",
    "where",
    "with",
];

const CONTROL_KEYWORDS: &[&str] = &[
    "break", "case", "catch", "continue", "default", "do", "else", "finally", "for", "foreach",
    "goto", "if", "in", "return", "switch", "throw", "try", "when", "while", "yield",
];

pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

struct CSharp<'a> {
    line: &'a [char],
    spans: &'a mut Vec<Span>,
    /// Inside a type header every capitalised name is a type (base list).
    in_type_header: bool,
    in_namespace: bool,
    previous_word: String,
}

impl<'a> CSharp<'a> {
    fn new(line: &'a [char], spans: &'a mut Vec<Span>) -> Self {
        Self {
            line,
            spans,
            in_type_header: false,
            in_namespace: false,
            previous_word: String::new(),
        }
    }

    fn run(mut self, state: State) -> State {
        let end = self.line.len();
        let (start, state) = match state {
            State::BlockComment => self.block_comment(0, 0),
            State::Verbatim { interpolated } => self.verbatim(0, 0, interpolated),
            State::Raw { quotes, dollars } => self.raw(0, 0, quotes, dollars),
            _ => {
                let first = self.line.iter().position(|c| !c.is_whitespace());
                if let Some(first) = first
                    && self.line[first] == '#'
                {
                    self.push(first, end, Token::Preprocessor);
                    return State::Normal;
                }
                (0, State::Normal)
            }
        };
        if state != State::Normal {
            return state;
        }
        self.code(start, end)
    }

    fn push(&mut self, start: usize, end: usize, token: Token) {
        if start < end {
            self.spans.push(Span { start, end, token });
        }
    }

    fn at(&self, index: usize) -> char {
        self.line.get(index).copied().unwrap_or('\0')
    }

    fn count(&self, mut index: usize, c: char) -> usize {
        let start = index;
        while self.at(index) == c && index < self.line.len() {
            index += 1;
        }
        index - start
    }

    /// Lexes plain code in `[i, end)`. `end` is before the line end only for
    /// interpolation holes.
    fn code(&mut self, mut i: usize, end: usize) -> State {
        while i < end {
            let c = self.at(i);
            if c == '/' && self.at(i + 1) == '/' {
                let doc = self.at(i + 2) == '/' && self.at(i + 3) != '/';
                let token = if doc {
                    Token::DocComment
                } else {
                    Token::Comment
                };
                self.push(i, end, token);
                return State::Normal;
            }
            if c == '/' && self.at(i + 1) == '*' {
                let (next, state) = self.block_comment(i, i + 2);
                if state != State::Normal {
                    return state;
                }
                i = next;
            } else if matches!(c, '"' | '$' | '@') {
                match self.string_start(i) {
                    Some((_, state)) if state != State::Normal => return state,
                    Some((next, _)) => i = next,
                    None => i += 1,
                }
            } else if c == '\'' {
                i = self.quoted(i, i + 1, '\'', false);
            } else if c.is_ascii_digit() {
                i = self.number(i);
            } else if is_word(c) {
                i = self.word(i, end);
            } else {
                if !c.is_whitespace() {
                    self.previous_word.clear();
                }
                i += 1;
            }
        }
        State::Normal
    }

    fn block_comment(&mut self, start: usize, mut i: usize) -> (usize, State) {
        while i < self.line.len() {
            if self.at(i) == '*' && self.at(i + 1) == '/' {
                self.push(start, i + 2, Token::Comment);
                return (i + 2, State::Normal);
            }
            i += 1;
        }
        self.push(start, i, Token::Comment);
        (i, State::BlockComment)
    }

    fn string_start(&mut self, start: usize) -> Option<(usize, State)> {
        let mut i = start;
        let (mut dollars, mut verbatim) = (0, false);
        loop {
            match self.at(i) {
                '$' => dollars += 1,
                '@' if !verbatim => verbatim = true,
                '"' => break,
                _ => return None,
            }
            i += 1;
        }
        let quotes = self.count(i, '"');
        if verbatim {
            return Some(self.verbatim(start, i + 1, dollars > 0));
        }
        if quotes >= 3 {
            return Some(self.raw(start, i + quotes, quotes, dollars));
        }
        Some((self.quoted(start, i + 1, '"', dollars > 0), State::Normal))
    }

    /// A string or char literal that ends on this line.
    fn quoted(&mut self, start: usize, mut i: usize, quote: char, interpolated: bool) -> usize {
        let mut from = start;
        while i < self.line.len() {
            match self.at(i) {
                '\\' => i += 2,
                '{' if interpolated => i = self.hole(&mut from, i, 1),
                c if c == quote => {
                    self.push(from, i + 1, Token::String);
                    return i + 1;
                }
                _ => i += 1,
            }
        }
        self.push(from, self.line.len(), Token::String);
        self.line.len()
    }

    fn verbatim(&mut self, start: usize, mut i: usize, interpolated: bool) -> (usize, State) {
        let mut from = start;
        while i < self.line.len() {
            match self.at(i) {
                '"' if self.at(i + 1) == '"' => i += 2,
                '"' => {
                    self.push(from, i + 1, Token::String);
                    return (i + 1, State::Normal);
                }
                '{' if interpolated => i = self.hole(&mut from, i, 1),
                _ => i += 1,
            }
        }
        self.push(from, self.line.len(), Token::String);
        (self.line.len(), State::Verbatim { interpolated })
    }

    fn raw(&mut self, start: usize, mut i: usize, quotes: usize, dollars: usize) -> (usize, State) {
        let mut from = start;
        while i < self.line.len() {
            match self.at(i) {
                '"' => {
                    let run = self.count(i, '"');
                    i += run;
                    if run >= quotes {
                        self.push(from, i, Token::String);
                        return (i, State::Normal);
                    }
                }
                '{' if dollars > 0 => i = self.hole(&mut from, i, dollars),
                _ => i += 1,
            }
        }
        self.push(from, self.line.len(), Token::String);
        (self.line.len(), State::Raw { quotes, dollars })
    }

    /// Handles `{` in an interpolated string opened by `braces` braces. Returns
    /// where the string continues; `from` moves past the hole.
    fn hole(&mut self, from: &mut usize, open: usize, braces: usize) -> usize {
        let run = self.count(open, '{');
        // `{{` escapes in normal strings, too few braces are text in raw ones.
        if run < braces || (braces == 1 && run.is_multiple_of(2)) {
            return open + run;
        }
        let start = open + run;
        let (mut depth, mut i) = (0usize, start);
        while i < self.line.len() {
            match self.at(i) {
                '"' => {
                    i += 1;
                    while i < self.line.len() && self.at(i) != '"' {
                        i += if self.at(i) == '\\' { 2 } else { 1 };
                    }
                }
                '{' | '(' | '[' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                '}' if depth == 0 => {
                    self.push(*from, start, Token::String);
                    self.previous_word.clear();
                    self.code(start, i);
                    *from = i;
                    return i + braces;
                }
                '}' => depth -= 1,
                _ => {}
            }
            i += 1;
        }
        start
    }

    fn number(&mut self, start: usize) -> usize {
        let hex = self.at(start) == '0' && matches!(self.at(start + 1), 'x' | 'X' | 'b' | 'B');
        let mut i = start;
        loop {
            let c = self.at(i);
            let exponent_sign =
                matches!(c, '+' | '-') && i > start && matches!(self.at(i - 1), 'e' | 'E') && !hex;
            if is_word(c) || exponent_sign || (c == '.' && self.at(i + 1).is_ascii_digit()) {
                i += 1;
            } else {
                break;
            }
        }
        self.push(start, i, Token::Number);
        self.previous_word.clear();
        i
    }

    fn word(&mut self, start: usize, limit: usize) -> usize {
        let mut end = start;
        while end < limit && is_word(self.at(end)) {
            end += 1;
        }
        let word: String = self.line[start..end].iter().collect();
        let escaped = start > 0 && self.at(start - 1) == '@';
        let token = if escaped {
            None
        } else if CONTROL_KEYWORDS.contains(&word.as_str()) {
            Some(Token::ControlKeyword)
        } else if KEYWORDS.contains(&word.as_str()) {
            match word.as_str() {
                "class" | "struct" | "interface" | "enum" | "record" => self.in_type_header = true,
                "namespace" => self.in_namespace = true,
                "using" if self.line[..start].iter().all(|c| c.is_whitespace()) => {
                    // `using X;` names a namespace, `using (…)` / `using var` does not.
                    let next = self.line[end..].iter().find(|c| !c.is_whitespace());
                    self.in_namespace = next.is_some_and(|c| c.is_uppercase());
                }
                _ => {}
            }
            Some(Token::Keyword)
        } else {
            self.identifier(start, end)
        };
        if let Some(token) = token {
            self.push(start, end, token);
        }
        self.previous_word = word;
        end
    }

    /// There is no semantic model, so names are classified by how they are used.
    fn identifier(&self, start: usize, end: usize) -> Option<Token> {
        if self.in_namespace {
            return None;
        }
        let mut next = end;
        while self.at(next).is_whitespace() {
            next += 1;
        }
        let after = self.at(next);
        let member = start > 0 && self.at(start - 1) == '.';
        let after_new = self.previous_word == "new";
        if after == '(' && !after_new && !self.in_type_header {
            return Some(Token::Method);
        }
        if !self.at(start).is_uppercase() {
            return None;
        }
        let declares = next > end && (is_word(after) || after == '@') && !member;
        let is_type = after_new
            || self.in_type_header
            || matches!(self.previous_word.as_str(), "as" | "is")
            || (declares && !self.next_is_operator_word(next))
            || (after == '.' && !member)
            || (after == '<' && next == end)
            || (after == '[' && self.at(next + 1) == ']')
            || (after == '?' && next == end && !matches!(self.at(next + 1), '.' | '?' | '['))
            || (start > 0 && self.at(start - 1) == '<');
        is_type.then_some(Token::Type)
    }

    fn next_is_operator_word(&self, start: usize) -> bool {
        let word: String = self.line[start..]
            .iter()
            .take_while(|c| is_word(**c))
            .collect();
        matches!(
            word.as_str(),
            "is" | "as" | "in" | "and" | "or" | "with" | "switch" | "when"
        )
    }
}

fn starts_with(line: &[char], at: usize, pattern: &str) -> bool {
    let mut i = at;
    pattern.chars().all(|c| {
        i += 1;
        line.get(i - 1) == Some(&c)
    })
}

fn find(line: &[char], from: usize, pattern: &str) -> Option<usize> {
    (from..line.len()).find(|&i| starts_with(line, i, pattern))
}

fn lex_xml(line: &[char], mut state: State, spans: &mut Vec<Span>) -> State {
    let mut i = 0;
    let mut push = |start: usize, end: usize, token| {
        if start < end {
            spans.push(Span { start, end, token });
        }
    };
    while i < line.len() {
        match state {
            State::XmlComment | State::XmlCdata => {
                let (close, token) = if state == State::XmlComment {
                    ("-->", Token::Comment)
                } else {
                    ("]]>", Token::String)
                };
                let end = find(line, i, close).map(|p| p + 3);
                push(i, end.unwrap_or(line.len()), token);
                let Some(end) = end else { return state };
                i = end;
                state = State::Normal;
            }
            State::XmlTag => match line[i] {
                '>' => {
                    push(i, i + 1, Token::Tag);
                    i += 1;
                    state = State::Normal;
                }
                quote @ ('"' | '\'') => {
                    let end = (i + 1..line.len()).find(|&p| line[p] == quote);
                    let end = end.map_or(line.len(), |p| p + 1);
                    push(i, end, Token::String);
                    i = end;
                }
                '/' | '?' => {
                    push(i, i + 1, Token::Tag);
                    i += 1;
                }
                c if c.is_whitespace() || c == '=' => i += 1,
                _ => {
                    let end = (i..line.len())
                        .find(|&p| line[p].is_whitespace() || "=/>\"'".contains(line[p]))
                        .unwrap_or(line.len());
                    push(i, end, Token::Attribute);
                    i = end;
                }
            },
            _ => {
                if starts_with(line, i, "<!--") {
                    state = State::XmlComment;
                } else if starts_with(line, i, "<![CDATA[") {
                    state = State::XmlCdata;
                } else if line[i] == '<'
                    && line
                        .get(i + 1)
                        .is_some_and(|c| c.is_alphabetic() || "/?!_".contains(*c))
                {
                    let name = (i + 2..line.len())
                        .find(|&p| line[p].is_whitespace() || "/>".contains(line[p]))
                        .unwrap_or(line.len());
                    push(i, name, Token::Tag);
                    i = name;
                    state = State::XmlTag;
                } else {
                    i += 1;
                }
            }
        }
    }
    state
}

fn lex_json(line: &[char], spans: &mut Vec<Span>) {
    let mut i = 0;
    while i < line.len() {
        let start = i;
        let c = line[i];
        let token = if starts_with(line, i, "//") {
            i = line.len();
            Token::Comment
        } else if c == '"' {
            i += 1;
            while i < line.len() && line[i] != '"' {
                i += if line[i] == '\\' { 2 } else { 1 };
            }
            i = (i + 1).min(line.len());
            let next = line[i..].iter().find(|c| !c.is_whitespace());
            if next == Some(&':') {
                Token::Attribute
            } else {
                Token::String
            }
        } else if c.is_ascii_digit() || c == '-' {
            while i < line.len() && (is_word(line[i]) || "+-.".contains(line[i])) {
                i += 1;
            }
            Token::Number
        } else if c.is_alphabetic() {
            while i < line.len() && is_word(line[i]) {
                i += 1;
            }
            Token::Keyword
        } else {
            i += 1;
            continue;
        };
        spans.push(Span {
            start,
            end: i,
            token,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex(language: Language, state: State, line: &str) -> (Vec<(String, Token)>, State) {
        let chars: Vec<char> = line.chars().collect();
        let (spans, state) = lex_line(language, state, &chars);
        let mut last = 0;
        let tokens = spans
            .iter()
            .map(|s| {
                assert!(
                    s.start >= last && s.end <= chars.len(),
                    "bad span in {line}"
                );
                last = s.end;
                (chars[s.start..s.end].iter().collect(), s.token)
            })
            .collect();
        (tokens, state)
    }

    fn cs(line: &str) -> Vec<(String, Token)> {
        lex(Language::CSharp, State::Normal, line).0
    }

    fn has(tokens: &[(String, Token)], text: &str, token: Token) -> bool {
        tokens.contains(&(text.to_owned(), token))
    }

    #[test]
    fn classifies_code() {
        let t = cs("public static Foo Create(int count) => new Bar(count, 0x1F); // done");
        assert!(has(&t, "public", Token::Keyword));
        assert!(has(&t, "Foo", Token::Type));
        assert!(has(&t, "Create", Token::Method));
        assert!(has(&t, "Bar", Token::Type));
        assert!(has(&t, "0x1F", Token::Number));
        assert!(has(&t, "// done", Token::Comment));
        assert!(has(
            &cs("if (x is Foo) return;"),
            "return",
            Token::ControlKeyword
        ));
        assert!(!has(&cs("using System.Text;"), "System", Token::Type));
        assert!(has(&cs("class A : Base"), "Base", Token::Type));
        assert_eq!(cs("  #region X")[0].1, Token::Preprocessor);
        assert_eq!(cs("/// <summary>")[0].1, Token::DocComment);
        assert!(cs("@class.Name;").is_empty());
    }

    #[test]
    fn strings_hide_comments_and_escapes() {
        let t = cs(r#"var a = "x \" // no"; b();"#);
        assert!(has(&t, r#""x \" // no""#, Token::String));
        assert!(has(&t, "b", Token::Method));
        let t = cs(r#"a = '"'; b = "c";"#);
        assert!(has(&t, r#"'"'"#, Token::String) && has(&t, r#""c""#, Token::String));
        // An escape at the very end of an unfinished line must not overrun it.
        cs(r#"a = "\"#);
        cs(r"a = '\");
    }

    #[test]
    fn interpolation_holes_are_code() {
        let t = cs(r#"$"a {Get("}")} b {{c}}" + 1"#);
        assert!(has(&t, "Get", Token::Method));
        assert!(has(&t, r#"} b {{c}}""#, Token::String));
        assert!(has(&t, "1", Token::Number));
        cs(r#"$"{unfinished"#);
    }

    #[test]
    fn multi_line_states() {
        let (_, state) = lex(Language::CSharp, State::Normal, "x /* a");
        assert_eq!(state, State::BlockComment);
        let (t, state) = lex(Language::CSharp, state, "b */ int");
        assert_eq!(state, State::Normal);
        assert!(has(&t, "int", Token::Keyword));

        let (_, state) = lex(Language::CSharp, State::Normal, r#"x = @"a "" b"#);
        assert_eq!(
            state,
            State::Verbatim {
                interpolated: false
            }
        );
        assert_eq!(lex(Language::CSharp, state, r#"c";"#).1, State::Normal);

        let (_, state) = lex(Language::CSharp, State::Normal, r#"x = $$""""#);
        assert_eq!(
            state,
            State::Raw {
                quotes: 3,
                dollars: 2
            }
        );
        let (t, same) = lex(Language::CSharp, state, r#"{a} "q" {{int}}"#);
        assert_eq!(same, state);
        assert!(has(&t, "int", Token::Keyword));
        assert_eq!(lex(Language::CSharp, state, r#"  """;"#).1, State::Normal);
        // Empty strings are not the start of a raw string.
        assert_eq!(
            lex(Language::CSharp, State::Normal, r#"a = "";"#).1,
            State::Normal
        );
    }

    #[test]
    fn xml_and_json() {
        let (t, state) = lex(Language::Xml, State::Normal, r#"<A B="c">x</A><!-- d"#);
        assert!(has(&t, "<A", Token::Tag) && has(&t, "B", Token::Attribute));
        assert!(has(&t, r#""c""#, Token::String));
        assert_eq!(state, State::XmlComment);
        assert_eq!(lex(Language::Xml, State::Normal, "<A").1, State::XmlTag);
        let (t, _) = lex(
            Language::Json,
            State::Normal,
            r#"{"a": "b", "c": -1.5, "d": true}"#,
        );
        assert!(has(&t, r#""a""#, Token::Attribute) && has(&t, r#""b""#, Token::String));
        assert!(has(&t, "-1.5", Token::Number) && has(&t, "true", Token::Keyword));
    }
}
