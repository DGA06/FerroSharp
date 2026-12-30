//! Decides which projects a build has to look at, similar to the "up-to-date
//! check" of Visual Studio.
//!
//! MSBuild compiles only what changed, but it still evaluates every project of
//! a solution to find that out. Projects that provably did not change since
//! their last successful build are therefore left out. Whenever something is
//! not understood, the project is handed to MSBuild, which then decides.

use crate::encoding;
use crate::i18n::{tr, trf};
use crate::solution::{Project, Solution, join};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

type Stamp = Option<(SystemTime, u64)>;

/// Files next to or above a project that influence its build.
const SHARED_FILES: &[&str] = &[
    "Directory.Build.props",
    "Directory.Build.targets",
    "Directory.Build.rsp",
    "Directory.Packages.props",
    "global.json",
    "nuget.config",
    ".editorconfig",
    ".globalconfig",
];

/// Items whose `Include` is a name, not a file.
const NAME_ITEMS: &[&str] = &[
    "AssemblyAttribute",
    "AssemblyMetadata",
    "FrameworkReference",
    "GlobalPackageReference",
    "InternalsVisibleTo",
    "KnownFrameworkReference",
    "PackageDownload",
    "PackageReference",
    "PackageVersion",
    "ProjectCapability",
    "Service",
    "SupportedPlatform",
    "Using",
];

/// Properties that name what a build writes, not what it reads.
const OUTPUT_PROPERTIES: &[&str] = &[
    "BaseIntermediateOutputPath",
    "BaseOutputPath",
    "DocumentationFile",
    "IntermediateOutputPath",
    "OutDir",
    "OutputPath",
    "PackageOutputPath",
    "PostBuildEvent",
    "PublishDir",
];

/// Properties that point into the SDK, the package cache or build output.
const STABLE_PROPERTIES: &[&str] = &[
    "BaseIntermediateOutputPath",
    "IntermediateOutputPath",
    "LanguageTargets",
    "MSBuildBinPath",
    "MSBuildExtensionsPath",
    "MSBuildExtensionsPath32",
    "MSBuildExtensionsPath64",
    "MSBuildProjectExtensionsPath",
    "MSBuildSDKsPath",
    "MSBuildToolsPath",
    "NuGetPackageRoot",
    "OutDir",
    "OutputPath",
    "TargetDir",
    "VSToolsPath",
];

fn contains(list: &[&str], name: &str) -> bool {
    list.iter().any(|entry| entry.eq_ignore_ascii_case(name))
}

/// Windows paths differ in case between solution, projects and disk.
fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.into_owned()
    }
}

