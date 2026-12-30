//! Drives the whole window with simulated input, without opening one.

use crate::app::App;
use eframe::egui::{
    self, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, ViewportCommand, pos2,
    vec2,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const CTRL: Modifiers = Modifiers {
    ctrl: true,
    command: true,
    ..Modifiers::NONE
};
const CTRL_SHIFT: Modifiers = Modifiers {
    shift: true,
    ..CTRL
};

struct Window<A = App> {
    ctx: egui::Context,
    app: A,
    time: f64,
    texts: Vec<(String, Rect)>,
    commands: Vec<ViewportCommand>,
}

impl Window {
    fn open(path: &Path) -> Self {
        Self::start(App::new(Some(path.to_owned())))
    }
}

impl<A: eframe::App> Window<A> {
    fn start(app: A) -> Self {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let mut window = Self {
            ctx,
            app,
            time: 0.0,
            texts: vec![],
            commands: vec![],
        };
        window.settle();
        window
    }

    fn frame(&mut self, events: Vec<Event>, close: bool) {
        self.time += 0.05;
        let focused = !events.contains(&Event::WindowFocused(false));
        let mut input = RawInput {
            focused,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        if close {
            let viewport = input.viewports.get_mut(&input.viewport_id).unwrap();
            viewport.events.push(egui::ViewportEvent::Close);
        }
        let mut frame = eframe::Frame::_new_kittest();
        self.ctx.begin_pass(input);
        let ctx = self.ctx.clone();
        self.app.logic(&ctx, &mut frame);
        ctx.root_ui(|ui| self.app.ui(ui, &mut frame));
        let output = self.ctx.end_pass();
        self.texts.clear();
        for clipped in &output.shapes {
            collect_texts(&clipped.shape, clipped.clip_rect, &mut self.texts);
        }
        self.commands = output
            .viewport_output
            .values()
            .flat_map(|v| v.commands.clone())
            .collect();
        output.drop_without_applying_deltas();
    }

    fn wait_for_build(&mut self) {
        let start = Instant::now();
        while self.shows("Build läuft") && start.elapsed() < Duration::from_secs(90) {
            std::thread::sleep(Duration::from_millis(50));
            self.frame(vec![], false);
        }
        self.settle();
    }

    fn settle(&mut self) {
        (0..3).for_each(|_| self.frame(vec![], false));
    }

    fn find(&self, text: &str) -> Option<Rect> {
        self.texts
            .iter()
            .find(|(t, _)| t == text)
            .map(|(_, rect)| *rect)
    }

    fn shows(&self, part: &str) -> bool {
        self.texts.iter().any(|(t, _)| t.contains(part))
    }

    fn click(&mut self, text: &str) {
        let pos = self
            .find(text)
            .unwrap_or_else(|| panic!("{text:?} not in {:?}", self.texts))
            .center();
        self.click_at(pos, PointerButton::Primary);
    }

    fn click_at(&mut self, pos: Pos2, button: PointerButton) {
        self.frame(vec![Event::PointerMoved(pos)], false);
        for pressed in [true, false] {
            let modifiers = Modifiers::NONE;
            let event = Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            };
            self.frame(vec![event], false);
        }
        self.settle();
    }

    fn double_click(&mut self, text: &str) {
        let pos = self.find(text).unwrap().center();
        self.frame(vec![Event::PointerMoved(pos)], false);
        for pressed in [true, false, true, false] {
            let (button, modifiers) = (PointerButton::Primary, Modifiers::NONE);
            self.frame(
                vec![Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                }],
                false,
            );
        }
        self.settle();
        // Later clicks must not count as part of this one.
        self.time += 1.0;
    }

    fn key(&mut self, modifiers: Modifiers, key: Key) {
        let mut events = vec![Event::ModifiersChanged(modifiers)];
        events.extend([true, false].map(|pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }));
        events.push(Event::ModifiersChanged(Modifiers::NONE));
        self.frame(events, false);
        self.settle();
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            if c == '\n' {
                self.key(Modifiers::NONE, Key::Enter);
            } else {
                self.frame(vec![Event::Text(c.to_string())], false);
            }
        }
        self.settle();
    }

    fn wait_for_autosave(&mut self) {
        std::thread::sleep(Duration::from_millis(650));
        self.settle();
    }
}

