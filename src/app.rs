//! The main window: ties solution, tabs and builds together.

use crate::build::{Build, BuildEvent, Diagnostic, Severity, parse_diagnostic};
use crate::editor::{self, Decorations, Mark};
use crate::i18n::{self, Choice, shortcut, tr, trf};
use crate::incremental::Cache;
use crate::preferences;
use crate::settings::{FONT_SIZES, Session, Settings};
use crate::solution::{self, Solution};
use crate::tab::{Problem, Tab};
use crate::theme;
use crate::tree::{self, Action, NewItem, Tree};
use crate::update::{self, Event as UpdateEvent, Updater, Version};
use eframe::egui::{
    self, Align, Align2, Button, CentralPanel, Context, Frame, Id, Key, Layout, Panel, RichText,
    ScrollArea, Sense, Ui, ViewportCommand, vec2,
};
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_OUTPUT_LINES: usize = 50_000;
const QUICK_OPEN_RESULTS: usize = 14;

#[derive(Clone, Copy, PartialEq)]
enum BottomTab {
    Errors,
    Output,
}

enum Dialog {
    New {
        item: NewItem,
        dir: PathBuf,
        name: String,
    },
    Rename {
        path: PathBuf,
        name: String,
    },
    Delete(PathBuf),
    GoTo(String),
    /// Files that could not be saved keep the window open.
    CloseUnsaved,
}

enum DialogResult {
    Open,
    Cancel,
    Accept,
}

struct QuickOpen {
    query: String,
    selected: usize,
    files: Vec<PathBuf>,
    pending: Option<Receiver<Vec<PathBuf>>>,
}

#[derive(Default)]
struct Search {
    open: bool,
    replace_open: bool,
    query: String,
    replacement: String,
    match_case: bool,
    matches: Vec<Range<usize>>,
    /// What `matches` was computed for.
    key: Option<(PathBuf, u64, String, bool)>,
    focus: bool,
}

pub struct App {
    pub settings: Settings,
    solution: Option<Solution>,
    configuration: String,
    tree: Tree,
    tabs: Vec<Tab>,
    active: usize,
    focus_editor: bool,

    build: Option<Build>,
    build_cache: Arc<Mutex<Cache>>,
    output: Vec<String>,
    diagnostics: Vec<Diagnostic>,
    seen_diagnostics: HashSet<(Option<PathBuf>, usize, usize, String, String)>,
    current_diagnostic: Option<usize>,
    bottom_open: bool,
    bottom_tab: BottomTab,
    status: String,
    status_color: egui::Color32,

    search: Search,
    quick_open: Option<QuickOpen>,
    dialog: Option<Dialog>,
    dialog_fresh: bool,
    error: Option<String>,
    pub updater: Updater,
    /// The settings page takes the place of the editor.
    preferences_open: bool,
    /// The license texts while they are shown.
    licenses: Option<Vec<&'static str>>,
    was_focused: bool,
    closing: bool,
}

impl App {
    pub fn new(path: Option<PathBuf>) -> Self {
        let settings = Settings::load();
        i18n::set_language(settings.language.language());
        let mut app = Self {
            solution: None,
            configuration: "Debug".into(),
            tree: Tree::default(),
            tabs: Vec::new(),
            active: 0,
            focus_editor: false,
            build: None,
            build_cache: Arc::default(),
            output: Vec::new(),
            diagnostics: Vec::new(),
            seen_diagnostics: HashSet::new(),
            current_diagnostic: None,
            bottom_open: false,
            bottom_tab: BottomTab::Errors,
            status: tr("status.ready").into(),
            status_color: theme::WEAK_TEXT,
            search: Search::default(),
            quick_open: None,
            dialog: None,
            dialog_fresh: false,
            error: None,
            updater: Updater::default(),
            preferences_open: false,
            licenses: None,
            was_focused: true,
            closing: false,
            settings,
        };
        let last = app.settings.sessions.first().map(|s| s.solution.clone());
        if let Some(path) =
            path.or(last.filter(|_| app.settings.reopen && app.settings.reopen_last))
        {
            app.open_solution(&path);
        }
        app
    }

    // --- Solution --------------------------------------------------------

    fn open_solution(&mut self, path: &Path) {
        let solution = match Solution::open(path) {
            Ok(solution) => solution,
            Err(error) => return self.error = Some(error),
        };
        if !self.close_solution() {
            return;
        }
        let session = self.settings.session(&solution.path).cloned();
        self.configuration = session
            .as_ref()
            .map(|s| s.configuration.clone())
            .filter(|c| solution.configurations.contains(c))
            .unwrap_or_else(|| solution.configurations[0].clone());
        self.tree = Tree::for_solution(&solution, session.as_ref().map(|s| s.expanded.clone()));
        self.solution = Some(solution);
        if let Some(session) = session {
            // Files that vanished since the last session are skipped silently.
            self.tabs = session
                .files
                .iter()
                .filter_map(|f| Tab::open(f).ok())
                .collect();
            self.active = session.active.min(self.tabs.len().saturating_sub(1));
            self.focus_editor = true;
        }
        self.settings.reopen = true;
        self.preferences_open = false;
        self.remember_session();
        self.set_status(tr("status.ready"), theme::WEAK_TEXT);
    }

    /// Returns false if unsaved files prevent closing.
    fn close_solution(&mut self) -> bool {
        if !self.save_all() {
            self.error = Some(tr("file.some_not_saved").into());
            return false;
        }
        self.remember_session();
        self.build = None;
        self.solution = None;
        self.tabs.clear();
        self.active = 0;
        self.clear_build_results();
        self.bottom_open = false;
        self.search = Search::default();
        self.quick_open = None;
        true
    }

    fn remember_session(&mut self) {
        if let Some(solution) = &self.solution {
            let mut expanded: Vec<String> = self.tree.expanded.iter().cloned().collect();
            expanded.sort();
            self.settings.remember(Session {
                solution: solution.path.clone(),
                files: self.tabs.iter().map(|t| t.path.clone()).collect(),
                active: self.active,
                configuration: self.configuration.clone(),
                expanded,
            });
        }
        self.settings.save();
    }

    fn pick_solution(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .set_title(tr("dialog.open_solution"))
            .add_filter(
                tr("dialog.solution_files"),
                &["sln", "slnx", "slnf", "csproj", "vbproj", "fsproj"],
            );
        if let Some(solution) = &self.solution {
            dialog = dialog.set_directory(solution.dir());
        }
        if let Some(path) = dialog.pick_file() {
            self.open_solution(&path);
        }
    }

    // --- Files -----------------------------------------------------------

    fn open_file(&mut self, path: &Path, position: Option<(usize, usize)>) {
        let index = self.tabs.iter().position(|t| same_path(&t.path, path));
        let index = match index {
            Some(index) => index,
            None => match Tab::open(path) {
                Ok(tab) => {
                    self.tabs.push(tab);
                    self.tabs.len() - 1
                }
                Err(error) => return self.error = Some(error),
            },
        };
        self.active = index;
        self.focus_editor = true;
        self.preferences_open = false;
        if let Some((line, column)) = position {
            let tab = &mut self.tabs[index];
            let offset = tab.document.offset(line, column);
            tab.document.set_cursor(offset, false);
            tab.view.reveal_center();
        }
    }