fn stamp(path: &Path) -> Stamp {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

fn hash(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// What is known about a project after a successful build.
#[derive(Clone, Debug)]
struct State {
    /// All inputs as they were when the build started.
    inputs: u64,
    /// Only those that decide about NuGet packages.
    packages: u64,
    outputs: Vec<(PathBuf, Stamp)>,
    /// Outputs of the referenced projects this one was built against.
    references: u64,
    assets: Stamp,
}

impl State {
    fn outputs_exist(&self) -> bool {
        // Without known outputs nothing proves that they are still there.
        !self.outputs.is_empty()
            && self
                .outputs
                .iter()
                .all(|(path, old)| old.is_some() && stamp(path) == *old)
    }
}

/// Project, configuration, and whether it was built through a solution, which
/// may choose a different platform and thereby a different output folder.
type StateKey = (String, String, bool);

/// Results of earlier builds in this session.
#[derive(Default)]
pub struct Cache {
    states: HashMap<StateKey, State>,
    /// Older versions of MSBuild cannot filter `.slnx` solutions.
    unfiltered: HashSet<PathBuf>,
}

struct Node {
    path: PathBuf,
    inputs: u64,
    packages: u64,
    references: Vec<String>,
    /// Why this project can never be skipped.
    unknown: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    Changed,
    Reference,
    Unknown,
}

pub struct Plan {
    nodes: BTreeMap<String, Node>,
    stale: BTreeMap<String, Reason>,
    configuration: String,
    in_solution: bool,
    base: PathBuf,
    /// Projects of the solution to build, `None` for all of them.
    filter: Option<Vec<String>>,
    pub restore: bool,
}

impl Plan {
    /// Compares the projects with their last build. With `rebuild` all of them
    /// count as changed.
    pub fn new(
        cache: &Cache,
        solution: &Solution,
        target: &Path,
        configuration: &str,
        rebuild: bool,
    ) -> Self {
        let in_solution = target == solution.path && !is_project(target);
        let roots: Vec<PathBuf> = if in_solution {
            let built = solution.projects.iter();
            let built = built.filter(|p| !p.missing && p.is_built_in(configuration));
            built.map(|p| p.path.clone()).collect()
        } else {
            vec![target.to_owned()]
        };
        let mut plan = Self {
            nodes: scan_projects(solution, roots, configuration, in_solution),
            stale: BTreeMap::new(),
            configuration: configuration.to_owned(),
            in_solution,
            base: solution.base.clone(),
            filter: None,
            restore: true,
        };
        let keys: Vec<String> = plan.nodes.keys().cloned().collect();
        if rebuild {
            plan.stale = keys.into_iter().map(|k| (k, Reason::Changed)).collect();
            return plan;
        }
        let mut checked = HashMap::new();
        for key in &keys {
            plan.check(cache, key, &mut checked);
        }
        plan.stale = checked
            .into_iter()
            .filter_map(|(key, reason)| Some((key, reason?)))
            .collect();
        plan.restore = plan.stale.keys().any(|key| {
            let node = &plan.nodes[key];
            cache.states.get(&plan.state_key(key)).is_none_or(|state| {
                state.packages != node.packages || state.assets != assets(&node.path)
            })
        });
        if in_solution
            && !cache.unfiltered.contains(&solution.base)
            && !has_solution_hooks(&solution.base)
        {
            plan.filter = plan.choose_projects(solution);
        }
        plan
    }

    fn state_key(&self, key: &str) -> StateKey {
        (key.to_owned(), self.configuration.clone(), self.in_solution)
    }

    fn check(
        &self,
        cache: &Cache,
        key: &str,
        checked: &mut HashMap<String, Option<Reason>>,
    ) -> Option<Reason> {
        if let Some(reason) = checked.get(key) {
            return *reason;
        }
        // Protects against reference cycles, which MSBuild reports itself.
        checked.insert(key.to_owned(), Some(Reason::Unknown));
        let node = &self.nodes[key];
        let reference_changed = node
            .references
            .iter()
            .any(|reference| self.check(cache, reference, checked).is_some());
        let state = cache.states.get(&self.state_key(key));
        let reason = match state {
            _ if node.unknown.is_some() => Some(Reason::Unknown),
            Some(state) if state.inputs == node.inputs && state.outputs_exist() => {
                let same = state.references == self.reference_outputs(cache, node);
                (reference_changed || !same).then_some(Reason::Reference)
            }
            _ => Some(Reason::Changed),
        };
        checked.insert(key.to_owned(), reason);
        reason
    }

    fn reference_outputs(&self, cache: &Cache, node: &Node) -> u64 {
        let outputs: Vec<_> = node
            .references
            .iter()
            .filter_map(|reference| cache.states.get(&self.state_key(reference)))
            .map(|state| &state.outputs)
            .collect();
        hash(outputs)
    }

    /// The changed projects and everything they use. MSBuild builds listed
    /// projects in parallel, so naming the dependencies as well is faster than
    /// letting it discover them one after the other.
    fn choose_projects(&self, solution: &Solution) -> Option<Vec<String>> {
        let mut wanted: HashSet<&String> = HashSet::new();
        let mut pending: Vec<&String> = self.stale.keys().collect();
        while let Some(key) = pending.pop() {
            if wanted.insert(key) {
                pending.extend(&self.nodes[key].references);
            }
        }
        let (chosen, others): (Vec<&Project>, Vec<&Project>) = solution
            .projects
            .iter()
            .filter(|p| !p.missing && p.is_built_in(&self.configuration))
            .partition(|p| wanted.contains(&path_key(&p.path)));
        let known = chosen.iter().all(|p| !p.listed.is_empty());
        (known && !others.is_empty()).then(|| chosen.iter().map(|p| p.listed.clone()).collect())
    }

    /// Content of a solution filter for the projects to build, or `None` if
    /// the target itself should be built.
    pub fn filter(&self) -> Option<String> {
        let projects = self.filter.as_ref()?;
        let filter = serde_json::json!({
            "solution": { "path": self.base, "projects": projects }
        });
        Some(filter.to_string())
    }

    pub fn total(&self) -> usize {
        self.nodes.len()
    }

    pub fn stale_count(&self) -> usize {
        self.stale.len()
    }

    /// Lines for the build output that explain what is built and why.
    pub fn describe(&self) -> Vec<String> {
        let (stale, total) = (self.stale_count(), self.total());
        if stale == total {
            return vec![trf!("build.all_projects", total = total)];
        }
        let mut lines = vec![trf!("build.some_projects", stale = stale, total = total)];
        for (key, reason) in &self.stale {
            let node = &self.nodes[key];
            let reason = match (reason, &node.unknown) {
                (Reason::Changed, _) => tr("reason.changed"),
                (Reason::Reference, _) => tr("reason.reference_changed"),
                (Reason::Unknown, Some(reason)) => reason,
                (Reason::Unknown, None) => tr("reason.unknown"),
            };
            lines.push(format!("  {}: {reason}", stem(&node.path)));
        }
        lines
    }

    /// Remembers the projects after a successful build. `outputs` are the
    /// `Name -> file` lines MSBuild printed.
    pub fn finish(&self, cache: &mut Cache, outputs: &[(String, PathBuf)]) {
        let built = || self.stale.keys().map(|key| (key, &self.nodes[key]));
        for (key, node) in built() {
            let name = stem(&node.path);
            let mut files: Vec<PathBuf> = outputs
                .iter()
                .filter(|(project, _)| project.eq_ignore_ascii_case(&name))
                .map(|(_, path)| path.clone())
                .collect();
            files.sort();
            files.dedup();
            let state = State {
                inputs: node.inputs,
                packages: node.packages,
                outputs: files
                    .into_iter()
                    .map(|p| {
                        let s = stamp(&p);
                        (p, s)
                    })
                    .collect(),
                references: 0,
                assets: assets(&node.path),
            };
            cache.states.insert(self.state_key(key), state);
        }
        // Needs the new outputs of all referenced projects.
        for (key, node) in built() {
            let references = self.reference_outputs(cache, node);
            if let Some(state) = cache.states.get_mut(&self.state_key(key)) {
                state.references = references;
            }
        }
    }
}

impl Cache {
    /// Forgets projects after a failure that is not about their code, such as
    /// a missing package, so that the next build starts from scratch.
    pub fn forget(&mut self, plan: &Plan) {
        for key in plan.stale.keys() {
            self.states.remove(&plan.state_key(key));
        }
        if plan.filter.is_some() && plan.base.extension().is_some_and(|e| e == "slnx") {
            self.unfiltered.insert(plan.base.clone());
        }
    }
}

/// Files that MSBuild looks up next to the solution it is started with. It
/// would not find them for a filter in another folder.
fn has_solution_hooks(solution: &Path) -> bool {
    let name = solution.file_name().unwrap_or_default().to_string_lossy();
    let exists = |file: &str| solution.with_file_name(file).is_file();
    exists(&format!("before.{name}.targets"))
        || exists(&format!("after.{name}.targets"))
        || solution.ancestors().skip(1).any(|dir| {
            [
                "Directory.Build.rsp",
                "Directory.Solution.props",
                "Directory.Solution.targets",
            ]
            .iter()
            .any(|file| dir.join(file).is_file())
        })
}

fn is_project(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.to_string_lossy().to_lowercase().ends_with("proj"))
}

fn stem(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default();
    stem.to_string_lossy().into_owned()
}

fn assets(project: &Path) -> Stamp {
    stamp(&project.with_file_name("obj").join("project.assets.json"))
}

/// Reads the given projects and everything they reference.
fn scan_projects(
    solution: &Solution,
    roots: Vec<PathBuf>,
    configuration: &str,
    in_solution: bool,
) -> BTreeMap<String, Node> {
    let context = Context {
        configuration,
        solution: in_solution.then_some(solution.base.as_path()),
    };
    let mut stamps = HashMap::new();
    let mut nodes = BTreeMap::new();
    let mut outside: Vec<(String, Vec<PathBuf>)> = Vec::new();
    let mut pending = roots;
    while let Some(path) = pending.pop() {
        let key = path_key(&path);
        if nodes.contains_key(&key) {
            continue;
        }
        let mut scan = Scan::new(&context, &path, &mut stamps);
        scan.run();
        let mut references = std::mem::take(&mut scan.references);
        let taken = std::mem::take(&mut scan.outside);
        if in_solution {
            // Build order that is set in the solution instead of the project.
            let project = solution.projects.iter().find(|p| p.path == path);
            references.extend(project.iter().flat_map(|p| p.build_after.clone()));
        }
        nodes.insert(
            key.clone(),
            Node {
                inputs: hash(&scan.files),
                packages: hash(
                    scan.files
                        .iter()
                        .filter(|(p, _)| affects_packages(p))
                        .collect::<Vec<_>>(),
                ),
                references: references.iter().map(|r| path_key(r)).collect(),
                unknown: scan.unknown.take(),
                path,
            },
        );
        outside.push((key, taken));
        pending.extend(references);
    }
    // Files taken from the folder of another project, such as a DLL in its
    // `bin`, are references as well.
    let dirs: Vec<(String, PathBuf)> = nodes
        .iter()
        .map(|(key, node)| {
            (
                key.clone(),
                PathBuf::from(path_key(&node.path)).with_file_name(""),
            )
        })
        .collect();
    for (key, paths) in outside {
        let paths: Vec<PathBuf> = paths.iter().map(|p| PathBuf::from(path_key(p))).collect();
        let node = nodes.get_mut(&key).expect("was just inserted");
        for (other, dir) in &dirs {
            if *other != key && paths.iter().any(|p| p.starts_with(dir)) {
                node.references.push(other.clone());
            }
        }
        node.references.sort();
        node.references.dedup();
    }
    nodes
}

fn affects_packages(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let config = [
        "packages.config",
        "nuget.config",
        "global.json",
        "packages.lock.json",
    ];
    let extensions = ["proj", ".props", ".targets", ".projitems"];
    // Restored by NuGet for classic projects.
    let restored = path
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case("packages"));
    restored || config.contains(&name.as_str()) || extensions.iter().any(|e| name.ends_with(e))
}