fn collect_texts(shape: &Shape, clip: Rect, texts: &mut Vec<(String, Rect)>) {
    match shape {
        Shape::Text(text) => {
            let rect = text.visual_bounding_rect().intersect(clip);
            if rect.is_positive() {
                texts.push((text.galley.text().to_owned(), rect));
            }
        }
        Shape::Vec(shapes) => shapes.iter().for_each(|s| collect_texts(s, clip, texts)),
        _ => {}
    }
}

const PROGRAM: &str = "class P\r\n{\r\n    static void Main() { }\r\n}\r\n";
const SDK: &str = r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net6.0</TargetFramework></PropertyGroup></Project>"#;

/// A project folder that is removed when the test is done.
struct Project(PathBuf);

impl Project {
    fn new(name: &str, project: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ferrosharp-ui-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("App.csproj"), project).unwrap();
        std::fs::write(dir.join("Program.cs"), PROGRAM).unwrap();
        Self(dir)
    }

    fn open(&self) -> Window {
        Window::open(&self.0.join("App.csproj"))
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn edits_are_saved_automatically() {
    let project = Project::new("autosave", SDK);
    let mut window = project.open();
    window.double_click("Program.cs");
    assert!(window.shows("Gespeichert"));
    // The editor has the focus right away.
    window.key(CTRL, Key::End);
    window.type_text("// größer {");
    assert!(window.shows("Nicht gespeichert"));
    assert_eq!(project.read("Program.cs"), PROGRAM);
    window.wait_for_autosave();
    assert_eq!(project.read("Program.cs"), format!("{PROGRAM}// größer {{"));
    assert!(!window.shows("Nicht gespeichert"));

    window.key(CTRL, Key::Z);
    window.key(CTRL, Key::Z);
    window.key(CTRL, Key::Z);
    window.wait_for_autosave();
    assert_eq!(project.read("Program.cs"), PROGRAM);
}

#[test]
fn clicking_places_the_cursor() {
    let project = Project::new("mouse", SDK);
    let mut window = project.open();
    window.double_click("Program.cs");
    let line = window.find("    static void Main() { }").unwrap();
    window.click_at(line.right_center() - vec2(1.0, 0.0), PointerButton::Primary);
    assert!(window.shows("Zeile 3, Spalte 27"), "{:?}", window.texts);
    // Below the text the cursor goes to the end.
    window.time += 1.0;
    window.click_at(pos2(900.0, 700.0), PointerButton::Primary);
    assert!(window.shows("Zeile 5, Spalte 1"));
}

#[test]
fn conflicts_ask_instead_of_overwriting() {
    let project = Project::new("conflict", SDK);
    let mut window = project.open();
    window.double_click("Program.cs");
    window.type_text("x");
    std::fs::write(project.0.join("Program.cs"), "von git").unwrap();
    window.wait_for_autosave();
    assert_eq!(project.read("Program.cs"), "von git");
    assert!(window.shows("außerhalb der IDE geändert"));

    // The window refuses to close as long as the edit is not on disk.
    window.frame(vec![], true);
    assert!(window.commands.contains(&ViewportCommand::CancelClose));
    window.settle();
    assert!(window.shows("Nicht alles ist gespeichert"));
    window.click("Abbrechen");

    window.click("Version von der Platte laden");
    assert!(window.shows("von git") && !window.shows("außerhalb der IDE"));
    window.frame(vec![], true);
    assert!(!window.commands.contains(&ViewportCommand::CancelClose));
}

#[test]
fn search_and_replace() {
    let project = Project::new("search", SDK);
    let mut window = project.open();
    window.double_click("Program.cs");
    window.key(CTRL, Key::H);
    window.type_text("main");
    assert!(window.shows("1 Treffer"));
    window.key(Modifiers::NONE, Key::Tab);
    let field = window.find("Ersetzen durch").unwrap().center();
    window.click_at(field, PointerButton::Primary);
    window.type_text("Start");
    window.click("Alle ersetzen");
    window.wait_for_autosave();
    assert_eq!(project.read("Program.cs"), PROGRAM.replace("Main", "Start"));
}

#[test]
fn quick_open_finds_files() {
    let project = Project::new("quick", SDK);
    std::fs::create_dir(project.0.join("Sub")).unwrap();
    std::fs::write(project.0.join("Sub/OrderService.cs"), "// gefunden").unwrap();
    let mut window = project.open();
    window.key(CTRL, Key::P);
    window.type_text("os");
    let start = Instant::now();
    while !window.shows("OrderService.cs") && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
        window.settle();
    }
    window.key(Modifiers::NONE, Key::Enter);
    assert!(window.shows("// gefunden"), "{:?}", window.texts);
}