    fn close_tab(&mut self, index: usize) {
        if !self.tabs[index].save() {
            // The notice above the text offers the possible ways out.
            self.active = index;
            return;
        }
        self.remove_tab(index);
    }

    fn remove_tab(&mut self, index: usize) {
        self.tabs.remove(index);
        if self.active > index || self.active == self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.focus_editor = true;
    }

    fn save_all(&mut self) -> bool {
        let mut saved = true;
        for tab in &mut self.tabs {
            saved &= tab.save();
        }
        saved
    }

    /// Picks up changes made by other programs.
    fn check_disk(&mut self) {
        self.tree.refresh();
        for tab in &mut self.tabs {
            tab.check_disk();
        }
        // Projects may have been added, e.g. by switching the branch. If the
        // file is unreadable right now, the previous state stays.
        if let Some(solution) = &mut self.solution
            && solution::modified(&solution.path) != solution.modified
            && let Ok(fresh) = Solution::open(&solution.path)
        {
            if !fresh.configurations.contains(&self.configuration) {
                self.configuration = fresh.configurations[0].clone();
            }
            *solution = fresh;
        }
    }

    fn create(&mut self, item: NewItem, dir: &Path, name: &str) -> Result<(), String> {
        let name = name.trim();
        check_name(name)?;
        let mut path = dir.join(name);
        if item == NewItem::Class
            && path
                .extension()
                .is_none_or(|e| !e.eq_ignore_ascii_case("cs"))
        {
            path.as_mut_os_string().push(".cs");
        }
        if path.exists() {
            return Err(trf!("error.already_exists", path = path.display()));
        }
        let project = self.solution.as_ref().and_then(|s| s.project_of(&path));
        let failed = |e: std::io::Error| format!("{}: {e}", path.display());
        match item {
            NewItem::Folder => std::fs::create_dir(&path).map_err(failed)?,
            NewItem::File => std::fs::write(&path, "").map_err(failed)?,
            NewItem::Class => {
                let class = path.file_stem().unwrap_or_default().to_string_lossy();
                let text = solution::class_template(project, dir, &class);
                std::fs::write(&path, text).map_err(failed)?;
            }
        }
        let registered = match project {
            Some(project) if item != NewItem::Folder => solution::add_file(project, &path),
            _ => Ok(()),
        };
        self.tree.refresh();
        self.tree.expand_folder(dir);
        if item != NewItem::Folder {
            self.open_file(&path, None);
        }
        // Project files that are open show the new entry.
        self.check_disk();
        registered
    }

    fn rename(&mut self, from: &Path, name: &str) -> Result<(), String> {
        let name = name.trim();
        check_name(name)?;
        let to = from.with_file_name(name);
        if to == from {
            return Ok(());
        }
        // Renaming that only changes upper/lower case finds the file itself.
        if to.exists() && !same_path(&to, from) {
            return Err(trf!("error.already_exists", path = to.display()));
        }
        let affected = |tab: &&mut Tab| tab.path.starts_with(from);
        if !self.tabs.iter_mut().filter(affected).all(|tab| tab.save()) {
            return Err(tr("dialog.rename_unsaved").into());
        }
        std::fs::rename(from, &to).map_err(|e| format!("{}: {e}", from.display()))?;
        for tab in self.tabs.iter_mut().filter(affected) {
            tab.path = match tab.path.strip_prefix(from) {
                Ok(rest) if rest.as_os_str().is_empty() => to.clone(),
                Ok(rest) => to.join(rest),
                Err(_) => continue,
            };
        }
        self.update_project(from, Some(&to))
    }

    fn delete(&mut self, path: &Path) -> Result<(), String> {
        trash::delete(path)
            .map_err(|e| trf!("error.cannot_delete", path = path.display(), error = e))?;
        while let Some(index) = self.tabs.iter().position(|t| t.path.starts_with(path)) {
            self.remove_tab(index);
        }
        self.update_project(path, None)
    }

    fn update_project(&mut self, from: &Path, to: Option<&Path>) -> Result<(), String> {
        let project = self.solution.as_ref().and_then(|s| s.project_of(from));
        let result = project.map_or(Ok(()), |p| solution::move_file(p, from, to));
        self.check_disk();
        result
    }

    // --- Updates ---------------------------------------------------------

    /// Called once on start.
    pub fn look_for_updates(&mut self, ctx: &Context) {
        if let Ok(exe) = std::env::current_exe() {
            update::remove_old(&exe);
        }
        if self.settings.check_updates {
            let repaint = ctx.clone();
            self.updater.check(false, move || repaint.request_repaint());
        }
    }

    fn check_updates(&mut self, ctx: &Context) {
        let text = tr("update.checking");
        self.set_status(text, theme::WEAK_TEXT);
        let repaint = ctx.clone();
        self.updater.check(true, move || repaint.request_repaint());
    }

    fn poll_update(&mut self, ctx: &Context) {
        match self.updater.poll() {
            Some(UpdateEvent::Available(version)) => {
                self.set_status(&trf!("update.available", version = version), theme::SUCCESS);
            }
            Some(UpdateEvent::UpToDate) => {
                let text = trf!("update.up_to_date", version = Version::current());
                self.set_status(&text, theme::SUCCESS);
            }
            Some(UpdateEvent::Failed(error)) => self.error = Some(error),
            Some(UpdateEvent::Installed(exe)) => self.restart(ctx, &exe),
            None => {}
        }
    }

    /// Starts the new version with the same solution and closes this window.
    fn restart(&mut self, ctx: &Context, exe: &Path) {
        if !self.save_all() {
            self.error = Some(tr("update.restart_blocked").into());
            return;
        }
        self.remember_session();
        let mut command = std::process::Command::new(exe);
        command.args(self.solution.as_ref().map(|s| &s.path));
        match command.spawn() {
            Ok(_) => ctx.send_viewport_cmd(ViewportCommand::Close),
            Err(e) => {
                self.error = Some(trf!("update.does_not_start", error = e));
            }
        }
    }

    fn update_bar(&mut self, ui: &mut Ui) {
        let Some(release) = &self.updater.available else {
            return;
        };
        let ctx = ui.ctx().clone();
        let page = release.page.clone();
        let text = trf!("update.offer", version = release.version);
        notice(ui, |ui| {
            if self.updater.installing {
                ui.label(tr("update.downloading"));
                return;
            }
            ui.label(RichText::new(text).color(theme::SUCCESS));
            // The restart would end a running build.
            let button = Button::new(tr("update.install"));
            if ui.add_enabled(self.build.is_none(), button).clicked() {
                self.updater.install(move || ctx.request_repaint());
            }
            if ui.button(tr("update.whats_new")).clicked() {
                update::open_page(&page);
            }
            if ui.button(tr("update.later")).clicked() {
                self.updater.available = None;
            }
        });
    }