struct Context<'a> {
    configuration: &'a str,
    /// `None` when a project is built on its own.
    solution: Option<&'a Path>,
}

struct Scan<'a> {
    context: &'a Context<'a>,
    project: &'a Path,
    dir: &'a Path,
    /// Stamps of files outside of projects, shared by all projects.
    stamps: &'a mut HashMap<PathBuf, Stamp>,
    files: BTreeMap<PathBuf, Stamp>,
    outside: Vec<PathBuf>,
    references: Vec<PathBuf>,
    unknown: Option<String>,
    read: HashSet<PathBuf>,
}

/// Outcome of expanding `$(…)` in a path.
enum Expanded {
    Path(String),
    /// Belongs to the SDK or to build output.
    Irrelevant,
    Unknown,
}

impl<'a> Scan<'a> {
    fn new(
        context: &'a Context<'a>,
        project: &'a Path,
        stamps: &'a mut HashMap<PathBuf, Stamp>,
    ) -> Self {
        Self {
            context,
            project,
            dir: project.parent().unwrap_or(Path::new("")),
            stamps,
            files: BTreeMap::new(),
            outside: Vec::new(),
            references: Vec::new(),
            unknown: None,
            read: HashSet::new(),
        }
    }

    fn run(&mut self) {
        self.walk(self.dir);
        self.read_xml(self.project);
        if let Some(solution) = self.context.solution {
            self.add_file(solution);
        }
        for dir in self.dir.ancestors() {
            for name in SHARED_FILES {
                let path = dir.join(name);
                if self.add_file(&path).is_some() && has_xml(&path) {
                    self.read_xml(&path);
                }
            }
        }
    }