#[test]
fn new_and_renamed_files_reach_classic_projects() {
    let classic = "<Project xmlns=\"http://schemas.microsoft.com/developer/msbuild/2003\">\r\n  <ItemGroup>\r\n    <Compile Include=\"Program.cs\" />\r\n  </ItemGroup>\r\n</Project>\r\n";
    let project = Project::new("files", classic);
    let mut window = project.open();
    let row = window.find("Program.cs").unwrap().center();
    window.click_at(row, PointerButton::Secondary);
    window.click("Neue Klasse …");
    window.type_text("Kunde\n");
    assert_eq!(
        project.read("Kunde.cs"),
        "namespace App\r\n{\r\n    public class Kunde\r\n    {\r\n    }\r\n}\r\n"
    );
    assert!(project.read("App.csproj").contains(
        "    <Compile Include=\"Program.cs\" />\r\n    <Compile Include=\"Kunde.cs\" />\r\n"
    ));

    let row = window.find("Kunde.cs").unwrap().center();
    window.click_at(row, PointerButton::Secondary);
    window.click("Umbenennen …");
    window.key(CTRL, Key::A);
    window.type_text("Person.cs\n");
    assert!(project.0.join("Person.cs").exists() && !project.0.join("Kunde.cs").exists());
    let text = project.read("App.csproj");
    assert!(text.contains("\"Person.cs\"") && !text.contains("Kunde"));
}

#[test]
fn changed_solutions_are_read_again() {
    let project = Project::new("solution", SDK);
    let solution = project.0.join("All.slnx");
    std::fs::write(
        &solution,
        "<Solution><Project Path=\"App.csproj\" /></Solution>",
    )
    .unwrap();
    let mut window = Window::open(&solution);
    std::thread::sleep(Duration::from_millis(20));
    let text =
        "<Solution><Project Path=\"App.csproj\" /><Project Path=\"Neu.csproj\" /></Solution>";
    std::fs::write(&solution, text).unwrap();
    for focused in [false, true] {
        window.frame(vec![Event::WindowFocused(focused)], false);
    }
    window.settle();
    assert!(window.shows("Neu (fehlt)"), "{:?}", window.texts);
}

#[test]
#[ignore = "braucht das .NET SDK"]
fn build_errors_lead_to_the_code() {
    let project = Project::new("build", SDK);
    let mut window = project.open();
    window.key(CTRL_SHIFT, Key::B);
    window.wait_for_build();
    assert!(window.shows("Build erfolgreich"), "{:?}", window.texts);
    window.key(CTRL_SHIFT, Key::B);
    window.wait_for_build();
    assert!(window.shows("Alles aktuell"), "{:?}", window.texts);

    window.double_click("Program.cs");
    window.key(CTRL, Key::End);
    window.type_text("fehler");
    // Building saves first, without waiting for autosave.
    window.key(CTRL_SHIFT, Key::B);
    assert!(project.read("Program.cs").ends_with("fehler"));
    window.wait_for_build();
    assert!(window.shows("Build fehlgeschlagen"), "{:?}", window.texts);
    window.key(CTRL, Key::Home);
    assert!(window.shows("Zeile 1, Spalte 1"));
    window.key(Modifiers::NONE, Key::F8);
    assert!(window.shows("Zeile 5, Spalte"), "{:?}", window.texts);

    // The message moves along with its line.
    window.key(CTRL, Key::Home);
    window.type_text("\n\n");
    window.key(Modifiers::NONE, Key::F8);
    assert!(window.shows("Zeile 7, Spalte"));
}

