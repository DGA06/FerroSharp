//! The language of the user interface. The texts are in `lang`, one file per
//! language. A new file there is all it takes to add a language.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::LazyLock;

// `FILES` with the code and the content of every language, from `build.rs`.
include!(concat!(env!("OUT_DIR"), "/languages.rs"));

static TEXTS: LazyLock<Vec<HashMap<&str, String>>> = LazyLock::new(|| {
    let parse = |(_, json): &(&'static str, &'static str)| {
        serde_json::from_str(json).expect("a test checks the language files")
    };
    FILES.iter().map(parse).collect()
});

/// Index into `FILES`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Language(u8);

impl Language {
    pub fn all() -> impl Iterator<Item = Self> {
        (0..FILES.len()).map(|index| Self(index as u8))
    }

    /// `de` or `pt-BR`, the name of the file.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::all().find(|language| language.code().eq_ignore_ascii_case(code))
    }

    pub fn code(self) -> &'static str {
        FILES[usize::from(self.0)].0
    }

    /// In the language itself, so that everyone finds their own.
    pub fn name(self) -> &'static str {
        self.text("language.name")
    }

    /// Language and country, for the build tools.
    pub fn culture(self) -> &'static str {
        self.text("language.culture")
    }

    fn text(self, key: &str) -> &'static str {
        let texts = &TEXTS[usize::from(self.0)];
        let text = texts.get(key);
        debug_assert!(text.is_some(), "{key} is missing in {}.json", self.code());
        text.map_or("", String::as_str)
    }

    /// The language of Windows, or English if there are no texts for it.
    fn system() -> Self {
        let culture = system_culture();
        let short = culture.split(['-', '_', '.']).next().unwrap_or_default();
        Self::from_code(&culture)
            .or_else(|| Self::from_code(short))
            .or_else(|| Self::from_code("en"))
            .unwrap_or(Self(0))
    }
}

/// For example `de-DE`.
fn system_culture() -> String {
    if cfg!(test) {
        return "de-DE".into();
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
        let mut name = [0u16; 85];
        // SAFETY: the buffer is valid for the length passed.
        let length = unsafe {
            let id = u32::from(GetUserDefaultUILanguage());
            LCIDToLocaleName(id, name.as_mut_ptr(), name.len() as i32, 0)
        };
        // The length includes the final null.
        String::from_utf16_lossy(&name[..(length.max(1) - 1) as usize])
    }
    #[cfg(not(windows))]
    std::env::var("LANG").unwrap_or_default()
}

/// The setting of the user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "&'static str")]
pub enum Choice {
    /// Like Windows.
    #[default]
    Automatic,
    Fixed(Language),
}

impl From<Choice> for &'static str {
    fn from(choice: Choice) -> Self {
        match choice {
            Choice::Automatic => "auto",
            Choice::Fixed(language) => language.code(),
        }
    }
}

impl From<String> for Choice {
    /// Unknown languages, e.g. of a newer version, are no error.
    fn from(text: String) -> Self {
        Language::from_code(&text).map_or(Self::Automatic, Self::Fixed)
    }
}

impl Choice {
    pub fn language(self) -> Language {
        match self {
            Self::Automatic => Language::system(),
            Self::Fixed(language) => language,
        }
    }
}

#[cfg(not(test))]
mod current {
    use super::Language;
    use std::sync::atomic::{AtomicU8, Ordering};

    static INDEX: AtomicU8 = AtomicU8::new(0);

    pub fn set(language: Language) {
        INDEX.store(language.0, Ordering::Relaxed);
    }

    pub fn get() -> Language {
        Language(INDEX.load(Ordering::Relaxed))
    }
}

/// Tests run side by side, so each has a language of its own.
#[cfg(test)]
mod current {
    use super::Language;
    use std::cell::Cell;

    thread_local!(static LANGUAGE: Cell<Option<Language>> = const { Cell::new(None) });

    pub fn set(language: Language) {
        LANGUAGE.set(Some(language));
    }

    pub fn get() -> Language {
        LANGUAGE.get().unwrap_or_else(Language::system)
    }
}

pub use current::set as set_language;

/// The text in the current language. The key has to be a literal, so that the
/// tests find it.
pub fn tr(key: &str) -> &'static str {
    current::get().text(key)
}

/// A text with values: `trf!("file.saving_failed", error = e)`.
macro_rules! trf {
    ($key:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::i18n::fill(
            $crate::i18n::tr($key),
            &[$((stringify!($name), &$value as &dyn std::fmt::Display)),+],
        )
    };
}
pub(crate) use trf;