    fn give_up(&mut self, reason: String) {
        self.unknown.get_or_insert(reason);
    }

    fn add_file(&mut self, path: &Path) -> Stamp {
        let found = *self
            .stamps
            .entry(path.to_owned())
            .or_insert_with(|| stamp(path));
        // Missing files count too, so that their appearance is noticed.
        self.files.insert(path.to_owned(), found);
        found
    }

    fn walk(&mut self, dir: &Path) {
        let entries: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        let has_project = entries.iter().any(|entry| is_project(&entry.path()));
        for entry in entries {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if metadata.is_symlink() {
                self.give_up(trf!("reason.link", name = name));
            }
            if metadata.is_dir() {
                let output = has_project && (name == "bin" || name == "obj");
                let ignored = matches!(name.as_str(), "node_modules" | "testresults");
                if !output && !ignored && !name.starts_with('.') {
                    self.walk(&entry.path());
                }
            } else {
                // Comes with the listing, so it costs no extra disk access.
                let found = metadata.modified().ok().map(|time| (time, metadata.len()));
                self.files.insert(entry.path(), found);
            }
        }
    }

    fn read_xml(&mut self, path: &Path) {
        if !self.read.insert(path.to_owned()) || self.add_file(path).is_none() {
            return;
        }
        let text = std::fs::read(path)
            .ok()
            .and_then(|bytes| encoding::decode(&bytes).ok())
            .map(|(text, _)| text);
        let Some(text) = text else {
            return self.give_up(trf!("reason.unreadable", path = path.display()));
        };
        let Ok(xml) = roxmltree::Document::parse(&text) else {
            return self.give_up(trf!("reason.invalid_xml", path = path.display()));
        };
        for node in xml.descendants().filter(|n| n.is_element()) {
            self.read_element(node, path);
        }
    }