#[test]
fn offers_updates() {
    let project = Project::new("update", SDK);
    let mut window = project.open();
    assert!(!window.shows("ist verfügbar"));
    let release = crate::update::Release::example();
    window.app.updater.available = Some(release.clone());
    window.settle();
    assert!(window.shows("FerroSharp 999.0.0 ist verfügbar."));
    window.click("Später");
    window.settle();
    assert!(!window.shows("ist verfügbar"));

    // A failed download is reported and can be tried again.
    window.app.updater.available = Some(release);
    window.settle();
    window.click("Aktualisieren und neu starten");
    let start = Instant::now();
    while !window.shows("Ungültige Adresse") && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
        window.frame(vec![], false);
    }
    assert!(window.shows("Ungültige Adresse"), "{:?}", window.texts);
    assert!(window.shows("Aktualisieren und neu starten"));
}

#[test]
fn shows_licenses() {
    let project = Project::new("licenses", SDK);
    let mut window = project.open();
    window.click("Hilfe");
    window.settle();
    window.click("Lizenzen");
    window.settle();
    assert!(window.shows("MIT License"), "{:?}", window.texts);
    assert!(window.shows("Copyright (c) 2026 DGA06"));
    window.click("Schließen");
    window.settle();
    assert!(!window.shows("MIT License"));
}

#[test]
fn removes_recent_solutions() {
    let project = Project::new("recent", SDK);
    let mut window = project.open();
    let long = format!("C:\\{}.sln", "Ordner\\".repeat(60));
    for solution in ["C:\\Eins.sln", &long] {
        window.app.settings.remember(crate::settings::Session {
            solution: solution.into(),
            ..Default::default()
        });
    }
    window.click("Datei");
    window.click("Solution schließen");
    assert!(window.shows("Zuletzt geöffnet"));
    let own = project.0.join("App.csproj").display().to_string();
    // The newest entry comes first.
    let remove = |window: &mut Window, path: &str| {
        let row = window.find(path).unwrap();
        let mut buttons = window.texts.iter().filter(|(text, _)| text == "×");
        let (_, button) = buttons
            .find(|(_, rect)| rect.top() >= row.top() - 6.0 && rect.left() > row.right())
            .unwrap();
        let position = button.center();
        assert!(position.x < 1280.0 && position.y < row.bottom() + 6.0);
        window.click_at(position, PointerButton::Primary);
        assert!(!window.shows(path), "{:?}", window.texts);
    };
    // A path that needs several lines pushes the next one down.
    let (first, second) = (window.find(&long).unwrap(), window.find(&own).unwrap());
    let top = window.find("C:\\Eins.sln").unwrap();
    assert!(first.height() > 2.0 * top.height());
    let mut rows = [first, second, top];
    rows.sort_by(|a, b| a.top().total_cmp(&b.top()));
    assert!(
        rows.windows(2).all(|w| w[0].bottom() <= w[1].top()),
        "{rows:?}"
    );
    remove(&mut window, "C:\\Eins.sln");
    assert!(window.shows(&own) && window.shows(&long));
    remove(&mut window, &long);
    remove(&mut window, &own);
    assert!(!window.shows("Zuletzt geöffnet"));
    assert!(project.0.join("App.csproj").exists());
}