    // --- Build -----------------------------------------------------------

    fn clear_build_results(&mut self) {
        self.output.clear();
        self.diagnostics.clear();
        self.seen_diagnostics.clear();
        self.current_diagnostic = None;
    }

    fn start_build(&mut self, ctx: &Context, target: Option<PathBuf>, rebuild: bool) {
        if self.build.is_some() {
            return;
        }
        if !self.save_all() {
            self.error = Some(tr("build.unsaved_files").into());
            return;
        }
        let Some(solution) = &self.solution else {
            return;
        };
        let target = target.unwrap_or_else(|| solution.path.clone());
        let repaint = ctx.clone();
        let build = Build::start(
            &self.build_cache,
            solution,
            &target,
            &self.configuration,
            rebuild,
            match self.settings.language {
                Choice::Automatic => None,
                Choice::Fixed(language) => Some(language),
            },
            move || repaint.request_repaint(),
        );
        self.clear_build_results();
        self.bottom_open |= self.settings.show_output;
        self.bottom_tab = BottomTab::Output;
        self.build = Some(build);
        self.set_status(tr("build.running"), theme::WARNING);
    }

    fn poll_build(&mut self) {
        let Some(build) = &self.build else {
            return;
        };
        let cancelled = build.is_cancelled();
        let mut finished = None;
        for event in build.events.try_iter() {
            match event {
                BuildEvent::Line(line) => {
                    if let Some(diagnostic) = parse_diagnostic(&line) {
                        // Tools repeat messages in the summary and per framework.
                        let key = (
                            diagnostic.file.clone(),
                            diagnostic.line,
                            diagnostic.column,
                            diagnostic.code.clone(),
                            diagnostic.message.clone(),
                        );
                        if self.seen_diagnostics.insert(key) {
                            self.diagnostics.push(diagnostic);
                        }
                    }
                    if self.output.len() < MAX_OUTPUT_LINES {
                        self.output.push(line);
                    }
                }
                BuildEvent::NotStarted(error) => {
                    self.output.push(error.clone());
                    self.error = Some(error);
                }
                BuildEvent::Finished {
                    success,
                    up_to_date,
                    duration,
                } => finished = Some((success, up_to_date, duration)),
            }
        }
        let Some((success, up_to_date, duration)) = finished else {
            return;
        };
        self.build = None;
        self.diagnostics
            .sort_by_key(|d| d.severity == Severity::Warning);
        let (errors, warnings) = self.count_diagnostics();
        let seconds = duration.as_secs_f32();
        let (text, color) = if cancelled {
            (tr("build.cancelled").to_owned(), theme::WARNING)
        } else if up_to_date {
            let text = trf!("build.up_to_date", seconds = format!("{seconds:.1}"));
            (text, theme::SUCCESS)
        } else if success {
            let text = trf!(
                "build.succeeded",
                seconds = format!("{seconds:.1}"),
                warnings = warnings
            );
            (text, theme::SUCCESS)
        } else {
            let text = trf!(
                "build.failed",
                seconds = format!("{seconds:.1}"),
                errors = errors
            );
            (text, theme::ERROR)
        };
        self.output.push(text.clone());
        self.set_status(&text, color);
        if errors > 0 {
            self.bottom_open = true;
            self.bottom_tab = BottomTab::Errors;
        }
        // Builds may generate or format files.
        self.check_disk();
    }

    fn count_diagnostics(&self) -> (usize, usize) {
        let is_error = |d: &&Diagnostic| d.severity == Severity::Error;
        let errors = self.diagnostics.iter().filter(is_error).count();
        (errors, self.diagnostics.len() - errors)
    }

    fn show_diagnostic(&mut self, index: usize) {
        self.current_diagnostic = Some(index);
        let diagnostic = &self.diagnostics[index];
        if let Some(file) = diagnostic.file.clone() {
            let position = (diagnostic.line.max(1) - 1, diagnostic.column.max(1) - 1);
            self.open_file(&file, Some(position));
        }
    }

    fn step_diagnostic(&mut self, forward: bool) {
        let count = self.diagnostics.len();
        if count > 0 {
            let next = match self.current_diagnostic {
                None => 0,
                Some(current) if forward => (current + 1) % count,
                Some(current) => (current + count - 1) % count,
            };
            self.bottom_open = true;
            self.bottom_tab = BottomTab::Errors;
            self.show_diagnostic(next);
        }
    }

    fn set_status(&mut self, text: &str, color: egui::Color32) {
        self.status = text.to_owned();
        self.status_color = color;
    }

    // --- Settings --------------------------------------------------------

    fn close_preferences(&mut self) {
        self.preferences_open = false;
        self.focus_editor = true;
    }

    fn show_preferences(&mut self, ui: &mut Ui) {
        let before = self.settings.clone();
        let checking = self.updater.is_busy();
        match preferences::show(ui, &mut self.settings, checking) {
            Some(preferences::Request::Close) => self.close_preferences(),
            Some(preferences::Request::CheckUpdates) => self.check_updates(ui.ctx()),
            Some(preferences::Request::Licenses) => {
                self.licenses = Some(crate::licenses::lines());
            }
            None => {}
        }
        if self.settings == before {
            return;
        }
        self.settings.save();
        if self.settings.language != before.language {
            i18n::set_language(self.settings.language.language());
            // The last message is still in the old language.
            if self.build.is_some() {
                self.set_status(tr("build.running"), theme::WARNING);
            } else {
                self.set_status(tr("status.ready"), theme::WEAK_TEXT);
            }
            ui.ctx().request_repaint();
        }
    }

    // --- Search ----------------------------------------------------------