    fn read_element(&mut self, node: roxmltree::Node, file: &Path) {
        let name = node.tag_name().name();
        let file_dir = file.parent().unwrap_or(Path::new(""));
        match name {
            "Import" => {
                if let (Some(value), false) = (node.attribute("Project"), node.has_attribute("Sdk"))
                {
                    match self.expand(value, file_dir) {
                        // Imports are relative to the file they are in.
                        Expanded::Path(path) if path.contains(['*', '?']) => {
                            self.give_up(trf!("reason.import_wildcard", value = value));
                        }
                        Expanded::Path(path) => {
                            let path = join(file_dir, &path);
                            self.outside.push(path.clone());
                            self.read_xml(&path);
                        }
                        Expanded::Irrelevant => {}
                        Expanded::Unknown => {
                            self.give_up(trf!("reason.unknown_import", value = value))
                        }
                    }
                }
                return;
            }
            "Exec" if !runs_after_build(node) => {
                self.give_up(tr("reason.own_commands").into());
            }
            "PreBuildEvent" if node.text().is_some_and(|t| !t.trim().is_empty()) => {
                self.give_up(tr("reason.own_commands").into());
            }
            _ => {}
        }

        let is_item = node
            .parent()
            .is_some_and(|p| p.has_tag_name_local("ItemGroup"));
        for attribute in node.attributes() {
            match attribute.name() {
                "Include" if is_item && !contains(NAME_ITEMS, name) => {
                    for part in attribute.value().split(';').map(str::trim) {
                        self.add_item(name, part, file_dir);
                    }
                }
                "Include" | "Condition" | "Exclude" | "Remove" => {}
                _ => self.add_optional(attribute.value(), file_dir),
            }
        }
        if let Some(text) = node.text().map(str::trim)
            && !text.is_empty()
            && !contains(OUTPUT_PROPERTIES, name)
        {
            if name == "HintPath" {
                self.add_item(name, text, file_dir);
            } else {
                self.add_optional(text, file_dir);
            }
        }
    }

    fn add_item(&mut self, kind: &str, value: &str, file_dir: &Path) {
        // Lists and metadata are made of items that are seen on their own.
        if value.is_empty() || value.contains("@(") || value.contains("%(") {
            return;
        }
        let path = match self.expand(value, file_dir) {
            Expanded::Path(path) => path,
            Expanded::Irrelevant => return,
            Expanded::Unknown => {
                return self.give_up(trf!("reason.unknown_path", value = value));
            }
        };
        // Assembly references without a path come from the framework.
        if kind == "Reference" && !path.contains(['\\', '/']) {
            return;
        }
        if let Some(wildcard) = path.find(['*', '?']) {
            let base = path[..wildcard]
                .rfind(['\\', '/'])
                .map_or("", |p| &path[..p]);
            let base = join(self.dir, base);
            if !base.starts_with(self.dir) {
                self.outside.push(base.clone());
                self.walk(&base);
            }
            return;
        }
        let path = join(self.dir, &path);
        if kind == "ProjectReference" {
            self.references.push(path);
        } else {
            self.add_file(&path);
            self.outside.push(path);
        }
    }

    /// Other values matter only if they name an existing file elsewhere.
    fn add_optional(&mut self, value: &str, file_dir: &Path) {
        if value.contains("..")
            && !value.contains('\n')
            && let Expanded::Path(path) = self.expand(value, file_dir)
        {
            let path = join(self.dir, &path);
            if path.is_file() {
                self.add_file(&path);
                self.outside.push(path);
            }
        }
    }