#[cfg(windows)]
#[test]
fn setup_installs_where_the_user_wants() {
    use crate::{install::TestPlaces, setup::Setup};
    let test = TestPlaces::new("setup");
    let program = test.root.join("setup.exe");
    std::fs::write(&program, "programm").unwrap();
    let open = || {
        let dir = test.places.dir();
        let mut setup = Setup::new(test.places.clone(), program.clone(), dir, false);
        setup.start = false;
        Window::start(setup)
    };
    let closes = |window: &Window<Setup>| window.commands.contains(&ViewportCommand::Close);
    let version = env!("CARGO_PKG_VERSION");

    let mut window = open();
    assert!(window.shows(&format!("FerroSharp {version} installieren")));
    let old = test.places.dir().display().to_string();
    let change = |window: &mut Window<Setup>, dir: &str| {
        let field = window.texts.iter().find(|(text, _)| text.contains(":\\"));
        let field = field.unwrap().1.center();
        window.click_at(field, PointerButton::Primary);
        window.key(CTRL, Key::A);
        window.frame(vec![Event::Text(dir.to_owned())], false);
        window.settle();
    };
    change(&mut window, "C:");
    window.click("Installieren");
    assert!(window.shows("Bitte einen vollständigen Pfad angeben"));
    assert!(test.places.installed_version().is_none());

    let mut window = open();
    let own = test.root.join("Eigener Ordner");
    change(&mut window, &own.display().to_string());
    window.click("Verknüpfung auf dem Desktop anlegen");
    let position = window.find("Installieren").unwrap().center();
    window.frame(vec![Event::PointerMoved(position)], false);
    let mut closed = false;
    for pressed in [true, false] {
        let event = Event::PointerButton {
            pos: position,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        window.frame(vec![event], false);
        closed |= closes(&window);
    }
    assert!(closed, "{:?}", window.texts);
    assert_eq!(
        std::fs::read(own.join("ferrosharp.exe")).unwrap(),
        b"programm"
    );
    assert!(test.has_desktop_shortcut() && !Path::new(&old).exists());

    // Installed by now, so the window offers to do it again.
    assert!(open().shows("erneut installieren"));
}

#[test]
fn settings_apply_at_once() {
    let project = Project::new("settings", SDK);
    let mut window = project.open();
    window.double_click("Program.cs");
    window.key(CTRL, Key::Comma);
    assert!(window.shows("Größe der Oberfläche"), "{:?}", window.texts);
    // The page takes the place of the editor, which keeps its file.
    assert!(!window.shows("static void Main"));

    window.click("Beim Start nach Updates suchen");
    assert!(!window.app.settings.check_updates);
    window.click("Ausgabe beim Start eines Builds zeigen");
    assert!(!window.app.settings.show_output);
    window.click("Letzte Solution beim Start öffnen");
    assert!(!window.app.settings.reopen_last);

    window.click("Wie Windows (Deutsch)");
    window.click("English");
    assert!(window.shows("Interface size") && window.shows("Ready"));
    assert!(window.shows("File") && !window.shows("Größe der Oberfläche"));

    window.click("Reset to defaults");
    let settings = &window.app.settings;
    assert!(settings.check_updates && settings.show_output && settings.reopen_last);
    assert_eq!(settings.sessions.len(), 1);
    // The default is the language of Windows again.
    assert!(window.shows("Größe der Oberfläche"));

    // Escape closes an open list first, then the page.
    window.click("100 %");
    window.key(Modifiers::NONE, Key::Escape);
    assert!(window.shows("Größe der Oberfläche"));
    window.key(Modifiers::NONE, Key::Escape);
    assert!(!window.shows("Größe der Oberfläche"));
    assert!(window.shows("static void Main"));

    window.click("Datei");
    window.click("Einstellungen …");
    assert!(window.shows("Größe der Oberfläche"));
    window.click("Lizenzen");
    assert!(window.shows("MIT License"));
    window.key(Modifiers::NONE, Key::Escape);
    assert!(!window.shows("MIT License") && window.shows("Größe der Oberfläche"));
    // Opening a file leads back to the editor.
    window.key(CTRL, Key::P);
    window.type_text("Program");
    window.key(Modifiers::NONE, Key::Enter);
    assert!(!window.shows("Größe der Oberfläche"));
    assert!(window.shows("static void Main"));
}

#[test]
fn autosave_follows_the_setting() {
    let project = Project::new("delay", SDK);
    let mut window = project.open();
    window.app.settings.autosave_seconds = 3.0;
    window.double_click("Program.cs");
    window.type_text("x");
    window.wait_for_autosave();
    assert_eq!(project.read("Program.cs"), PROGRAM);
    window.app.settings.autosave_seconds = 0.2;
    window.settle();
    assert_eq!(project.read("Program.cs"), format!("x{PROGRAM}"));
}

/// Walks through the interface and looks for texts that are still German.
#[test]
fn everything_is_translated() {
    let project = Project::new("english", SDK);
    std::fs::write(project.0.join("Gone.cs"), "").unwrap();
    let mut window = project.open();
    window.key(CTRL, Key::Comma);
    window.click("Wie Windows (Deutsch)");
    window.click("English");
    window.key(Modifiers::NONE, Key::Escape);
    let mut seen = std::collections::BTreeSet::new();
    let mut look = |window: &Window| {
        for (text, _) in &window.texts {
            // Contents of files and the license texts are not ours.
            let words: Vec<&str> = text.split(|c: char| !c.is_alphabetic()).collect();
            let german = [
                "Datei",
                "Ordner",
                "Fehler",
                "Abbrechen",
                "Schließen",
                "Suchen",
                "nicht",
                "und",
                "der",
                "die",
                "das",
                "Neue",
                "Zeile",
                "Strg",
                "Umschalt",
                "Bereit",
                "Lizenzen",
                "Gespeichert",
                "Ausgabe",
                "Hilfe",
                "Bearbeiten",
                "Erstellen",
                "Treffer",
            ];
            let own_language = text.contains("Deutsch") || text.contains("Sprache");
            let found = words.iter().any(|w| german.contains(w))
                || text.contains(['ä', 'ö', 'ü', 'ß', 'Ä', 'Ö', 'Ü']);
            assert!(!found || own_language, "{text}");
            seen.insert(text.clone());
        }
    };
    window.app.updater.available = Some(crate::update::Release::example());
    window.frame(vec![], false);
    window.settle();
    window.double_click("Program.cs");
    look(&window);
    for menu in ["File", "Edit", "Build", "Help"] {
        window.click(menu);
        look(&window);
        window.key(Modifiers::NONE, Key::Escape);
    }
    for name in ["Program.cs", "App"] {
        let row = window.find(name).unwrap().center();
        window.click_at(row, PointerButton::Secondary);
        look(&window);
        window.key(Modifiers::NONE, Key::Escape);
    }
    for key in [Key::H, Key::G, Key::P, Key::Comma] {
        window.key(CTRL, key);
        look(&window);
        if key != Key::H {
            window.key(Modifiers::NONE, Key::Escape);
        }
    }
    window.type_text("x");
    std::fs::write(project.0.join("Program.cs"), "git").unwrap();
    window.wait_for_autosave();
    look(&window);
    window.frame(vec![], true);
    window.settle();
    look(&window);
    window.click("Cancel");
    window.click("Load the version on disk");
    window.click("Show output");
    look(&window);
    window.click("File");
    window.click("Close solution");
    look(&window);
    for text in [
        "Undo",
        "Rebuild",
        "Go to line",
        "Settings",
        "Recent",
        "Matches: 0",
    ] {
        assert!(seen.contains(text), "{text} not in {seen:#?}");
    }
}

#[test]
fn settings_are_centered() {
    let project = Project::new("center", SDK);
    let mut window = project.open();
    let tree = window.find("Program.cs").expect("the tree is visible");
    window.key(CTRL, Key::Comma);
    assert_eq!(window.find("Program.cs"), None);
    let left = window.find("Einstellungen").unwrap().left();
    let right = window.find("Schließen").unwrap().right();
    // The text of the button ends a little before its border.
    let (before, after) = (left, 1280.0 - right);
    assert!((before - after).abs() < 8.0, "{before} {after}");
    window.key(Modifiers::NONE, Key::Escape);
    assert_eq!(window.find("Program.cs"), Some(tree));
}
