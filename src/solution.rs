//! Reading solutions and projects, and the few project file edits that classic
//! (non SDK style) projects need when files are added, renamed or removed.

use crate::encoding;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

const PROJECT_EXTENSIONS: &[&str] = &["csproj", "vbproj", "fsproj"];
const SOLUTION_EXTENSIONS: &[&str] = &["sln", "slnx", "slnf"];
/// Project type GUID that marks a solution folder in `.sln` files.
const SOLUTION_FOLDER: &str = "{2150E333-8FDC-42A3-9474-1A3956D46DE8}";

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub name: String,
    pub path: PathBuf,
    /// Solution folder such as `src/Tools`, empty at the top level.
    pub folder: String,
    /// Classic project format, which lists every file and needs MSBuild.
    pub legacy: bool,
    /// Listed in the solution, but the file does not exist.
    pub missing: bool,
    /// Projects the solution builds first without a reference in the project.
    pub build_after: Vec<PathBuf>,
    /// The path exactly as the solution spells it, with backslashes.
    pub listed: String,
    /// Configurations in which the solution leaves this project out, `*` for all.
    pub excluded: Vec<String>,
}

impl Project {
    fn new(name: String, path: PathBuf, folder: String) -> Self {
        let legacy = std::fs::read(&path)
            .ok()
            .and_then(|bytes| encoding::decode(&bytes).ok())
            .is_some_and(|(text, _)| is_legacy(&text));
        let missing = !path.is_file();
        Self {
            name,
            path,
            folder,
            legacy,
            missing,
            build_after: Vec::new(),
            listed: String::new(),
            excluded: Vec::new(),
        }
    }

    pub fn is_built_in(&self, configuration: &str) -> bool {
        !self
            .excluded
            .iter()
            .any(|e| e == "*" || e.eq_ignore_ascii_case(configuration))
    }

    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new(""))
    }
}

#[derive(Clone, Debug)]
pub struct Solution {
    /// The opened solution or project file, or a plain folder.
    pub path: PathBuf,
    /// The solution behind a filter, otherwise the same as `path`.
    pub base: PathBuf,
    pub projects: Vec<Project>,
    /// Loose files shown in solution folders: (folder, path).
    pub items: Vec<(String, PathBuf)>,
    pub configurations: Vec<String>,
    pub modified: Option<SystemTime>,
}

pub fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

pub fn is_openable(path: &Path) -> bool {
    has_extension(path, PROJECT_EXTENSIONS) || has_extension(path, SOLUTION_EXTENSIONS)
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Joins a path from a project file and resolves `..` without touching disk.
pub fn join(base: &Path, relative: &str) -> PathBuf {
    let relative = relative.replace('\\', std::path::MAIN_SEPARATOR_STR);
    let mut result = PathBuf::new();
    for component in base.join(relative).components() {
        match component {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            other => result.push(other),
        }
    }
    result
}

fn read_text(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path)
        .map_err(|e| format!("{} kann nicht gelesen werden: {e}", path.display()))?;
    Ok(encoding::decode(&bytes)?.0)
}

impl Solution {
    /// Opens a solution, a project, or a folder containing one of them.
    pub fn open(path: &Path) -> Result<Self, String> {
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        if path.is_dir() {
            return Self::open_folder(&path);
        }
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        let mut solution = Self {
            path: path.clone(),
            base: path.clone(),
            projects: Vec::new(),
            items: Vec::new(),
            configurations: Vec::new(),
            modified: modified(&path),
        };
        if has_extension(&path, PROJECT_EXTENSIONS) {
            read_text(&path)?;
            solution.projects = vec![Project::new(stem(&path), path, String::new())];
        } else if has_extension(&path, &["sln"]) {
            solution.read_sln(&read_text(&path)?, &dir);
        } else if has_extension(&path, &["slnx"]) {
            solution.read_slnx(&read_text(&path)?, &dir)?;
        } else if has_extension(&path, &["slnf"]) {
            solution.read_filter(&read_text(&path)?, &dir)?;
        } else {
            return Err(format!(
                "{} ist keine Solution und kein Projekt.",
                path.display()
            ));
        }
        solution
            .projects
            .sort_by_cached_key(|p| (p.folder.to_lowercase(), p.name.to_lowercase()));
        if solution.configurations.is_empty() {
            solution.configurations = vec!["Debug".into(), "Release".into()];
        }
        Ok(solution)
    }