    fn expand(&self, value: &str, file_dir: &Path) -> Expanded {
        // The usual way to chain Directory.Build.props, found separately.
        if value.contains("OfFileAbove") && value.contains("Directory.") {
            return Expanded::Irrelevant;
        }
        let mut result = String::new();
        let mut rest = value;
        while let Some(start) = rest.find("$(") {
            let Some(length) = rest[start..].find(')') else {
                return Expanded::Unknown;
            };
            let name = &rest[start + 2..start + length];
            if contains(STABLE_PROPERTIES, name) {
                return Expanded::Irrelevant;
            }
            let folder = |dir: &Path| format!("{}\\", dir.display());
            let replacement = match name.to_lowercase().as_str() {
                "msbuildthisfiledirectory" => folder(file_dir),
                "msbuildprojectdirectory" => self.dir.display().to_string(),
                "projectdir" => folder(self.dir),
                "msbuildprojectname" => stem(self.project),
                "configuration" => self.context.configuration.to_owned(),
                "solutiondir" => match self.context.solution.and_then(Path::parent) {
                    Some(dir) => folder(dir),
                    None => return Expanded::Unknown,
                },
                _ => return Expanded::Unknown,
            };
            result.push_str(&rest[..start]);
            result.push_str(&replacement);
            rest = &rest[start + length + 1..];
        }
        Expanded::Path(result + rest)
    }
}

fn has_xml(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e == "props" || e == "targets")
}

/// Visual Studio writes post-build events as a target of this form. They only
/// depend on the result of the build.
fn runs_after_build(node: roxmltree::Node) -> bool {
    node.ancestors()
        .find(|a| a.has_tag_name_local("Target"))
        .and_then(|target| target.attribute("AfterTargets"))
        .is_some_and(|after| {
            after
                .split(';')
                .all(|t| contains(&["PostBuildEvent", "Build", "AfterBuild"], t.trim()))
        })
}

trait LocalName {
    fn has_tag_name_local(&self, name: &str) -> bool;
}

