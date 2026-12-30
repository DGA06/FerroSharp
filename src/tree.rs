//! The solution explorer. Folders are read when they are expanded, so large
//! solutions cost nothing until someone looks into them.

use crate::i18n::{tr, trf};
use crate::solution::Solution;
use crate::theme;
use eframe::egui::{self, Align2, Color32, Key, ScrollArea, Sense, Ui, pos2, vec2};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

const HIDDEN: &[&str] = &[
    "bin",
    "obj",
    ".vs",
    ".git",
    ".idea",
    "node_modules",
    "TestResults",
];
const ROW_HEIGHT: f32 = 22.0;

pub fn is_hidden(name: &str) -> bool {
    HIDDEN.iter().any(|h| h.eq_ignore_ascii_case(name))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Solution,
    SolutionFolder,
    Project { missing: bool },
    Folder,
    File,
}

#[derive(Clone, Debug)]
struct Row {
    depth: usize,
    label: String,
    path: PathBuf,
    kind: Kind,
    /// Identifies the row in the set of expanded rows.
    key: String,
}

impl Row {
    fn expandable(&self) -> bool {
        !matches!(self.kind, Kind::File | Kind::Project { missing: true })
    }

    /// Folder that new files go to.
    fn dir(&self) -> Option<&Path> {
        match self.kind {
            Kind::Project { missing: false } | Kind::File => self.path.parent(),
            Kind::Folder => Some(&self.path),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewItem {
    Class,
    File,
    Folder,
}

#[derive(Debug)]
pub enum Action {
    Open(PathBuf),
    New(NewItem, PathBuf),
    Rename(PathBuf),
    Delete(PathBuf),
    Build { target: PathBuf, rebuild: bool },
    Reveal(PathBuf),
}

struct Entry {
    name: String,
    is_dir: bool,
}

#[derive(Default)]
pub struct Tree {
    pub expanded: HashSet<String>,
    folders: HashMap<PathBuf, Vec<Entry>>,
    selected: Option<String>,
}

impl Tree {
    pub fn for_solution(solution: &Solution, expanded: Option<Vec<String>>) -> Self {
        let mut tree = Self::default();
        match expanded {
            Some(expanded) => tree.expanded = expanded.into_iter().collect(),
            None => {
                tree.expanded.insert("solution".into());
                if let [project] = solution.projects.as_slice() {
                    tree.expanded.insert(project_key(&project.path));
                    for (index, _) in project.folder.match_indices('/') {
                        tree.expanded.insert(folder_key(&project.folder[..index]));
                    }
                    tree.expanded.insert(folder_key(&project.folder));
                }
            }
        }
        tree
    }

    /// Forgets cached folder listings, e.g. after files changed.
    pub fn refresh(&mut self) {
        self.folders.clear();
    }

    pub fn expand_folder(&mut self, dir: &Path) {
        self.expanded.insert(path_key(dir));
    }

    fn rows(&mut self, solution: &Solution) -> Vec<Row> {
        let mut rows = vec![Row {
            depth: 0,
            label: solution.name(),
            path: solution.path.clone(),
            kind: Kind::Solution,
            key: "solution".into(),
        }];
        if self.expanded.contains("solution") {
            self.solution_folder(solution, "", 1, &mut rows);
        }
        rows
    }

    fn solution_folder(
        &mut self,
        solution: &Solution,
        folder: &str,
        depth: usize,
        rows: &mut Vec<Row>,
    ) {
        let child = |path: &str| -> Option<String> {
            let rest = if folder.is_empty() {
                path
            } else {
                path.strip_prefix(folder)?.strip_prefix('/')?
            };
            let name = rest.split('/').next()?;
            (!name.is_empty()).then(|| name.to_owned())
        };
        let children: BTreeSet<String> = solution
            .projects
            .iter()
            .map(|p| p.folder.as_str())
            .chain(solution.items.iter().map(|(folder, _)| folder.as_str()))
            .filter_map(child)
            .collect();
        for name in children {
            let path = [folder, &name].join("/").trim_start_matches('/').to_owned();
            let key = folder_key(&path);
            let open = self.expanded.contains(&key);
            rows.push(Row {
                depth,
                label: name,
                path: PathBuf::new(),
                kind: Kind::SolutionFolder,
                key,
            });
            if open {
                self.solution_folder(solution, &path, depth + 1, rows);
            }
        }
        for project in solution.projects.iter().filter(|p| p.folder == folder) {
            let key = project_key(&project.path);
            let missing = project.missing;
            let open = !missing && self.expanded.contains(&key);
            rows.push(Row {
                depth,
                label: project.name.clone(),
                path: project.path.clone(),
                kind: Kind::Project { missing },
                key,
            });
            if open {
                self.folder(project.dir(), depth + 1, rows);
            }
        }
        for (_, path) in solution.items.iter().filter(|(f, _)| f == folder) {
            rows.push(file_row(path.clone(), depth));
        }
    }

    fn folder(&mut self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        if !self.folders.contains_key(dir) {
            self.folders.insert(dir.to_owned(), read_folder(dir));
        }
        let entries: Vec<(PathBuf, String, bool)> = self.folders[dir]
            .iter()
            .map(|e| (dir.join(&e.name), e.name.clone(), e.is_dir))
            .collect();
        for (path, label, is_dir) in entries {
            if !is_dir {
                rows.push(file_row(path, depth));
                continue;
            }
            let key = path_key(&path);
            let open = self.expanded.contains(&key);
            rows.push(Row {
                depth,
                label,
                path: path.clone(),
                kind: Kind::Folder,
                key,
            });
            if open {
                self.folder(&path, depth + 1, rows);
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        solution: &Solution,
        active: Option<&Path>,
    ) -> Option<Action> {
        let rows = self.rows(solution);
        let mut action = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            ROW_HEIGHT,
            rows.len(),
            |ui, range| {
                for row in &rows[range] {
                    self.show_row(ui, row, active, &mut action);
                }
            },
        );
        action
    }

    fn show_row(
        &mut self,
        ui: &mut Ui,
        row: &Row,
        active: Option<&Path>,
        action: &mut Option<Action>,
    ) {
        let size = vec2(ui.available_width(), ROW_HEIGHT);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let painter = ui.painter_at(rect);
        let selected = self.selected.as_ref() == Some(&row.key);
        if selected {
            painter.rect_filled(rect, 2.0, theme::SELECTION);
        } else if row.kind == Kind::File && active == Some(&row.path) {
            painter.rect_filled(rect, 2.0, Color32::from_rgb(55, 55, 61));
        } else if response.hovered() {
            painter.rect_filled(rect, 2.0, Color32::from_rgb(45, 45, 48));
        }

        let x = rect.left() + 8.0 + row.depth as f32 * 14.0;
        let y = rect.center().y;
        if row.expandable() {
            let open = self.expanded.contains(&row.key);
            let points = if open {
                vec![
                    pos2(x - 4.0, y - 2.5),
                    pos2(x + 4.0, y - 2.5),
                    pos2(x, y + 2.5),
                ]
            } else {
                vec![
                    pos2(x - 2.0, y - 4.0),
                    pos2(x + 3.0, y),
                    pos2(x - 2.0, y + 4.0),
                ]
            };
            painter.add(egui::Shape::convex_polygon(
                points,
                theme::WEAK_TEXT,
                egui::Stroke::NONE,
            ));
        }
        let (color, label) = match row.kind {
            Kind::Solution => (theme::ACCENT, row.label.clone()),
            Kind::SolutionFolder => (Color32::from_rgb(190, 165, 110), row.label.clone()),
            Kind::Project { missing: false } => {
                (Color32::from_rgb(150, 200, 130), row.label.clone())
            }
            Kind::Project { missing: true } => {
                (theme::ERROR, trf!("tree.missing", name = row.label))
            }
            Kind::Folder => (Color32::from_rgb(215, 190, 130), row.label.clone()),
            Kind::File => (theme::TEXT, row.label.clone()),
        };
        let font = egui::TextStyle::Body.resolve(ui.style());
        painter.text(pos2(x + 9.0, y), Align2::LEFT_CENTER, label, font, color);

        if response.clicked() || response.secondary_clicked() {
            self.selected = Some(row.key.clone());
            response.request_focus();
        }
        if response.clicked() && row.expandable() && !self.expanded.remove(&row.key) {
            self.expanded.insert(row.key.clone());
        }
        let enter = selected && response.has_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if row.kind == Kind::File && (response.double_clicked() || enter) {
            *action = Some(Action::Open(row.path.clone()));
        }
        response.context_menu(|ui| row_menu(ui, row, action));
    }
}

fn row_menu(ui: &mut Ui, row: &Row, action: &mut Option<Action>) {
    let mut item = |ui: &mut Ui, label: &str, result: Action| {
        if ui.button(label).clicked() {
            *action = Some(result);
        }
    };
    let path = || row.path.clone();
    if matches!(row.kind, Kind::Solution | Kind::Project { missing: false }) {
        item(
            ui,
            tr("menu.build"),
            Action::Build {
                target: path(),
                rebuild: false,
            },
        );
        item(
            ui,
            tr("tree.rebuild"),
            Action::Build {
                target: path(),
                rebuild: true,
            },
        );
        ui.separator();
        item(ui, tr("tree.edit_project_file"), Action::Open(path()));
    }
    if let Some(dir) = row.dir() {
        item(
            ui,
            tr("tree.new_class"),
            Action::New(NewItem::Class, dir.to_owned()),
        );
        item(
            ui,
            tr("tree.new_file"),
            Action::New(NewItem::File, dir.to_owned()),
        );
        item(
            ui,
            tr("tree.new_folder"),
            Action::New(NewItem::Folder, dir.to_owned()),
        );
        ui.separator();
    }
    if matches!(row.kind, Kind::File | Kind::Folder) {
        item(ui, tr("tree.rename"), Action::Rename(path()));
        item(ui, tr("tree.delete"), Action::Delete(path()));
        ui.separator();
    }
    if row.kind != Kind::SolutionFolder {
        item(ui, tr("tree.show_in_explorer"), Action::Reveal(path()));
    } else {
        ui.label(tr("tree.solution_folder"));
    }
}

fn file_row(path: PathBuf, depth: usize) -> Row {
    Row {
        depth,
        label: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        key: path_key(&path),
        path,
        kind: Kind::File,
    }
}

fn path_key(path: &Path) -> String {
    format!("path:{}", path.display())
}

fn project_key(path: &Path) -> String {
    format!("project:{}", path.display())
}

fn folder_key(folder: &str) -> String {
    format!("folder:{folder}")
}

fn read_folder(dir: &Path) -> Vec<Entry> {
    let mut entries: Vec<Entry> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| Entry {
            name: entry.file_name().to_string_lossy().into_owned(),
            is_dir: entry.path().is_dir(),
        })
        .filter(|entry| !(entry.is_dir && is_hidden(&entry.name)))
        .collect();
    entries.sort_by_cached_key(|e| (!e.is_dir, e.name.to_lowercase()));
    entries
}

/// All files below the given folders, for quick open.
pub fn collect_files(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = roots;
    while let Some(dir) = pending.pop() {
        if !seen.insert(dir.clone()) {
            continue;
        }
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            // Links are not followed, they may form cycles.
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    if !is_hidden(&entry.file_name().to_string_lossy()) {
                        pending.push(entry.path());
                    }
                }
                Ok(kind) if kind.is_file() => files.push(entry.path()),
                _ => {}
            }
        }
    }
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::solution::Project;