    fn open_folder(dir: &Path) -> Result<Self, String> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| format!("{} kann nicht gelesen werden: {e}", dir.display()))?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| is_openable(path) && !has_extension(path, &["slnf"]))
            .collect();
        // Solutions first, then alphabetically.
        files.sort_by_key(|p| (has_extension(p, PROJECT_EXTENSIONS), p.clone()));
        match files.first() {
            Some(file) => Self::open(file),
            None => Err(format!(
                "In {} liegt keine Solution und kein Projekt.",
                dir.display()
            )),
        }
    }

    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new(""))
    }

    pub fn name(&self) -> String {
        stem(&self.path)
    }

    /// The project a file belongs to: the one with the deepest folder.
    pub fn project_of(&self, path: &Path) -> Option<&Project> {
        self.projects
            .iter()
            .filter(|p| path.starts_with(p.dir()))
            .max_by_key(|p| p.dir().components().count())
    }

    fn read_sln(&mut self, text: &str, dir: &Path) {
        struct Entry {
            guid: String,
            name: String,
            path: String,
            is_folder: bool,
            items: Vec<String>,
            build_after: Vec<String>,
        }
        let mut entries: Vec<Entry> = Vec::new();
        let mut parents: HashMap<String, String> = HashMap::new();
        // (project, configuration) and whether any platform of it is built.
        let mut built: HashMap<(String, String), bool> = HashMap::new();
        let mut section = "";
        for line in text.lines().map(str::trim) {
            if line.starts_with("Project(") {
                // Project("{type}") = "name", "path", "{guid}"
                let quoted: Vec<&str> = line.split('"').skip(1).step_by(2).collect();
                if let [kind, name, path, guid, ..] = quoted[..] {
                    entries.push(Entry {
                        guid: guid.to_uppercase(),
                        name: name.to_owned(),
                        path: path.to_owned(),
                        is_folder: kind.eq_ignore_ascii_case(SOLUTION_FOLDER),
                        items: Vec::new(),
                        build_after: Vec::new(),
                    });
                }
            } else if line.starts_with("GlobalSection(") || line.starts_with("ProjectSection(") {
                section = line.split(['(', ')']).nth(1).unwrap_or("");
            } else if line.starts_with("EndGlobalSection") || line.starts_with("EndProjectSection")
            {
                section = "";
            } else if let Some((key, value)) = line.split_once(" = ") {
                match section {
                    "NestedProjects" => {
                        parents.insert(key.to_uppercase(), value.to_uppercase());
                    }
                    "ProjectConfigurationPlatforms" => {
                        // {guid}.Debug|Any CPU.Build.0
                        if let Some((guid, rest)) = key.split_once('.')
                            && let Some((configuration, rest)) = rest.split_once('|')
                        {
                            let key = (guid.to_uppercase(), configuration.to_owned());
                            *built.entry(key).or_default() |= rest.ends_with(".Build.0");
                        }
                    }
                    "ProjectDependencies" => {
                        if let Some(entry) = entries.last_mut() {
                            entry.build_after.push(key.to_uppercase());
                        }
                    }
                    "SolutionItems" => {
                        if let Some(entry) = entries.last_mut() {
                            entry.items.push(value.to_owned());
                        }
                    }
                    "SolutionConfigurationPlatforms" => {
                        let name = key.split('|').next().unwrap_or(key).to_owned();
                        if !self.configurations.contains(&name) {
                            self.configurations.push(name);
                        }
                    }
                    _ => {}
                }
            }
        }
        let names: HashMap<&str, &str> = entries
            .iter()
            .map(|e| (e.guid.as_str(), e.name.as_str()))
            .collect();
        let folder_of = |guid: &str| {
            let mut parts = Vec::new();
            let mut current = guid;
            // The bound protects against cyclic nesting in broken files.
            while let Some(parent) = parents.get(current)
                && parts.len() < 32
            {
                parts.push(*names.get(parent.as_str()).unwrap_or(&"?"));
                current = parent;
            }
            parts.reverse();
            parts.join("/")
        };
        for entry in &entries {
            let folder = folder_of(&entry.guid);
            if entry.is_folder {
                let folder = [folder.as_str(), &entry.name].join("/");
                let folder = folder.trim_start_matches('/');
                for item in &entry.items {
                    self.items.push((folder.to_owned(), join(dir, item)));
                }
            } else {
                let path = join(dir, &entry.path);
                let mut project = Project::new(entry.name.clone(), path, folder);
                project.build_after = entries
                    .iter()
                    .filter(|other| entry.build_after.contains(&other.guid))
                    .map(|other| join(dir, &other.path))
                    .collect();
                project.listed = entry.path.clone();
                project.excluded = built
                    .iter()
                    .filter(|((guid, _), built)| *guid == entry.guid && !**built)
                    .map(|((_, configuration), _)| configuration.clone())
                    .collect();
                self.projects.push(project);
            }
        }
    }

    fn read_slnx(&mut self, text: &str, dir: &Path) -> Result<(), String> {
        let xml = roxmltree::Document::parse(text)
            .map_err(|e| format!("Die Solution ist kein gültiges XML: {e}"))?;
        for node in xml.descendants().filter(|n| n.is_element()) {
            let folder = node
                .ancestors()
                .skip(1)
                .find(|a| a.has_tag_name("Folder"))
                .and_then(|a| a.attribute("Name"))
                .unwrap_or("")
                .trim_matches('/')
                .to_owned();
            match node.tag_name().name() {
                "Project" => {
                    if let Some(path) = node.attribute("Path") {
                        let listed = path.replace('/', "\\");
                        let path = join(dir, path);
                        let mut project = Project::new(stem(&path), path, folder);
                        project.listed = listed;
                        project.excluded = node
                            .children()
                            .filter(|n| n.has_tag_name("Build"))
                            .filter(|n| n.attribute("Project") == Some("false"))
                            .filter_map(|n| {
                                let rule = n.attribute("Solution").unwrap_or("*|*");
                                Some(rule.strip_suffix("|*")?.to_owned())
                            })
                            .collect();
                        project.build_after = node
                            .children()
                            .filter(|n| n.has_tag_name("BuildDependency"))
                            .filter_map(|n| Some(join(dir, n.attribute("Project")?)))
                            .collect();
                        self.projects.push(project);
                    }
                }
                "File" => {
                    if let Some(path) = node.attribute("Path") {
                        self.items.push((folder, join(dir, path)));
                    }
                }
                "BuildType" => {
                    let in_solution = node
                        .parent()
                        .is_some_and(|p| p.has_tag_name("Configurations"));
                    if let (true, Some(name)) = (in_solution, node.attribute("Name")) {
                        self.configurations.push(name.to_owned());
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// `.slnf`: a subset of the projects of another solution.
    fn read_filter(&mut self, text: &str, dir: &Path) -> Result<(), String> {
        #[derive(serde::Deserialize)]
        struct Filter {
            solution: Inner,
        }
        #[derive(serde::Deserialize)]
        struct Inner {
            path: String,
            projects: Vec<String>,
        }
        let filter: Filter = serde_json::from_str(text)
            .map_err(|e| format!("Der Solution-Filter ist ungültig: {e}"))?;
        let path = join(dir, &filter.solution.path);
        if has_extension(&path, &["slnf"]) {
            return Err("Der Solution-Filter verweist auf einen weiteren Filter.".into());
        }
        let full = Self::open(&path)?;
        let wanted: Vec<PathBuf> = filter
            .solution
            .projects
            .iter()
            .map(|p| join(full.dir(), p))
            .collect();
        self.base = full.base;
        self.projects = full.projects;
        self.projects.retain(|p| wanted.contains(&p.path));
        self.items = full.items;
        self.configurations = full.configurations;
        Ok(())
    }
}

fn is_legacy(project: &str) -> bool {
    let Ok(xml) = roxmltree::Document::parse(project) else {
        return false;
    };
    let root = xml.root_element();
    let uses_sdk = root.has_attribute("Sdk")
        || root
            .children()
            .any(|n| n.tag_name().name() == "Sdk" || n.has_attribute("Sdk"));
    !uses_sdk
}

/// Whether the project may use C# 10, i.e. file scoped namespaces.
fn supports_file_scoped_namespace(project: &str) -> bool {
    let Ok(xml) = roxmltree::Document::parse(project) else {
        return false;
    };
    xml.descendants()
        .find(|n| matches!(n.tag_name().name(), "TargetFramework" | "TargetFrameworks"))
        .and_then(|n| n.text())
        .is_some_and(|text| {
            text.split(';').all(|framework| {
                framework
                    .trim()
                    .strip_prefix("net")
                    .and_then(|rest| rest.split_once('.'))
                    .and_then(|(major, _)| major.parse::<u32>().ok())
                    .is_some_and(|major| major >= 6)
            })
        })
}

/// Contents for a new `.cs` file in `dir`.
pub fn class_template(project: Option<&Project>, dir: &Path, class: &str) -> String {
    let Some(project) = project else {
        return format!("public class {class}\r\n{{\r\n}}\r\n");
    };
    let text = read_text(&project.path).unwrap_or_default();
    let root = roxmltree::Document::parse(&text)
        .ok()
        .and_then(|xml| {
            xml.descendants()
                .find(|n| n.tag_name().name() == "RootNamespace")
                .and_then(|n| n.text())
                .filter(|t| !t.contains('$'))
                .map(|t| t.trim().to_owned())
        })
        .unwrap_or_else(|| stem(&project.path));
    let mut namespace = root;
    if let Ok(relative) = dir.strip_prefix(project.dir()) {
        for part in relative.components() {
            namespace.push('.');
            namespace.push_str(&part.as_os_str().to_string_lossy());
        }
    }
    let namespace: String = namespace
        .split('.')
        .map(|part| {
            let part = part.replace(|c: char| !c.is_alphanumeric() && c != '_', "_");
            if part.starts_with(|c: char| c.is_ascii_digit()) {
                format!("_{part}")
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join(".");
    if !project.legacy && supports_file_scoped_namespace(&text) {
        format!("namespace {namespace};\r\n\r\npublic class {class}\r\n{{\r\n}}\r\n")
    } else {
        format!(
            "namespace {namespace}\r\n{{\r\n    public class {class}\r\n    {{\r\n    }}\r\n}}\r\n"
        )
    }
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
}

/// Edits a project file as text so that its formatting stays untouched.
fn edit_project(path: &Path, edit: impl FnOnce(&str) -> Option<String>) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let (text, encoding) = encoding::decode(&bytes)?;
    if let Some(changed) = edit(&text) {
        std::fs::write(path, encoding::encode(&changed, encoding).0)
            .map_err(|e| format!("{} kann nicht geschrieben werden: {e}", path.display()))?;
    }
    Ok(())
}

fn include_path(project: &Project, file: &Path) -> Option<String> {
    let relative = file.strip_prefix(project.dir()).ok()?;
    Some(relative.to_string_lossy().replace('/', "\\"))
}

/// Adds a new file to a classic project. SDK projects find files themselves.
pub fn add_file(project: &Project, file: &Path) -> Result<(), String> {
    match include_path(project, file) {
        Some(include) if project.legacy => {
            edit_project(&project.path, |text| add_item(text, &include))
        }
        _ => Ok(()),
    }
}

/// Follows a rename (`to` is set) or removal of a file or folder.
pub fn move_file(project: &Project, from: &Path, to: Option<&Path>) -> Result<(), String> {
    let Some(old) = include_path(project, from).filter(|_| project.legacy) else {
        return Ok(());
    };
    let new = to.and_then(|to| include_path(project, to));
    edit_project(&project.path, |text| move_items(text, &old, new.as_deref()))
}

fn add_item(text: &str, include: &str) -> Option<String> {
    let xml = roxmltree::Document::parse(text).ok()?;
    let kind = if include.to_lowercase().ends_with(".cs") {
        "Compile"
    } else {
        "None"
    };
    let items = || xml.descendants().filter(|n| n.has_attribute("Include"));
    let same = |n: &roxmltree::Node| {
        n.attribute("Include")
            .is_some_and(|i| i.eq_ignore_ascii_case(include))
    };
    if items().any(|n| same(&n)) {
        return None;
    }
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let element = format!("<{kind} Include=\"{}\" />", escape(include));
    let last = items().rfind(|n| n.tag_name().name() == kind);
    let (at, insertion) = if let Some(last) = last {
        let start = last.range().start;
        let line = text[..start].rfind('\n').map_or(0, |p| p + 1);
        let indent = &text[line..start];
        let indent = if indent.trim().is_empty() { indent } else { "" };
        (last.range().end, format!("{eol}{indent}{element}"))
    } else {
        let end = text.rfind("</Project>")?;
        (
            end,
            format!("  <ItemGroup>{eol}    {element}{eol}  </ItemGroup>{eol}"),
        )
    };
    Some([&text[..at], &insertion, &text[at..]].concat())
}

fn move_items(text: &str, old: &str, new: Option<&str>) -> Option<String> {
    let xml = roxmltree::Document::parse(text).ok()?;
    let mut result = text.to_owned();
    let mut changed = false;
    let nodes: Vec<_> = xml.descendants().filter(|n| n.is_element()).collect();
    // Back to front, so earlier byte ranges stay valid.
    for node in nodes.into_iter().rev() {
        let Some(attribute) = node.attribute_node("Include") else {
            continue;
        };
        let value = attribute.value();
        // The path itself, or anything below it if it is a folder.
        let rest = match value.get(..old.len()) {
            Some(head) if head.eq_ignore_ascii_case(old) => &value[old.len()..],
            _ => continue,
        };
        if !rest.is_empty() && !rest.starts_with('\\') {
            continue;
        }
        changed = true;
        if let Some(new) = new {
            let replacement = escape(&format!("{new}{rest}"));
            result.replace_range(attribute.range_value(), &replacement);
        } else {
            let mut range = node.range();
            let line = result[..range.start].rfind('\n').map_or(0, |p| p + 1);
            let tail = result[range.end..].find('\n').map(|p| range.end + p + 1);
            if let Some(tail) = tail
                && result[line..range.start].trim().is_empty()
                && result[range.end..tail].trim().is_empty()
            {
                range = line..tail;
            }
            result.replace_range(range, "");
        }
    }
    changed.then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> Solution {
        Solution {
            path: PathBuf::new(),
            base: PathBuf::new(),
            projects: vec![],
            items: vec![],
            configurations: vec![],
            modified: None,
        }
    }

    #[test]
    fn reads_sln() {
        let text = r#"
Microsoft Visual Studio Solution File, Format Version 12.00
Project("{2150E333-8FDC-42A3-9474-1A3956D46DE8}") = "src", "src", "{AAAAAAAA-0000-0000-0000-000000000001}"
EndProject
Project("{2150E333-8FDC-42A3-9474-1A3956D46DE8}") = "Items", "Items", "{AAAAAAAA-0000-0000-0000-000000000002}"
	ProjectSection(SolutionItems) = preProject
		.editorconfig = .editorconfig
	EndProjectSection
EndProject
Project("{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}") = "App", "src\App\App.csproj", "{BBBBBBBB-0000-0000-0000-000000000001}"
EndProject
Project("{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}") = "Lib", "..\Lib\Lib.csproj", "{bbbbbbbb-0000-0000-0000-000000000002}"
	ProjectSection(ProjectDependencies) = postProject
		{BBBBBBBB-0000-0000-0000-000000000001} = {BBBBBBBB-0000-0000-0000-000000000001}
	EndProjectSection
EndProject
Global
	GlobalSection(SolutionConfigurationPlatforms) = preSolution
		Debug|Any CPU = Debug|Any CPU
		Debug|x64 = Debug|x64
		Staging|Any CPU = Staging|Any CPU
	EndGlobalSection
	GlobalSection(ProjectConfigurationPlatforms) = postSolution
		{BBBBBBBB-0000-0000-0000-000000000001}.Debug|Any CPU.ActiveCfg = Debug|Any CPU
		{BBBBBBBB-0000-0000-0000-000000000001}.Debug|Any CPU.Build.0 = Debug|Any CPU
		{BBBBBBBB-0000-0000-0000-000000000001}.Debug|x64.ActiveCfg = Debug|Any CPU
		{BBBBBBBB-0000-0000-0000-000000000001}.Staging|Any CPU.ActiveCfg = Debug|Any CPU
	EndGlobalSection
	GlobalSection(NestedProjects) = preSolution
		{BBBBBBBB-0000-0000-0000-000000000001} = {AAAAAAAA-0000-0000-0000-000000000001}
	EndGlobalSection
EndGlobal
"#;
        let mut s = empty();
        let base: PathBuf = ["C:", "work", "main"].iter().collect();
        s.read_sln(text, &base);
        assert_eq!(s.configurations, ["Debug", "Staging"]);
        assert_eq!(s.items, [("Items".to_owned(), base.join(".editorconfig"))]);
        let app = &s.projects[0];
        assert_eq!((app.name.as_str(), app.folder.as_str()), ("App", "src"));
        assert_eq!(app.path, base.join("src").join("App").join("App.csproj"));
        let lib: PathBuf = ["C:", "work", "Lib", "Lib.csproj"].iter().collect();
        assert_eq!(s.projects[1].path, lib);
        assert_eq!(s.projects[1].listed, "..\\Lib\\Lib.csproj");
        assert!(app.is_built_in("Debug") && !app.is_built_in("Staging"));
        assert_eq!(s.projects[1].build_after, [s.projects[0].path.clone()]);
        assert_eq!(s.projects[1].folder, "");
    }

    #[test]
    fn reads_slnx() {
        let mut s = empty();
        let text = r#"<Solution>
  <Configurations><BuildType Name="Debug" /><BuildType Name="Live" /></Configurations>
  <Folder Name="/src/tools/"><Project Path="a/B.csproj" /><File Path="readme.md" /></Folder>
  <Project Path="C.csproj"><BuildType Project="Debug" /><BuildDependency Project="a/B.csproj" /><Build Solution="Live|*" Project="false" /></Project>
</Solution>"#;
        s.read_slnx(text, Path::new("base")).unwrap();
        assert_eq!(s.configurations, ["Debug", "Live"]);
        assert_eq!(s.projects[0].name, "B");
        assert_eq!(s.projects[0].folder, "src/tools");
        assert_eq!(s.projects[0].listed, "a\\B.csproj");
        assert!(s.projects[1].is_built_in("Debug") && !s.projects[1].is_built_in("Live"));
        assert_eq!(s.projects[1].folder, "");
        assert_eq!(s.projects[1].build_after, [s.projects[0].path.clone()]);
        assert_eq!(s.items.len(), 1);
        assert!(empty().read_slnx("<Solution>", Path::new("")).is_err());
    }

    #[test]
    fn recognises_legacy_projects() {
        assert!(!is_legacy(r#"<Project Sdk="Microsoft.NET.Sdk"></Project>"#));
        assert!(!is_legacy(
            r#"<Project><Import Project="Sdk.props" Sdk="X" /></Project>"#
        ));
        assert!(is_legacy(
            r#"<Project ToolsVersion="15.0" xmlns="http://schemas.microsoft.com/developer/msbuild/2003"><ItemGroup/></Project>"#
        ));
    }

    const LEGACY: &str = "<Project xmlns=\"x\">\r\n  <ItemGroup>\r\n    <Compile Include=\"A.cs\" />\r\n    <Compile Include=\"Sub\\B.cs\">\r\n      <DependentUpon>A.cs</DependentUpon>\r\n    </Compile>\r\n  </ItemGroup>\r\n  <!-- <Compile Include=\"A.cs\" /> -->\r\n</Project>\r\n";

    #[test]
    fn adds_items() {
        let added = add_item(LEGACY, "Sub\\C&D.cs").unwrap();
        let expected = LEGACY.replace(
            "    </Compile>",
            "    </Compile>\r\n    <Compile Include=\"Sub\\C&amp;D.cs\" />",
        );
        assert_eq!(added, expected);
        assert!(add_item(LEGACY, "a.cs").is_none());
        let added = add_item(LEGACY, "x.txt").unwrap();
        assert!(
            added.contains("  <ItemGroup>\r\n    <None Include=\"x.txt\" />\r\n  </ItemGroup>")
        );
        assert!(roxmltree::Document::parse(&added).is_ok());
    }

    #[test]
    fn moves_and_removes_items() {
        let renamed = move_items(LEGACY, "A.cs", Some("Neu.cs")).unwrap();
        let expected = LEGACY.replacen("Include=\"A.cs\"", "Include=\"Neu.cs\"", 1);
        assert_eq!(renamed, expected);
        let folder = move_items(LEGACY, "Sub", Some("Other")).unwrap();
        assert!(folder.contains("Include=\"Other\\B.cs\""));
        let removed = move_items(LEGACY, "sub\\b.cs", None).unwrap();
        assert!(!removed.contains("B.cs") && !removed.contains("DependentUpon"));
        assert!(removed.contains("    <Compile Include=\"A.cs\" />\r\n  </ItemGroup>"));
        assert!(move_items(LEGACY, "Su", None).is_none());
    }

    #[test]
    fn modern_namespace_only_when_supported() {
        let project = |tf: &str| {
            format!(
                "<Project Sdk=\"x\"><PropertyGroup><TargetFrameworks>{tf}</TargetFrameworks></PropertyGroup></Project>"
            )
        };
        assert!(supports_file_scoped_namespace(&project("net8.0")));
        assert!(supports_file_scoped_namespace(&project(
            "net8.0;net10.0-windows"
        )));
        assert!(!supports_file_scoped_namespace(&project("net48")));
        assert!(!supports_file_scoped_namespace(&project(
            "net8.0;netstandard2.0"
        )));
    }
}