    fn open_search(&mut self, replace: bool) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let selected = tab.document.selected_text();
        if !selected.is_empty() && !selected.contains(['\n', '\r']) {
            self.search.query = selected;
        }
        self.search.open = true;
        self.search.replace_open = replace;
        self.search.focus = true;
    }

    fn update_matches(&mut self) {
        let search = &mut self.search;
        let Some(tab) = self.tabs.get(self.active).filter(|_| search.open) else {
            search.matches.clear();
            search.key = None;
            return;
        };
        let key = (
            tab.path.clone(),
            tab.document.version(),
            search.query.clone(),
            search.match_case,
        );
        if search.key.as_ref() != Some(&key) {
            search.matches = tab.document.find_all(&search.query, search.match_case);
            search.key = Some(key);
        }
    }

    fn step_match(&mut self, forward: bool) {
        self.update_matches();
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let matches = &self.search.matches;
        let selection = tab.document.selection();
        let next = if forward {
            let after = matches.iter().find(|m| m.start >= selection.end);
            after.or(matches.first())
        } else {
            let before = matches.iter().rev().find(|m| m.end <= selection.start);
            before.or(matches.last())
        };
        if let Some(found) = next {
            tab.document.select(found.clone());
            tab.view.reveal_center();
        }
    }

    fn replace_match(&mut self) {
        self.update_matches();
        if let Some(tab) = self.tabs.get_mut(self.active) {
            let selection = tab.document.selection();
            if self.search.matches.contains(&selection) {
                tab.document
                    .replace_ranges(&[selection], &self.search.replacement);
            }
        }
        self.step_match(true);
    }

    fn replace_all_matches(&mut self) {
        self.update_matches();
        if let Some(tab) = self.tabs.get_mut(self.active) {
            let count = self.search.matches.len();
            tab.document
                .replace_ranges(&self.search.matches, &self.search.replacement);
            self.set_status(&trf!("search.replaced", count = count), theme::WEAK_TEXT);
        }
    }

    // --- Quick open ------------------------------------------------------

    fn open_quick_open(&mut self, ctx: &Context) {
        let Some(solution) = &self.solution else {
            return;
        };
        let roots = solution
            .projects
            .iter()
            .map(|p| p.dir().to_owned())
            .collect();
        let (sender, receiver) = std::sync::mpsc::channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let _ = sender.send(tree::collect_files(roots));
            repaint.request_repaint();
        });
        self.quick_open = Some(QuickOpen {
            query: String::new(),
            selected: 0,
            files: Vec::new(),
            pending: Some(receiver),
        });
    }

    fn show_quick_open(&mut self, ctx: &Context) {
        let Some(quick) = &mut self.quick_open else {
            return;
        };
        if let Some(files) = quick.pending.as_ref().and_then(|p| p.try_recv().ok()) {
            quick.files = files;
            quick.pending = None;
        }
        let results = rank_files(&quick.files, &quick.query);
        let (up, down, enter, escape) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, Key::Enter),
                i.consume_key(egui::Modifiers::NONE, Key::Escape),
            )
        });
        if down {
            quick.selected += 1;
        }
        if up {
            quick.selected = quick.selected.saturating_sub(1);
        }
        quick.selected = quick.selected.min(results.len().saturating_sub(1));
        let mut chosen = enter
            .then(|| results.get(quick.selected).cloned())
            .flatten();
        let base = self
            .solution
            .as_ref()
            .map(|s| s.dir().to_owned())
            .unwrap_or_default();

        let window = egui::Window::new(tr("quick_open.title"))
            .title_bar(false)
            .resizable(false)
            .anchor(Align2::CENTER_TOP, vec2(0.0, 60.0))
            .fixed_size(vec2(620.0, 0.0))
            .show(ctx, |ui| {
                let edit = egui::TextEdit::singleline(&mut quick.query)
                    .hint_text(tr("quick_open.file_name"))
                    .desired_width(f32::INFINITY);
                let response = ui.add(edit);
                response.request_focus();
                if response.changed() {
                    quick.selected = 0;
                }
                for (index, path) in results.iter().enumerate() {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let folder = path.parent().unwrap_or(Path::new(""));
                    let folder = folder.strip_prefix(&base).unwrap_or(folder);
                    ui.horizontal(|ui| {
                        let label = ui.selectable_label(index == quick.selected, name.as_ref());
                        if label.clicked() {
                            chosen = Some(path.clone());
                        }
                        let folder = RichText::new(folder.display().to_string());
                        ui.add(egui::Label::new(folder.color(theme::WEAK_TEXT)).truncate());
                    });
                }
                if results.is_empty() {
                    let text = if quick.pending.is_some() {
                        tr("quick_open.reading")
                    } else {
                        tr("quick_open.no_matches")
                    };
                    ui.label(RichText::new(text).color(theme::WEAK_TEXT));
                }
            });
        let outside = window.is_some_and(|w| w.response.clicked_elsewhere());
        if let Some(path) = chosen {
            self.quick_open = None;
            self.open_file(&path, None);
        } else if escape || outside {
            self.quick_open = None;
            self.focus_editor = true;
        }
    }

    // --- Dialogs ---------------------------------------------------------

    fn open_dialog(&mut self, dialog: Dialog) {
        self.dialog = Some(dialog);
        self.dialog_fresh = true;
    }

    fn show_dialog(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let fresh = std::mem::take(&mut self.dialog_fresh);
        let mut result = DialogResult::Open;
        let modal = egui::Modal::new(Id::unique("dialog")).show(ctx, |ui| {
            ui.set_width(400.0);
            let accept = match &mut dialog {
                Dialog::New { item, dir, name } => {
                    let title = match item {
                        NewItem::Class => tr("dialog.new_class"),
                        NewItem::File => tr("dialog.new_file"),
                        NewItem::Folder => tr("dialog.new_folder"),
                    };
                    ui.heading(title);
                    ui.label(RichText::new(dir.display().to_string()).color(theme::WEAK_TEXT));
                    text_field(ui, name, fresh);
                    tr("dialog.create")
                }
                Dialog::Rename { path, name } => {
                    ui.heading(tr("dialog.rename"));
                    ui.label(RichText::new(path.display().to_string()).color(theme::WEAK_TEXT));
                    text_field(ui, name, fresh);
                    tr("dialog.rename")
                }
                Dialog::Delete(path) => {
                    ui.heading(tr("dialog.move_to_recycle_bin"));
                    ui.label(path.display().to_string());
                    tr("dialog.delete")
                }
                Dialog::GoTo(text) => {
                    ui.heading(tr("dialog.go_to_line"));
                    text_field(ui, text, fresh);
                    tr("dialog.go")
                }
                Dialog::CloseUnsaved => {
                    ui.heading(tr("dialog.unsaved_title"));
                    ui.label(tr("dialog.unsaved_files"));
                    for tab in self.tabs.iter().filter(|t| t.document.is_dirty()) {
                        ui.label(RichText::new(tab.path.display().to_string()).color(theme::ERROR));
                    }
                    tr("common.discard_changes")
                }
            };
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(accept).clicked() {
                    result = DialogResult::Accept;
                }
                if ui.button(tr("common.cancel")).clicked() {
                    result = DialogResult::Cancel;
                }
            });
            // Discarding work must be a deliberate click.
            let by_key = !matches!(dialog, Dialog::CloseUnsaved);
            if by_key && !fresh && ui.input(|i| i.key_pressed(Key::Enter)) {
                result = DialogResult::Accept;
            }
        });
        if modal.should_close() {
            result = DialogResult::Cancel;
        }
        match result {
            DialogResult::Open => self.dialog = Some(dialog),
            DialogResult::Cancel => self.focus_editor = true,
            DialogResult::Accept => {
                self.focus_editor = true;
                let outcome = match &dialog {
                    Dialog::New { item, dir, name } => self.create(*item, dir, name),
                    Dialog::Rename { path, name } => self.rename(path, name),
                    Dialog::Delete(path) => self.delete(path),
                    Dialog::GoTo(text) => {
                        if let (Ok(line), Some(tab)) =
                            (text.trim().parse::<usize>(), self.tabs.get_mut(self.active))
                        {
                            let offset = tab.document.offset(line.max(1) - 1, 0);
                            tab.document.set_cursor(offset, false);
                            tab.view.reveal_center();
                        }
                        Ok(())
                    }
                    Dialog::CloseUnsaved => {
                        self.closing = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                        Ok(())
                    }
                };
                if let Err(error) = outcome {
                    self.error = Some(error);
                }
            }
        }
    }

    fn show_licenses(&mut self, ctx: &Context) {
        let Some(lines) = &self.licenses else {
            return;
        };
        let mut close = false;
        let modal = egui::Modal::new(Id::unique("licenses")).show(ctx, |ui| {
            let size = ctx.content_rect().size();
            ui.set_width((size.x - 80.0).min(760.0));
            ui.heading(tr("common.licenses"));
            let height = ui.text_style_height(&egui::TextStyle::Monospace);
            // A fixed height, or the window would grow after it has opened.
            let list = size.y - 160.0;
            ScrollArea::both()
                .auto_shrink(false)
                .min_scrolled_height(list)
                .max_height(list)
                .show_rows(ui, height, lines.len(), |ui, rows| {
                    for line in &lines[rows] {
                        let text = RichText::new(*line).monospace();
                        ui.add(egui::Label::new(text).extend());
                    }
                });
            ui.add_space(8.0);
            close = ui.button(tr("common.close")).clicked();
        });
        if close || modal.should_close() {
            self.licenses = None;
        }
    }

    fn handle_action(&mut self, ctx: &Context, action: Action) {
        match action {
            Action::Open(path) => self.open_file(&path, None),
            Action::New(item, dir) => self.open_dialog(Dialog::New {
                item,
                dir,
                name: String::new(),
            }),
            Action::Rename(path) => {
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                self.open_dialog(Dialog::Rename { path, name });
            }
            Action::Delete(path) => self.open_dialog(Dialog::Delete(path)),
            Action::Build { target, rebuild } => self.start_build(ctx, Some(target), rebuild),
            Action::Reveal(path) => reveal(&path),
        }
    }

    // --- Keyboard --------------------------------------------------------

    fn shortcuts(&mut self, ctx: &Context) {
        if self.dialog.is_some() || self.quick_open.is_some() || self.licenses.is_some() {
            return;
        }
        let pressed = |ctrl: bool, shift: bool, key: Key| take_key(ctx, ctrl, shift, key);
        if pressed(true, true, Key::B) {
            self.start_build(ctx, None, false);
        }
        if pressed(true, false, Key::Pause)
            && let Some(build) = &self.build
        {
            build.cancel();
        }
        if pressed(true, true, Key::O) {
            self.pick_solution();
        }
        if pressed(true, false, Key::P) || pressed(true, false, Key::T) {
            self.open_quick_open(ctx);
        }
        if pressed(true, false, Key::S) {
            self.save_all();
        }
        if pressed(true, false, Key::Comma) {
            self.preferences_open = true;
        }
        if pressed(false, false, Key::F8) {
            self.step_diagnostic(true);
        }
        if pressed(false, true, Key::F8) {
            self.step_diagnostic(false);
        }
        if self.preferences_open {
            // Escape closes an open list first.
            let escape = !egui::Popup::is_any_open(ctx) && pressed(false, false, Key::Escape);
            if escape || pressed(true, false, Key::W) || pressed(true, false, Key::F4) {
                self.close_preferences();
            }
            return;
        }
        if self.tabs.is_empty() {
            return;
        }
        if pressed(true, false, Key::F) {
            self.open_search(false);
        }
        if pressed(true, false, Key::H) {
            self.open_search(true);
        }
        if pressed(false, false, Key::F3) {
            self.step_match(true);
        }
        if pressed(false, true, Key::F3) {
            self.step_match(false);
        }
        if self.search.open && pressed(false, false, Key::Escape) {
            self.search.open = false;
            self.focus_editor = true;
        }
        if pressed(true, false, Key::G) {
            self.open_dialog(Dialog::GoTo(String::new()));
        }
        let count = self.tabs.len();
        if pressed(true, false, Key::Tab) {
            self.active = (self.active + 1) % count;
            self.focus_editor = true;
        }
        if pressed(true, true, Key::Tab) {
            self.active = (self.active + count - 1) % count;
            self.focus_editor = true;
        }
        if pressed(true, false, Key::W) || pressed(true, false, Key::F4) {
            self.close_tab(self.active);
        }
    }

    // --- Panels ----------------------------------------------------------

    fn menu(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let has_solution = self.solution.is_some();
        let has_tab = !self.tabs.is_empty() && !self.preferences_open;
        let item = |ui: &mut Ui, enabled: bool, label: &str, keys: &str| {
            ui.add_enabled(enabled, Button::new(label).shortcut_text(shortcut(keys)))
                .clicked()
        };
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button(tr("menu.file"), |ui| {
                ui.set_min_width(240.0);
                if item(ui, true, tr("menu.open_solution"), "Ctrl+Shift+O") {
                    self.pick_solution();
                }
                if item(ui, has_solution, tr("menu.find_file"), "Ctrl+P") {
                    self.open_quick_open(&ctx);
                }
                if item(ui, has_tab, tr("menu.save_all"), "Ctrl+S") {
                    self.save_all();
                }
                if item(ui, has_tab, tr("common.close_tab"), "Ctrl+W") {
                    self.close_tab(self.active);
                }
                if item(ui, has_solution, tr("menu.close_solution"), "") && self.close_solution() {
                    self.settings.reopen = false;
                    self.settings.save();
                }
                ui.separator();
                let label = tr("menu.settings");
                if item(ui, true, label, "Ctrl+Comma") {
                    self.preferences_open = true;
                }
                ui.separator();
                if item(ui, true, tr("menu.exit"), "Alt+F4") {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            });
            ui.menu_button(tr("menu.edit"), |ui| {
                ui.set_min_width(240.0);
                if item(ui, has_tab, tr("menu.undo"), "Ctrl+Z") {
                    self.tabs[self.active].document.undo();
                }
                if item(ui, has_tab, tr("menu.redo"), "Ctrl+Y") {
                    self.tabs[self.active].document.redo();
                }
                ui.separator();
                if item(ui, has_tab, tr("menu.find"), "Ctrl+F") {
                    self.open_search(false);
                }
                if item(ui, has_tab, tr("menu.replace"), "Ctrl+H") {
                    self.open_search(true);
                }
                if item(ui, has_tab, tr("menu.go_to_line"), "Ctrl+G") {
                    self.open_dialog(Dialog::GoTo(String::new()));
                }
                ui.separator();
                let can_comment = has_tab && self.tabs[self.active].document.can_comment();
                if item(ui, can_comment, tr("menu.comment"), "Ctrl+K, Ctrl+C") {
                    self.tabs[self.active].document.toggle_comment(Some(true));
                }
                if item(ui, can_comment, tr("menu.uncomment"), "Ctrl+K, Ctrl+U") {
                    self.tabs[self.active].document.toggle_comment(Some(false));
                }
            });
            ui.menu_button(tr("menu.build"), |ui| {
                ui.set_min_width(240.0);
                let idle = has_solution && self.build.is_none();
                if item(ui, idle, tr("menu.build_solution"), "Ctrl+Shift+B") {
                    self.start_build(&ctx, None, false);
                }
                if item(ui, idle, tr("menu.rebuild_solution"), "") {
                    self.start_build(&ctx, None, true);
                }
                if item(
                    ui,
                    self.build.is_some(),
                    tr("menu.cancel_build"),
                    "Ctrl+Break",
                ) && let Some(build) = &self.build
                {
                    build.cancel();
                }
                ui.separator();
                if item(
                    ui,
                    !self.diagnostics.is_empty(),
                    tr("menu.next_error"),
                    "F8",
                ) {
                    self.step_diagnostic(true);
                }
            });

            ui.menu_button(tr("menu.help"), |ui| {
                ui.set_min_width(240.0);
                let label = tr("menu.check_for_updates");
                if item(ui, !self.updater.is_busy(), label, "") {
                    self.check_updates(&ctx);
                }
                ui.separator();
                if item(ui, true, tr("common.licenses"), "") {
                    self.licenses = Some(crate::licenses::lines());
                }
                ui.label(RichText::new(format!("Version {}", Version::current())).weak());
            });

            if let Some(solution) = &self.solution {
                ui.separator();
                egui::ComboBox::from_id_salt("configuration")
                    .selected_text(&self.configuration)
                    .show_ui(ui, |ui| {
                        for configuration in &solution.configurations {
                            ui.selectable_value(
                                &mut self.configuration,
                                configuration.clone(),
                                configuration,
                            );
                        }
                    });
                if let Some(build) = &self.build {
                    if ui
                        .button(RichText::new(tr("common.cancel")).color(theme::ERROR))
                        .clicked()
                    {
                        build.cancel();
                    }
                    let seconds = build.started.elapsed().as_secs();
                    ui.label(RichText::new(format!("{seconds} s")).color(theme::WEAK_TEXT));
                    ctx.request_repaint_after(Duration::from_secs(1));
                } else if ui
                    .button(RichText::new(tr("menu.build")).color(theme::SUCCESS))
                    .on_hover_text(shortcut("Ctrl+Shift+B"))
                    .clicked()
                {
                    self.start_build(&ctx, None, false);
                }
            }
        });
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(&self.status).color(self.status_color));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let toggle = if self.bottom_open {
                    tr("output.hide")
                } else {
                    tr("output.show")
                };
                if ui.small_button(toggle).clicked() {
                    self.bottom_open = !self.bottom_open;
                }
                let Some(tab) = self.tabs.get(self.active) else {
                    return;
                };
                let document = &tab.document;
                let (line, column) = document.position(document.cursor());
                let state = if document.is_dirty() {
                    tr("status.not_saved")
                } else {
                    tr("status.saved")
                };
                let parts = [
                    state.to_owned(),
                    document.language.label().to_owned(),
                    document.encoding.label().to_owned(),
                    document.eol_label().to_owned(),
                    document.indent_label(),
                    trf!("status.position", line = line + 1, column = column + 1),
                ];
                for part in parts {
                    ui.label(RichText::new(part).color(theme::WEAK_TEXT));
                    ui.add_space(8.0);
                }
            });
        });
    }

    fn bottom_panel(&mut self, ui: &mut Ui) {
        let (errors, warnings) = self.count_diagnostics();
        ui.horizontal(|ui| {
            let title = trf!("output.error_list", errors = errors, warnings = warnings);
            ui.selectable_value(&mut self.bottom_tab, BottomTab::Errors, title);
            ui.selectable_value(&mut self.bottom_tab, BottomTab::Output, tr("output.title"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button(tr("common.copy")).clicked() {
                    ui.ctx().copy_text(self.output.join("\r\n"));
                }
            });
        });
        ui.separator();
        ui.spacing_mut().item_spacing.y = 0.0;
        let area = ScrollArea::vertical().auto_shrink(false);
        if self.bottom_tab == BottomTab::Output {
            area.id_salt("output").stick_to_bottom(true).show_rows(
                ui,
                18.0,
                self.output.len(),
                |ui, range| {
                    for line in &self.output[range] {
                        let (rect, _) = ui
                            .allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
                        ui.painter_at(rect).text(
                            rect.left_center(),
                            Align2::LEFT_CENTER,
                            line,
                            egui::FontId::monospace(12.5),
                            theme::TEXT,
                        );
                    }
                },
            );
            return;
        }
        let mut clicked = None;
        area.id_salt("errors")
            .show_rows(ui, 20.0, self.diagnostics.len(), |ui, range| {
                for index in range {
                    let diagnostic = &self.diagnostics[index];
                    let size = vec2(ui.available_width(), 20.0);
                    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                    let painter = ui.painter_at(rect);
                    if self.current_diagnostic == Some(index) {
                        painter.rect_filled(rect, 2.0, theme::SELECTION);
                    } else if response.hovered() {
                        painter.rect_filled(rect, 2.0, theme::CURRENT_LINE);
                    }
                    let place = match &diagnostic.file {
                        Some(file) => {
                            let name = file.file_name().unwrap_or_default().to_string_lossy();
                            format!("{name}:{}  [{}]", diagnostic.line, diagnostic.project)
                        }
                        None => format!("[{}]", diagnostic.project),
                    };
                    let font = egui::FontId::proportional(13.0);
                    let place = painter.text(
                        rect.right_center() - vec2(8.0, 0.0),
                        Align2::RIGHT_CENTER,
                        place,
                        font.clone(),
                        theme::WEAK_TEXT,
                    );
                    let left = rect.left_center() + vec2(12.0, 0.0);
                    let color = editor::severity_color(diagnostic.severity);
                    painter.circle_filled(left, 4.0, color);
                    let mut text_rect = rect;
                    text_rect.set_right(place.left() - 12.0);
                    ui.painter_at(text_rect).text(
                        left + vec2(12.0, 0.0),
                        Align2::LEFT_CENTER,
                        format!("{}  {}", diagnostic.code, diagnostic.message),
                        font,
                        theme::TEXT,
                    );
                    if response.on_hover_text(&diagnostic.message).clicked() {
                        clicked = Some(index);
                    }
                }
            });
        if let Some(index) = clicked {
            self.show_diagnostic(index);
        }
    }

    fn welcome(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(80.0);
            ui.label(RichText::new("FerroSharp").size(32.0).color(theme::ACCENT));
            ui.add_space(16.0);
            if ui.button(tr("start.open_solution")).clicked() {
                self.pick_solution();
            }
            ui.add_space(16.0);
            let recent: Vec<PathBuf> = self
                .settings
                .sessions
                .iter()
                .map(|s| s.solution.clone())
                .collect();
            if !recent.is_empty() {
                ui.label(RichText::new(tr("start.recent")).color(theme::WEAK_TEXT));
            }
            // The margin keeps room for the buttons next to long paths.
            let margin = egui::Margin::symmetric(32, 0);
            Frame::new().inner_margin(margin).show(ui, |ui| {
                for path in recent {
                    let link = ui.link(path.display().to_string());
                    if link.clicked() {
                        self.open_solution(&path);
                    }
                    // Placed beside the first line of the path, in an area of its
                    // own, so that the path stays centered and the next one
                    // follows below it.
                    let line = ui.text_style_height(&egui::TextStyle::Body);
                    let corner = link.rect.right_top() + vec2(8.0, 0.0);
                    let area = egui::Rect::from_min_size(corner, vec2(18.0, line));
                    let mut beside = ui.new_child(egui::UiBuilder::new().max_rect(area));
                    beside.spacing_mut().interact_size.y = line;
                    let text = RichText::new("×").color(theme::WEAK_TEXT);
                    let button = beside.put(area, Button::new(text).frame(false));
                    if button.on_hover_text(tr("start.remove")).clicked() {
                        self.settings.forget(&path);
                        self.settings.save();
                    }
                }
            });
        });
    }

    fn tab_bar(&mut self, ui: &mut Ui) {
        let (mut activate, mut close) = (None, None);
        ScrollArea::horizontal().id_salt("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
                for (index, tab) in self.tabs.iter().enumerate() {
                    let mut title = RichText::new(tab.title());
                    if tab.problem.is_some() {
                        title = title.color(theme::ERROR);
                    }
                    let label = ui
                        .selectable_label(index == self.active, title)
                        .on_hover_text(tab.path.display().to_string());
                    if label.clicked() {
                        activate = Some(index);
                    }
                    let button =
                        Button::new(RichText::new("×").color(theme::WEAK_TEXT)).frame(false);
                    if ui.add(button).clicked() || label.middle_clicked() {
                        close = Some(index);
                    }
                    ui.add_space(4.0);
                }
            });
        });
        if let Some(index) = activate {
            self.active = index;
            self.focus_editor = true;
        }
        if let Some(index) = close {
            self.close_tab(index);
        }
    }

    /// Explains why the active file is not being saved and offers ways out.
    fn problem_bar(&mut self, ui: &mut Ui) {
        let tab = &mut self.tabs[self.active];
        let Some(problem) = tab.problem.clone() else {
            return;
        };
        let (text, overwrite, discard) = match &problem {
            Problem::Conflict => (
                tr("file.changed_outside").to_owned(),
                tr("file.save_mine"),
                tr("file.load_from_disk"),
            ),
            Problem::Deleted => (
                tr("file.deleted").to_owned(),
                tr("file.create_again"),
                tr("common.close_tab"),
            ),
            Problem::WriteFailed(error) => (
                trf!("file.saving_failed", error = error),
                tr("file.try_again"),
                tr("common.discard_changes"),
            ),
        };
        let mut remove = false;
        notice(ui, |ui| {
            ui.label(RichText::new(text).color(theme::WARNING));
            if ui.button(overwrite).clicked() {
                if matches!(problem, Problem::WriteFailed(_)) {
                    tab.save();
                } else {
                    tab.overwrite();
                }
            }
            if ui.button(discard).clicked() {
                if problem == Problem::Deleted {
                    remove = true;
                } else if let Err(error) = tab.reload() {
                    self.error = Some(error);
                }
            }
        });
        if remove {
            self.remove_tab(self.active);
        }
    }

    fn search_bar(&mut self, ui: &mut Ui) {
        let mut step = None;
        let (mut replace, mut replace_all, mut close) = (false, false, false);
        notice(ui, |ui| {
            let search = &mut self.search;
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    let edit = egui::TextEdit::singleline(&mut search.query)
                        .hint_text(tr("search.find"))
                        .desired_width(280.0);
                    let response = ui.add(edit);
                    if std::mem::take(&mut search.focus) {
                        response.request_focus();
                    }
                    if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        step = Some(!ui.input(|i| i.modifiers.shift));
                        response.request_focus();
                    }
                    if ui
                        .button(tr("search.previous"))
                        .on_hover_text(shortcut("Shift+F3"))
                        .clicked()
                    {
                        step = Some(false);
                    }
                    if ui.button(tr("search.next")).on_hover_text("F3").clicked() {
                        step = Some(true);
                    }
                    ui.checkbox(&mut search.match_case, tr("search.match_case"));
                    let count = trf!("search.matches", count = search.matches.len());
                    ui.label(RichText::new(count).color(theme::WEAK_TEXT));
                    close = ui.button("×").clicked();
                });
                if search.replace_open {
                    ui.horizontal(|ui| {
                        let edit = egui::TextEdit::singleline(&mut search.replacement)
                            .hint_text(tr("search.replace_with"))
                            .desired_width(280.0);
                        ui.add(edit);
                        replace = ui.button(tr("search.replace")).clicked();
                        replace_all = ui.button(tr("search.replace_all")).clicked();
                    });
                }
            });
        });
        if let Some(forward) = step {
            self.step_match(forward);
        }
        if replace {
            self.replace_match();
        }
        if replace_all {
            self.replace_all_matches();
        }
        if close {
            self.search.open = false;
            self.focus_editor = true;
        }
    }

    fn editor(&mut self, ui: &mut Ui) {
        self.update_matches();
        let tab = &mut self.tabs[self.active];
        let marks: Vec<Mark> = self
            .diagnostics
            .iter()
            .filter(|d| d.line > 0 && d.file.as_ref().is_some_and(|f| same_path(f, &tab.path)))
            .map(|d| Mark {
                line: d.line - 1,
                column: d.column.max(1) - 1,
                severity: d.severity,
                message: format!("{}: {}", d.code, d.message),
            })
            .collect();
        let id = Id::unique("editor").with(&tab.path);
        if self.focus_editor {
            // egui takes the focus away from widgets when something else is
            // clicked, so the click that opened the file has to pass first.
            if ui.input(|i| i.pointer.any_down() || i.pointer.any_released()) {
                ui.ctx().request_repaint();
            } else {
                self.focus_editor = false;
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
        let lines_before = tab.document.line_count();
        let line_before = tab.document.position(tab.document.selection().start).0;
        let response = editor::show(
            ui,
            id,
            &mut tab.document,
            &mut tab.view,
            self.settings.font_size,
            &Decorations {
                matches: &self.search.matches,
                marks: &marks,
            },
        );
        let zoom = ui.input(|i| i.zoom_delta());
        if zoom != 1.0 && response.contains_pointer() {
            self.settings.font_size =
                (self.settings.font_size * zoom).clamp(*FONT_SIZES.start(), *FONT_SIZES.end());
        }
        response.context_menu(|ui| {
            let document = &mut tab.document;
            if ui.button(tr("menu.cut")).clicked() {
                ui.ctx().copy_text(document.cut());
            }
            if ui.button(tr("common.copy")).clicked() {
                ui.ctx().copy_text(document.copy());
            }
            if ui.button(tr("menu.paste")).clicked() {
                ui.memory_mut(|m| m.request_focus(id));
                ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
            }
            if ui.button(tr("menu.select_all")).clicked() {
                document.select_all();
            }
        });

        // Keep messages on their line while lines are added or removed above.
        let lines = tab.document.line_count();
        if lines != lines_before {
            let line_after = tab.document.position(tab.document.selection().start).0;
            let edited = line_before.min(line_after) + 1;
            for diagnostic in &mut self.diagnostics {
                let here = diagnostic
                    .file
                    .as_ref()
                    .is_some_and(|f| same_path(f, &tab.path));
                if here && diagnostic.line > edited {
                    let shifted = (diagnostic.line + lines).saturating_sub(lines_before);
                    diagnostic.line = shifted.max(edited);
                }
            }
        }
    }

    fn central(&mut self, ui: &mut Ui) {
        if let Some(error) = &self.error {
            let mut close = false;
            notice(ui, |ui| {
                close = ui.button("×").clicked();
                ui.add(egui::Label::new(RichText::new(error).color(theme::ERROR)).wrap());
            });
            if close {
                self.error = None;
            }
        }
        if self.preferences_open {
            return self.show_preferences(ui);
        }
        if self.solution.is_none() {
            return self.welcome(ui);
        }
        if !self.tabs.is_empty() {
            self.tab_bar(ui);
        }
        if !self.tabs.is_empty() {
            self.problem_bar(ui);
        }
        if self.tabs.is_empty() {
            ui.centered_and_justified(|ui| {
                let hint = tr("start.open_file_hint");
                ui.label(RichText::new(hint).color(theme::WEAK_TEXT));
            });
            return;
        }
        if self.search.open {
            self.search_bar(ui);
        }
        self.editor(ui);
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.poll_build();
        self.poll_update(ctx);

        let focused = ctx.input(|i| i.focused);
        if focused != self.was_focused {
            self.was_focused = focused;
            if focused {
                self.check_disk();
            } else {
                self.save_all();
            }
        }
        let (now, delay) = (Instant::now(), self.settings.autosave_delay());
        let next = self
            .tabs
            .iter_mut()
            .filter_map(|tab| tab.autosave(now, delay))
            .min();
        if let Some(next) = next {
            ctx.request_repaint_after(next);
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.closing && !self.save_all() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.open_dialog(Dialog::CloseUnsaved);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.zoom_factor() != self.settings.zoom {
            ctx.set_zoom_factor(self.settings.zoom);
        }
        self.shortcuts(&ctx);

        let title = match &self.solution {
            Some(solution) => format!("{} – FerroSharp", solution.name()),
            None => "FerroSharp".to_owned(),
        };
        if ctx.input(|i| i.viewport().title.as_ref() != Some(&title)) {
            ctx.send_viewport_cmd(ViewportCommand::Title(title));
        }

        Panel::top("menu").show(ui, |ui| self.menu(ui));
        if self.updater.available.is_some() {
            Panel::top("update").show(ui, |ui| self.update_bar(ui));
        }
        Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        if self.solution.is_some() && self.bottom_open {
            Panel::bottom("bottom")
                .resizable(true)
                .default_size(200.0)
                .min_size(80.0)
                .show(ui, |ui| self.bottom_panel(ui));
        }
        if self.solution.is_some() && !self.preferences_open {
            let active = self.tabs.get(self.active).map(|t| t.path.clone());
            let action = Panel::left("tree")
                .resizable(true)
                .default_size(270.0)
                .min_size(120.0)
                .show(ui, |ui| {
                    let solution = self.solution.as_ref()?;
                    self.tree.show(ui, solution, active.as_deref())
                })
                .inner;
            if let Some(action) = action {
                self.handle_action(&ctx, action);
            }
        }
        CentralPanel::default()
            .frame(Frame::new().fill(theme::EDITOR_BACKGROUND))
            .show(ui, |ui| self.central(ui));

        self.show_quick_open(&ctx);
        self.show_dialog(&ctx);
        self.show_licenses(&ctx);

        // Edits made in this frame start the autosave timer.
        if self
            .tabs
            .iter()
            .any(|t| t.document.is_dirty() && t.problem.is_none())
        {
            ctx.request_repaint_after(self.settings.autosave_delay());
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.remember_session();
    }
}

fn notice(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(theme::PANEL_BACKGROUND)
        .inner_margin(6.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(content);
        });
}

fn text_field(ui: &mut Ui, text: &mut String, focus: bool) {
    let response = ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY));
    if focus {
        response.request_focus();
    }
}