/// Replaces `{name}` by its value.
pub fn fill(text: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut result = String::with_capacity(text.len() + 32);
    let mut rest = text;
    // Only looks at the text itself, values may contain braces.
    while let Some((before, after)) = rest.split_once('{') {
        result += before;
        let (name, after) = after.split_once('}').unwrap_or((after, ""));
        match values.iter().find(|(n, _)| *n == name) {
            Some((_, value)) => result += &value.to_string(),
            None => debug_assert!(false, "no value for {name} in {text}"),
        }
        rest = after;
    }
    result + rest
}

/// Keys as they are labelled on the keyboard: `Ctrl+Shift+B`.
pub fn shortcut(keys: &str) -> String {
    keys.replace("Ctrl", tr("key.ctrl"))
        .replace("Shift", tr("key.shift"))
        .replace("Comma", tr("key.comma"))
        .replace("Break", tr("key.break"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    fn placeholders(text: &str) -> BTreeSet<&str> {
        let parts = text.split('{').skip(1);
        parts.map(|p| p.split_once('}').unwrap().0).collect()
    }

    #[test]
    fn languages_are_complete() {
        let read = |json| serde_json::from_str::<BTreeMap<String, String>>(json).unwrap();
        let english = FILES.iter().find(|(code, _)| *code == "en").unwrap();
        let english = read(english.1);
        for (code, json) in FILES {
            let texts = read(json);
            let entries = json.lines().filter(|l| l.contains("\": \"")).count();
            assert_eq!(entries, texts.len(), "{code}: a key appears twice");
            for key in texts.keys() {
                assert!(english.contains_key(key), "{code}: {key} is unknown");
            }
            for (key, expected) in &english {
                let text = texts.get(key);
                let text = text.unwrap_or_else(|| panic!("{code}: {key} is missing"));
                assert!(!text.trim().is_empty(), "{code}: {key} is empty");
                let (found, expected) = (placeholders(text), placeholders(expected));
                assert_eq!(found, expected, "{code}: {key}");
            }
        }
    }

    /// Text up to the bracket that ends a call.
    fn call(source: &str) -> &str {
        let (mut depth, mut quoted, mut escaped) = (1, false, false);
        for (index, c) in source.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' if quoted => escaped = true,
                '"' => quoted = !quoted,
                '(' if !quoted => depth += 1,
                ')' if !quoted => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return &source[..index];
            }
        }
        panic!("unfinished call");
    }

    #[test]
    fn code_and_language_files_match() {
        let texts = &TEXTS[usize::from(Language::from_code("en").unwrap().0)];
        let mut unused: BTreeSet<&str> = texts.keys().copied().collect();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in std::fs::read_dir(source).unwrap() {
            let path = entry.unwrap().path();
            let code = std::fs::read_to_string(&path).unwrap();
            let code = code.split("#[cfg(test)]\nmod tests").next().unwrap();
            for (index, name) in code.match_indices("tr(").chain(code.match_indices("trf!(")) {
                let before = code[..index].chars().next_back().unwrap();
                let call = call(&code[index + name.len()..]).trim();
                let Some(key) = call.strip_prefix('"').filter(|_| !before.is_alphanumeric()) else {
                    continue;
                };
                let (key, values) = key.split_once('"').unwrap();
                let place = format!("{key} in {}", path.display());
                let text = texts.get(key).unwrap_or_else(|| panic!("missing: {place}"));
                unused.remove(key);
                for name in placeholders(text) {
                    assert!(values.contains(&format!("{name} = ")), "{name}: {place}");
                }
            }
        }
        // Used without `tr`.
        unused.retain(|key| !key.starts_with("language."));
        assert!(unused.is_empty(), "unused: {unused:?}");
    }

    #[test]
    fn choices_survive_the_settings_file() {
        let fixed = |code| Choice::Fixed(Language::from_code(code).unwrap());
        for (choice, text) in [
            (Choice::Automatic, "\"auto\""),
            (fixed("de"), "\"de\""),
            (fixed("en"), "\"en\""),
        ] {
            assert_eq!(serde_json::to_string(&choice).unwrap(), text);
            assert_eq!(serde_json::from_str::<Choice>(text).unwrap(), choice);
        }
        let unknown: Choice = serde_json::from_str("\"xx\"").unwrap();
        assert_eq!(unknown, Choice::Automatic);
    }

    #[test]
    fn texts_follow_the_language() {
        assert_eq!(tr("menu.file"), "Datei");
        assert_eq!(shortcut("Ctrl+Shift+B"), "Strg+Umschalt+B");
        set_language(Language::from_code("en").unwrap());
        assert_eq!(tr("menu.file"), "File");
        assert_eq!(
            trf!("status.position", line = 1 + 1, column = "{line}"),
            "Line 2, column {line}"
        );
        set_language(Language::system());
    }
}