impl LocalName for roxmltree::Node<'_, '_> {
    /// Classic projects use an XML namespace, SDK projects do not.
    fn has_tag_name_local(&self, name: &str) -> bool {
        self.tag_name().name() == name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("ferrosharp-inc-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, path: &str, text: &str) -> PathBuf {
            let path = join(&self.0, path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn project(content: &str) -> String {
        format!("<Project Sdk=\"Microsoft.NET.Sdk\">{content}</Project>")
    }

    fn reference(path: &str) -> String {
        project(&format!(
            "<ItemGroup><ProjectReference Include=\"{path}\" /></ItemGroup>"
        ))
    }

    /// App uses Core, Tool stands alone.
    fn sample(name: &str) -> (Folder, Solution) {
        let folder = Folder::new(name);
        folder.write("Core/Core.csproj", &project(""));
        folder.write("Core/A.cs", "a");
        folder.write("App/App.csproj", &reference("..\\core\\Core.csproj"));
        folder.write("Tool/Tool.csproj", &project(""));
        let solution = folder.write(
            "All.slnx",
            r#"<Solution><Folder Name="/src/"><Project Path="Core/Core.csproj" /></Folder><Project Path="App/App.csproj" /><Project Path="Tool/Tool.csproj" /></Solution>"#,
        );
        let solution = Solution::open(&solution).unwrap();
        (folder, solution)
    }

    fn plan(cache: &Cache, solution: &Solution) -> Plan {
        Plan::new(cache, solution, &solution.path, "Debug", false)
    }

    fn names(plan: &Plan) -> Vec<String> {
        plan.stale
            .keys()
            .map(|k| stem(&plan.nodes[k].path))
            .collect()
    }

    /// Pretends a build that writes one DLL per stale project.
    fn build(cache: &mut Cache, folder: &Folder, solution: &Solution) -> Vec<String> {
        let plan = plan(cache, solution);
        let names = names(&plan);
        let outputs: Vec<_> = names
            .iter()
            .map(|n| {
                let file = plan.nodes.values().find(|p| stem(&p.path) == *n).unwrap();
                let dll = file.path.with_file_name("bin").join(format!("{n}.dll"));
                std::fs::create_dir_all(dll.parent().unwrap()).unwrap();
                std::fs::write(&dll, format!("{:?}", SystemTime::now())).unwrap();
                (n.clone(), dll)
            })
            .collect();
        plan.finish(cache, &outputs);
        let _ = folder;
        names.iter().map(|n| n.to_lowercase()).collect()
    }

    #[test]
    fn only_changed_projects_and_their_users() {
        let (folder, solution) = sample("basic");
        let mut cache = Cache::default();
        assert_eq!(
            build(&mut cache, &folder, &solution),
            ["app", "core", "tool"]
        );
        assert_eq!(plan(&cache, &solution).stale_count(), 0);

        folder.write("Tool/New.cs", "neu");
        let changed = plan(&cache, &solution);
        assert_eq!(changed.filter, Some(vec!["Tool\\Tool.csproj".to_owned()]));
        assert!(!changed.restore);
        assert_eq!(build(&mut cache, &folder, &solution), ["tool"]);

        folder.write("Core/A.cs", "geändert");
        let changed = plan(&cache, &solution);
        let filter = changed.filter().unwrap();
        assert!(filter.contains("App.csproj") && filter.contains("Core.csproj"));
        assert!(!filter.contains("Tool.csproj"));
        assert_eq!(
            changed.stale[&path_key(&solution.projects[0].path)],
            Reason::Reference
        );

        // Dependencies are listed even if they did not change themselves.
        build(&mut cache, &folder, &solution);
        folder.write("App/New.cs", "neu");
        let changed = plan(&cache, &solution);
        assert_eq!(names(&changed), ["App"]);
        assert_eq!(changed.filter.as_ref().map(Vec::len), Some(2));
        folder.write("Core/A.cs", "noch einmal");
        assert_eq!(build(&mut cache, &folder, &solution), ["app", "core"]);

        std::fs::remove_file(folder.0.join("Core/A.cs")).unwrap();
        assert_eq!(build(&mut cache, &folder, &solution), ["app", "core"]);
        assert_eq!(plan(&cache, &solution).stale_count(), 0);
    }

    #[test]
    fn failed_builds_change_nothing() {
        let (folder, solution) = sample("failed");
        let mut cache = Cache::default();
        build(&mut cache, &folder, &solution);
        folder.write("Tool/New.cs", "kaputt");
        // A plan without finish is a failed or cancelled build.
        assert_eq!(names(&plan(&cache, &solution)), ["Tool"]);
        assert_eq!(names(&plan(&cache, &solution)), ["Tool"]);
    }

    #[test]
    fn missing_or_foreign_outputs_are_built_again() {
        let (folder, solution) = sample("outputs");
        let mut cache = Cache::default();
        build(&mut cache, &folder, &solution);
        std::fs::remove_dir_all(folder.0.join("Tool/bin")).unwrap();
        assert_eq!(build(&mut cache, &folder, &solution), ["tool"]);
        folder.write("Core/bin/Core.dll", "von Visual Studio");
        assert_eq!(build(&mut cache, &folder, &solution), ["app", "core"]);
        // Another configuration has its own state.
        let release = Plan::new(&cache, &solution, &solution.path, "Release", false);
        assert_eq!((release.stale_count(), &release.filter), (3, &None));
        let rebuild = Plan::new(&cache, &solution, &solution.path, "Debug", true);
        assert_eq!((rebuild.stale_count(), rebuild.restore), (3, true));
    }

    #[test]
    fn building_one_project_leaves_its_users_stale() {
        let (folder, solution) = sample("single");
        let mut cache = Cache::default();
        build(&mut cache, &folder, &solution);
        folder.write("Core/A.cs", "neu");
        let core = folder.0.join("Core").join("Core.csproj");
        let single = Plan::new(&cache, &solution, &core, "Debug", false);
        assert_eq!(
            (single.total(), names(&single)),
            (1, vec!["Core".to_owned()])
        );
        let dll = folder.write("Core/bin/Core.dll", "neu gebaut");
        single.finish(&mut cache, &[("Core".into(), dll)]);
        assert_eq!(
            Plan::new(&cache, &solution, &core, "Debug", false).stale_count(),
            0
        );
        assert_eq!(names(&plan(&cache, &solution)), ["App", "Core"]);
    }

    #[test]
    fn shared_files_reach_all_users() {
        let (folder, solution) = sample("shared");
        folder.write(
            "Tool/Tool.csproj",
            &project(
                r#"<ItemGroup><Compile Include="..\Shared\**\*.cs" /></ItemGroup><Import Project="..\Common\Common.projitems" Label="Shared" />"#,
            ),
        );
        folder.write(
            "Common/Common.projitems",
            r#"<Project><ItemGroup><Compile Include="$(MSBuildThisFileDirectory)C.cs" /></ItemGroup></Project>"#,
        );
        folder.write("Common/C.cs", "c");
        folder.write("Shared/Deep/S.cs", "s");
        let mut cache = Cache::default();
        build(&mut cache, &folder, &solution);
        assert_eq!(plan(&cache, &solution).stale_count(), 0);
        folder.write("Shared/Deep/S.cs", "sss");
        assert_eq!(build(&mut cache, &folder, &solution), ["tool"]);
        folder.write("Common/C.cs", "ccc");
        assert_eq!(build(&mut cache, &folder, &solution), ["tool"]);

        // A new Directory.Build.props affects everything, including packages.
        folder.write("Directory.Build.props", "<Project />");
        let all = plan(&cache, &solution);
        assert_eq!((all.stale_count(), all.restore), (3, true));
        build(&mut cache, &folder, &solution);
        assert_eq!(plan(&cache, &solution).stale_count(), 0);
    }

    #[test]
    fn dll_from_another_project_is_a_reference() {
        let (folder, solution) = sample("hint");
        folder.write(
            "Tool/Tool.csproj",
            &project(
                r#"<ItemGroup><Reference Include="Core"><HintPath>..\Core\bin\Core.dll</HintPath></Reference></ItemGroup>"#,
            ),
        );
        let mut cache = Cache::default();
        build(&mut cache, &folder, &solution);
        build(&mut cache, &folder, &solution);
        assert_eq!(plan(&cache, &solution).stale_count(), 0);
        folder.write("Core/A.cs", "neu");
        assert_eq!(names(&plan(&cache, &solution)), ["App", "Core", "Tool"]);
    }

    #[test]
    fn uncertain_projects_are_never_skipped() {
        let (folder, solution) = sample("unknown");
        let exec = |after: &str| {
            project(&format!(
                "<Target Name=\"X\" {after}><Exec Command=\"gen.exe\" /></Target>"
            ))
        };
        let cases = [
            (
                project(r#"<ItemGroup><Compile Include="$(Own)\x.cs" /></ItemGroup>"#),
                true,
            ),
            (project(r#"<Import Project="$(Own)\x.props" />"#), true),
            (exec("BeforeTargets=\"Build\""), true),
            (exec("AfterTargets=\"PostBuildEvent\""), false),
            ("<Project".to_owned(), true),
            (
                project(r#"<Import Project="$(MSBuildToolsPath)\X.targets" />"#),
                false,
            ),
            (
                project(
                    r#"<ItemGroup><InternalsVisibleTo Include="$(AssemblyName).Tests" /></ItemGroup>"#,
                ),
                false,
            ),
            (
                project(
                    r#"<Import Project="$([MSBuild]::GetPathOfFileAbove('Directory.Build.props', '$(MSBuildThisFileDirectory)../'))" />"#,
                ),
                false,
            ),
        ];
        for (text, always) in cases {
            folder.write("Tool/Tool.csproj", &text);
            let mut cache = Cache::default();
            build(&mut cache, &folder, &solution);
            let expected: &[&str] = if always { &["Tool"] } else { &[] };
            assert_eq!(names(&plan(&cache, &solution)), expected, "{text}");
        }
    }

    #[test]
    fn solution_hooks_and_failures_disable_the_filter() {
        let (folder, solution) = sample("hooks");
        let mut cache = Cache::default();
        build(&mut cache, &folder, &solution);
        folder.write("Tool/New.cs", "neu");
        assert!(plan(&cache, &solution).filter.is_some());
        let hook = folder.write("Directory.Solution.props", "<Project />");
        assert!(plan(&cache, &solution).filter.is_none());
        std::fs::remove_file(hook).unwrap();

        let failed = plan(&cache, &solution);
        assert!(!failed.restore);
        cache.forget(&failed);
        let next = plan(&cache, &solution);
        assert_eq!(
            (names(&next), next.restore),
            (vec!["Tool".to_owned()], true)
        );
        assert!(next.filter.is_none());
    }

    #[test]
    fn projects_without_known_output_are_not_skipped() {
        let (_folder, solution) = sample("silent");
        let mut cache = Cache::default();
        plan(&cache, &solution).finish(&mut cache, &[]);
        assert_eq!(plan(&cache, &solution).stale_count(), 3);
    }
}