    #[test]
    fn nested_solution_folders() {
        let project = |name: &str, folder: &str| Project {
            name: name.into(),
            path: PathBuf::from(format!("{name}.csproj")),
            folder: folder.into(),
            legacy: false,
            missing: false,
            build_after: vec![],
            listed: String::new(),
            excluded: vec![],
        };
        let solution = Solution {
            path: "All.sln".into(),
            base: "All.sln".into(),
            projects: vec![
                project("A", ""),
                project("B", "src/tools"),
                project("C", "srcx"),
            ],
            items: vec![("src".into(), "readme.md".into())],
            configurations: vec![],
            modified: None,
        };
        let mut tree = Tree::for_solution(&solution, None);
        let labels = |tree: &mut Tree| -> Vec<(usize, String)> {
            tree.rows(&solution)
                .into_iter()
                .map(|r| (r.depth, r.label))
                .collect()
        };
        let row = |depth: usize, label: &str| (depth, label.to_owned());
        assert_eq!(
            labels(&mut tree),
            [row(0, "All"), row(1, "src"), row(1, "srcx"), row(1, "A")]
        );
        tree.expanded.insert(folder_key("src"));
        assert_eq!(
            labels(&mut tree)[1..5],
            [
                row(1, "src"),
                row(2, "tools"),
                row(2, "readme.md"),
                row(1, "srcx")
            ]
        );
    }
}