/// Consumes a key press with exactly these modifiers. AltGr characters arrive
/// without Ctrl and Alt, so they never trigger shortcuts.
fn take_key(ctx: &Context, ctrl: bool, shift: bool, key: Key) -> bool {
    ctx.input_mut(|input| {
        let before = input.events.len();
        input.events.retain(|event| {
            !matches!(event, egui::Event::Key { key: k, pressed: true, modifiers: m, .. }
                if *k == key && m.ctrl == ctrl && m.shift == shift && !m.alt)
        });
        input.events.len() != before
    })
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b
        || (cfg!(windows)
            && a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase())
}

fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(tr("dialog.name_missing").into());
    }
    if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return Err(tr("dialog.name_invalid").into());
    }
    Ok(())
}

fn reveal(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let dir = path.parent().unwrap_or(path);
        let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
    }
}

/// Best matches for a quick open query, by file name first.
fn rank_files(files: &[PathBuf], query: &str) -> Vec<PathBuf> {
    let query = query.trim().replace('/', "\\").to_lowercase();
    let mut ranked: Vec<(u32, usize, &PathBuf)> = files
        .iter()
        .filter_map(|path| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            // Capitals only, so that "ocs" finds OrderControllerService.
            let capitals: String = name.chars().filter(|c| c.is_uppercase()).collect();
            let score = if lower.starts_with(&query) {
                0
            } else if capitals.to_lowercase().starts_with(&query) {
                1
            } else if lower.contains(&query) {
                2
            } else {
                let full = path.to_string_lossy().replace('/', "\\").to_lowercase();
                full.contains(&query).then_some(3)?
            };
            Some((score, name.len(), path))
        })
        .collect();
    ranked.sort();
    ranked
        .into_iter()
        .take(QUICK_OPEN_RESULTS)
        .map(|(.., path)| path.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_open_prefers_names() {
        let files: Vec<PathBuf> = ["order\\Misc.cs", "OrderControllerService.cs", "MyOrder.cs"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let names = |query: &str| -> Vec<String> {
            rank_files(&files, query)
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(names("order")[0], "OrderControllerService.cs");
        assert_eq!(names("ocs"), ["OrderControllerService.cs"]);
        assert_eq!(names("").len(), 3);
        assert!(names("xyz").is_empty());
    }

    #[test]
    fn names_are_checked() {
        assert!(check_name("Foo.cs").is_ok());
        for name in ["", "..", "a\\b", "a/b", "C:x"] {
            assert!(check_name(name).is_err(), "{name}");
        }
    }
}
