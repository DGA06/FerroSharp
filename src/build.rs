//! Runs builds in the background and turns MSBuild output into an error list.

use crate::i18n::{Language, tr, trf};
use crate::incremental::{Cache, Plan};
use crate::solution::Solution;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// `None` for messages without a source file, e.g. from the linker.
    pub file: Option<PathBuf>,
    /// One based, 0 if unknown.
    pub line: usize,
    pub column: usize,
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub project: String,
}

/// Parses `file(line,col): error CODE: message [project]`.
pub fn parse_diagnostic(line: &str) -> Option<Diagnostic> {
    let line = line.trim();
    let (at, severity, rest) = [
        (": error ", Severity::Error),
        (": warning ", Severity::Warning),
    ]
    .iter()
    .filter_map(|(marker, severity)| {
        let at = line.find(marker)?;
        Some((at, *severity, &line[at + marker.len()..]))
    })
    .min_by_key(|(at, ..)| *at)?;

    let (code, message) = rest.split_once(':')?;
    let code = code.trim();
    if code.contains(' ') {
        return None;
    }
    let mut message = message.trim();
    let mut project = "";
    if message.ends_with(']')
        && let Some(open) = message.rfind(" [")
    {
        // Multi-targeted builds append `::TargetFramework=…`.
        project = message[open + 2..message.len() - 1]
            .split("::")
            .next()
            .unwrap_or("");
        message = &message[..open];
    }

    let origin = line[..at].trim();
    let (file, line_number, column) = split_position(origin);
    let project_path = Path::new(project);
    let file = Path::new(file);
    // Tools like CSC or MSBUILD report their name instead of a file.
    let file = file.extension().map(|_| {
        let base = project_path.parent().unwrap_or(Path::new(""));
        if file.is_absolute() {
            file.to_owned()
        } else {
            base.join(file)
        }
    });
    Some(Diagnostic {
        file,
        line: line_number,
        column,
        severity,
        code: code.to_owned(),
        message: message.to_owned(),
        project: project_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
    })
}

fn split_position(origin: &str) -> (&str, usize, usize) {
    if let Some(inner) = origin.strip_suffix(')')
        && let Some((file, position)) = inner.rsplit_once('(')
    {
        let mut numbers = position
            .split([',', '-'])
            .map(|n| n.trim().parse::<usize>());
        if let Some(Ok(line)) = numbers.next() {
            let column = numbers.next().and_then(Result::ok).unwrap_or(0);
            return (file, line, column);
        }
    }
    (origin, 0, 0)
}

#[derive(Debug)]
pub enum BuildEvent {
    Line(String),
    /// The build tools could not be started at all.
    NotStarted(String),
    Finished {
        success: bool,
        /// Nothing had changed, so nothing was started.
        up_to_date: bool,
        duration: Duration,
    },
}

/// What to build.
struct Request {
    solution: Solution,
    target: PathBuf,
    configuration: String,
    rebuild: bool,
    /// Language of the messages, if the user wants a certain one.
    language: Option<Language>,
}

pub struct Build {
    pub events: Receiver<BuildEvent>,
    pub started: Instant,
    process: Arc<Process>,
}

/// The running build tools, shared between the window and the build thread.
#[derive(Default)]
struct Process {
    job: Mutex<Option<Job>>,
    cancelled: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Build {
    /// Starts building the projects of `target` that changed since the last
    /// build recorded in `cache`. `notify` is called whenever events arrive.
    pub fn start(
        cache: &Arc<Mutex<Cache>>,
        solution: &Solution,
        target: &Path,
        configuration: &str,
        rebuild: bool,
        language: Option<Language>,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let request = Request {
            solution: solution.clone(),
            target: target.to_owned(),
            configuration: configuration.to_owned(),
            rebuild,
            language,
        };
        let (sender, events) = channel();
        let started = Instant::now();
        let process = Arc::new(Process::default());
        let (cache, thread_process) = (cache.clone(), process.clone());
        // Looking for changes reads many files, so it happens in the thread.
        std::thread::spawn(move || {
            let notify = Arc::new(notify);
            let result = run(&request, &cache, &thread_process, &sender, &notify);
            let (success, up_to_date) = match result {
                Ok(outcome) => (outcome != Outcome::Failed, outcome == Outcome::UpToDate),
                Err(error) => {
                    let _ = sender.send(BuildEvent::NotStarted(error));
                    (false, false)
                }
            };
            let _ = sender.send(BuildEvent::Finished {
                success,
                up_to_date,
                duration: started.elapsed(),
            });
            notify();
        });
        Self {
            events,
            started,
            process,
        }
    }

    pub fn cancel(&self) {
        self.process.cancelled.store(true, Ordering::SeqCst);
        if let Some(job) = &*lock(&self.process.job) {
            job.kill();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.process.cancelled.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Built,
    UpToDate,
    Failed,
}

fn run(
    request: &Request,
    cache: &Mutex<Cache>,
    process: &Process,
    sender: &Sender<BuildEvent>,
    notify: &Arc<impl Fn() + Send + Sync + 'static>,
) -> Result<Outcome, String> {
    let print = |line: String| {
        let _ = sender.send(BuildEvent::Line(line));
        notify();
    };
    let plan = Plan::new(
        &lock(cache),
        &request.solution,
        &request.target,
        &request.configuration,
        request.rebuild,
    );
    if plan.stale_count() == 0 && plan.total() > 0 {
        print(trf!("build.no_changes", count = plan.total()));
        return Ok(Outcome::UpToDate);
    }
    plan.describe().into_iter().for_each(&print);

    let filter = plan.filter().map(TemporaryFile::new).transpose()?;
    let target = filter.as_ref().map_or(&*request.target, |f| &f.0);
    let mut command = build_command(request, target, plan.restore)?;
    command
        .current_dir(request.target.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console(&mut command);
    let program = Path::new(command.get_program());
    let name = program.file_name().unwrap_or_default();
    let name = name.to_string_lossy().into_owned();
    let arguments: Vec<_> = command.get_args().map(|a| a.to_string_lossy()).collect();
    print(format!("> {name} {}", arguments.join(" ")));

    let mut child = {
        let mut job = lock(&process.job);
        // Cancelled while looking for changes.
        if process.cancelled.load(Ordering::SeqCst) {
            return Ok(Outcome::Failed);
        }
        let child = command
            .spawn()
            .map_err(|e| trf!("build.not_started", name = name, error = e))?;
        *job = Some(Job::new(&child));
        child
    };
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let readers = [
        read_lines(stdout, sender.clone(), notify.clone()),
        read_lines(stderr, sender.clone(), notify.clone()),
    ];
    let status = child.wait();
    // Ends compiler servers and MSBuild nodes that would otherwise stay
    // resident for minutes, and with them any inherited pipe.
    if let Some(job) = lock(&process.job).take() {
        job.kill();
    }
    let (mut outputs, mut tool_failed) = (Vec::new(), false);
    for reader in readers {
        let summary = reader.join().unwrap_or_default();
        outputs.extend(summary.outputs);
        tool_failed |= summary.tool_failed;
    }
    if status.is_ok_and(|s| s.success()) {
        plan.finish(&mut lock(cache), &outputs);
        return Ok(Outcome::Built);
    }
    if tool_failed {
        lock(cache).forget(&plan);
    }
    Ok(Outcome::Failed)
}

/// Deleted when it goes out of scope.
struct TemporaryFile(PathBuf);

impl TemporaryFile {
    fn new(filter: String) -> Result<Self, String> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!("ferrosharp-{}-{number}.slnf", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, filter)
            .map_err(|e| trf!("error.cannot_write", path = path.display(), error = e))?;
        Ok(Self(path))
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What the build thread needs to know about the output.
#[derive(Default)]
struct Summary {
    /// Built projects and the files they wrote.
    outputs: Vec<(String, PathBuf)>,
    /// An error of MSBuild, NuGet or the SDK, not of the compiler.
    tool_failed: bool,
}

impl Summary {
    fn add(&mut self, line: &str) {
        if let Some(output) = parse_output(line) {
            self.outputs.push(output);
        } else if let Some(d) = parse_diagnostic(line) {
            self.tool_failed |= d.severity == Severity::Error
                && ["MSB", "NETSDK", "NU"]
                    .iter()
                    .any(|p| d.code.starts_with(p));
        }
    }
}

/// `  App -> C:\App\bin\Debug\App.dll`
fn parse_output(line: &str) -> Option<(String, PathBuf)> {
    let (project, file) = line.trim().split_once(" -> ")?;
    let file = PathBuf::from(file);
    file.is_absolute().then(|| (project.to_owned(), file))
}

fn read_lines(
    stream: impl Read + Send + 'static,
    sender: Sender<BuildEvent>,
    notify: Arc<impl Fn() + Send + Sync + 'static>,
) -> std::thread::JoinHandle<Summary> {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut bytes = Vec::new();
        let mut summary = Summary::default();
        while reader.read_until(b'\n', &mut bytes).is_ok_and(|n| n > 0) {
            let line = decode_console(bytes.trim_ascii_end());
            bytes.clear();
            summary.add(&line);
            // Keeps reading without a window, or the build would get stuck.
            let _ = sender.send(BuildEvent::Line(line));
            notify();
        }
        summary
    })
}

/// `target` is the requested target or a filter for it.
fn build_command(request: &Request, target: &Path, restore: bool) -> Result<Command, String> {
    // Classic projects only build with the MSBuild of Visual Studio.
    let legacy =
        request.solution.projects.iter().any(|p| {
            p.legacy && (request.target == request.solution.path || request.target == p.path)
        });
    let mut command;
    if legacy {
        let msbuild = find_msbuild().ok_or(tr("build.msbuild_missing"))?;
        command = Command::new(msbuild);
        command
            .arg(target)
            .args(["/m", "/nologo", "/v:minimal", "/nodeReuse:false"]);
        if restore {
            command.args(["/restore", "/p:RestorePackagesConfig=true"]);
        }
        command.arg(format!("/p:Configuration={}", request.configuration));
        if request.rebuild {
            command.arg("/t:Rebuild");
        }
    } else {
        command = Command::new("dotnet");
        command.arg("build").arg(target).args([
            "--nologo",
            "-v:minimal",
            "-nodeReuse:false",
            "-c",
            &request.configuration,
        ]);
        if !restore {
            command.arg("--no-restore");
        }
        if request.rebuild {
            command.arg("-t:Rebuild");
        }
    }
    if let Some(language) = request.language {
        command
            .env("DOTNET_CLI_UI_LANGUAGE", language.code())
            // The property for the compiler.
            .env("PreferredUILang", language.culture());
        // MSBuild without the SDK wants a number.
        #[cfg(windows)]
        {
            use windows_sys::Win32::Globalization::LocaleNameToLCID;
            let culture = crate::update::http::wide(language.culture());
            // SAFETY: the name is null terminated.
            let id = unsafe { LocaleNameToLCID(culture.as_ptr(), 0) };
            if id != 0 {
                command.env("VSLANG", id.to_string());
            }
        }
    }
    Ok(command)
}

/// Asks the Visual Studio installer for the newest MSBuild.
fn find_msbuild() -> Option<PathBuf> {
    let root = std::env::var_os("ProgramFiles(x86)")?;
    let vswhere = Path::new(&root).join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    let mut command = Command::new(vswhere);
    command.args([
        "-latest",
        "-products",
        "*",
        "-requires",
        "Microsoft.Component.MSBuild",
        "-find",
        r"MSBuild\**\Bin\MSBuild.exe",
        "-utf8",
    ]);
    hide_console(&mut command);
    let output = command.output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.lines()
        .map(|line| PathBuf::from(line.trim()))
        .find(|path| path.is_file())
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}

/// Build tools write UTF-8 or the OEM code page, depending on their version.
fn decode_console(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => decode_oem(bytes),
    }
}

#[cfg(windows)]
fn decode_oem(bytes: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{CP_OEMCP, MultiByteToWideChar};
    // One OEM byte never needs more than one UTF-16 unit.
    let mut wide = vec![0u16; bytes.len()];
    // SAFETY: both buffers are valid for the lengths passed.
    let written = unsafe {
        MultiByteToWideChar(
            CP_OEMCP,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            wide.as_mut_ptr(),
            wide.len() as i32,
        )
    };
    String::from_utf16_lossy(&wide[..written.max(0) as usize])
}

#[cfg(not(windows))]
fn decode_oem(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Groups a process with everything it starts, so all of it can be ended. The
/// group also ends when the IDE exits or crashes.
#[cfg(windows)]
struct Job(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: a job handle may be used from any thread.
#[cfg(windows)]
unsafe impl Send for Job {}
#[cfg(windows)]
unsafe impl Sync for Job {}

#[cfg(windows)]
impl Job {
    fn new(child: &Child) -> Self {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        // SAFETY: plain Win32 calls; the struct outlives the call that reads it.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
            );
            AssignProcessToJobObject(job, child.as_raw_handle());
            Self(job)
        }
    }

    fn kill(&self) {
        // SAFETY: the handle stays open until drop.
        unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1) };
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed only here.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(not(windows))]
struct Job(u32);

#[cfg(not(windows))]
impl Job {
    fn new(child: &Child) -> Self {
        Self(child.id())
    }

    fn kill(&self) {
        let _ = Command::new("kill").arg(self.0.to_string()).status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_compiler_errors() {
        let project = std::env::temp_dir().join("My App").join("App.csproj");
        let file = project.with_file_name("A (1).cs");
        let line = format!(
            "  {}(12,5): error CS0103: Der Name \"x\" [y] fehlt: ja [{}::TargetFramework=net8.0]",
            file.display(),
            project.display()
        );
        let d = parse_diagnostic(&line).unwrap();
        assert_eq!(d.file.as_ref(), Some(&file));
        assert_eq!((d.line, d.column, d.severity), (12, 5, Severity::Error));
        assert_eq!(d.code, "CS0103");
        assert_eq!(d.message, "Der Name \"x\" [y] fehlt: ja");
        assert_eq!(d.project, "App");

        // Relative files belong to the project folder.
        let line = format!("Sub/B.cs(3): warning CS0168: w [{}]", project.display());
        let d = parse_diagnostic(&line).unwrap();
        assert_eq!(d.file, Some(project.with_file_name("Sub/B.cs")));
        assert_eq!((d.line, d.column, d.severity), (3, 0, Severity::Warning));
    }

    #[test]
    fn parses_errors_without_position() {
        let d = parse_diagnostic("CSC : error CS5001: No Main [C:\\a\\b.csproj]").unwrap();
        assert_eq!((d.file, d.line, d.code.as_str()), (None, 0, "CS5001"));
        let d = parse_diagnostic("C:\\a\\b.csproj : error NU1101: Kein Paket").unwrap();
        assert_eq!(d.message, "Kein Paket");
        assert!(d.file.is_some());
    }

    #[test]
    fn ignores_other_output() {
        for line in [
            "",
            "    0 Fehler",
            "App -> C:\\bin\\App.dll",
            "Info: error in text here: x",
        ] {
            assert_eq!(parse_diagnostic(line), None, "{line}");
        }
    }

    #[test]
    fn finds_written_files() {
        let file = std::env::temp_dir().join("a -> b").join("App.dll");
        let (project, path) = parse_output(&format!("  My.App -> {}", file.display())).unwrap();
        assert_eq!((project.as_str(), path), ("My.App", file));
        assert!(parse_output("  Paket -> 1.0").is_none());
    }

    #[derive(Debug)]
    struct Result {
        success: bool,
        up_to_date: bool,
        lines: Vec<String>,
        diagnostics: Vec<Diagnostic>,
    }

    impl Result {
        /// Projects that MSBuild looked at.
        fn visited(&self) -> Vec<String> {
            let outputs = self.lines.iter().filter_map(|line| parse_output(line));
            let mut names: Vec<String> = outputs.map(|(project, _)| project).collect();
            names.sort();
            names.dedup();
            names
        }
    }

    type SharedCache = Arc<Mutex<Cache>>;

    fn build_with(cache: &SharedCache, target: &Path, configuration: &str) -> Result {
        let solution = Solution::open(target).unwrap();
        wait(&Build::start(
            cache,
            &solution,
            target,
            configuration,
            false,
            None,
            || {},
        ))
    }

    fn wait(build: &Build) -> Result {
        let (mut lines, mut diagnostics) = (Vec::new(), Vec::new());
        loop {
            match build.events.recv_timeout(Duration::from_secs(180)).unwrap() {
                BuildEvent::Line(line) => {
                    diagnostics.extend(parse_diagnostic(&line));
                    lines.push(line);
                }
                BuildEvent::NotStarted(error) => panic!("{error}"),
                BuildEvent::Finished {
                    success,
                    up_to_date,
                    ..
                } => {
                    return Result {
                        success,
                        up_to_date,
                        lines,
                        diagnostics,
                    };
                }
            }
        }
    }

    /// A fixed language reaches the compiler, whatever Windows uses.
    fn check_languages(project: &Path) {
        std::fs::write(project.with_file_name("Program.cs"), BAD).unwrap();
        let solution = Solution::open(project).unwrap();
        let message = |language| {
            let cache = SharedCache::default();
            let build = Build::start(
                &cache,
                &solution,
                project,
                "Debug",
                false,
                Some(language),
                || {},
            );
            let result = wait(&build);
            let error = result.diagnostics.iter().find(|d| d.code == "CS0029");
            error
                .unwrap_or_else(|| panic!("{result:#?}"))
                .message
                .clone()
        };
        let english = message(Language::from_code("en").unwrap());
        assert!(english.contains("Cannot implicitly convert"), "{english}");
        // Without the language pack the compiler stays with English.
        println!("Deutsch: {}", message(Language::from_code("de").unwrap()));
    }

    /// Runs a real build and returns success, output and messages.
    fn build(project: &Path, configuration: &str) -> (bool, Vec<String>, Vec<Diagnostic>) {
        let result = build_with(&SharedCache::default(), project, configuration);
        (result.success, result.lines, result.diagnostics)
    }

    fn write_project(name: &str, project: &str, source: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ferrosharp-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Program.cs"), source).unwrap();
        let path = dir.join(format!("{name}.csproj"));
        std::fs::write(&path, project).unwrap();
        path
    }

    const GOOD: &str = "class P { static void Main() { } }";
    const BAD: &str = "class P\r\n{\r\n    static void Main() { int x = \"ü\"; }\r\n}\r\n";

    fn check_project(project: &Path) {
        let (success, lines, _) = build(project, "Release");
        assert!(success, "{lines:#?}");
        let output = project.with_file_name("bin").join("Release");
        assert!(output.is_dir());

        let source = project.with_file_name("Program.cs");
        std::fs::write(&source, BAD).unwrap();
        let (success, lines, diagnostics) = build(project, "Release");
        assert!(!success);
        let error = diagnostics.iter().find(|d| d.code == "CS0029");
        let error = error.unwrap_or_else(|| panic!("{lines:#?}"));
        assert_eq!(error.file.as_deref(), Some(source.as_path()));
        assert_eq!((error.line, error.column), (3, 34));
        assert!(!error.message.contains('\u{fffd}'), "{}", error.message);
        check_languages(project);
        std::fs::remove_dir_all(project.parent().unwrap()).unwrap();
    }

    #[test]
    #[ignore = "braucht das .NET SDK"]
    fn builds_sdk_project() {
        check_project(&write_project(
            "Sdk",
            r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net6.0</TargetFramework></PropertyGroup></Project>"#,
            GOOD,
        ));
    }

    #[test]
    #[ignore = "braucht die Visual Studio Build Tools"]
    fn builds_classic_project() {
        check_project(&write_project(
            "Classic",
            r#"<?xml version="1.0" encoding="utf-8"?>
<Project ToolsVersion="15.0" xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
  <PropertyGroup>
    <Configuration Condition=" '$(Configuration)' == '' ">Debug</Configuration>
    <Platform Condition=" '$(Platform)' == '' ">AnyCPU</Platform>
    <OutputType>Exe</OutputType>
    <AssemblyName>Classic</AssemblyName>
    <TargetFrameworkVersion>v4.8</TargetFrameworkVersion>
    <OutputPath>bin\$(Configuration)\</OutputPath>
    <!-- Works without an installed developer pack. -->
    <FrameworkPathOverride>$(windir)\Microsoft.NET\Framework64\v4.0.30319</FrameworkPathOverride>
  </PropertyGroup>
  <ItemGroup>
    <Compile Include="Program.cs" />
  </ItemGroup>
  <Import Project="$(MSBuildToolsPath)\Microsoft.CSharp.targets" />
</Project>"#,
            GOOD,
        ));
    }

    #[test]
    #[ignore = "braucht das .NET SDK"]
    fn cancel_ends_the_build() {
        let project = write_project(
            "Cancel",
            r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net6.0</TargetFramework></PropertyGroup><Target Name="Wait" BeforeTargets="Build"><Exec Command="ping -n 120 127.0.0.1" /></Target></Project>"#,
            GOOD,
        );
        let solution = Solution::open(&project).unwrap();
        let cache = SharedCache::default();
        let build = Build::start(&cache, &solution, &project, "Debug", false, None, || {});
        std::thread::sleep(Duration::from_secs(4));
        build.cancel();
        let cancelled = Instant::now();
        while !matches!(
            build.events.recv_timeout(Duration::from_secs(10)).unwrap(),
            BuildEvent::Finished { success: false, .. }
        ) {}
        assert!(cancelled.elapsed() < Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(project.parent().unwrap());
    }

    /// Two chains, `A <- B` and `C <- D`, and `E`, which `Release` leaves out.
    fn write_solution(name: &str, project: impl Fn(&str, Option<&str>) -> String) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ferrosharp-{name}-{}", std::process::id()));
        let mut text = "Microsoft Visual Studio Solution File, Format Version 12.00\r\n".to_owned();
        let mut platforms = String::new();
        let all = [
            ("A", None),
            ("B", Some("A")),
            ("C", None),
            ("D", Some("C")),
            ("E", None),
        ];
        for (project_name, reference) in all {
            let folder = dir.join(project_name);
            std::fs::create_dir_all(&folder).unwrap();
            let base = reference.map(|r| format!(" : {r}")).unwrap_or_default();
            let class = format!("public class {project_name}{base} {{ }}\r\n");
            std::fs::write(folder.join("Class.cs"), class).unwrap();
            let file = format!("{project_name}.csproj");
            std::fs::write(folder.join(&file), project(project_name, reference)).unwrap();
            let guid = format!("{{00000000-0000-0000-0000-00000000000{project_name}}}");
            text += &format!(
                "Project(\"{{9A19103F-16F7-4668-BE54-9A1E7A4F7556}}\") = \"{project_name}\", \"{project_name}\\{file}\", \"{guid}\"\r\nEndProject\r\n"
            );
            for c in ["Debug", "Release"] {
                platforms += &format!("\t\t{guid}.{c}|Any CPU.ActiveCfg = {c}|Any CPU\r\n");
                if (c, project_name) != ("Release", "E") {
                    platforms += &format!("\t\t{guid}.{c}|Any CPU.Build.0 = {c}|Any CPU\r\n");
                }
            }
        }
        text += "Global\r\n\tGlobalSection(SolutionConfigurationPlatforms) = preSolution\r\n\t\tDebug|Any CPU = Debug|Any CPU\r\n\t\tRelease|Any CPU = Release|Any CPU\r\n\tEndGlobalSection\r\n\tGlobalSection(ProjectConfigurationPlatforms) = postSolution\r\n";
        text += &(platforms + "\tEndGlobalSection\r\nEndGlobal\r\n");
        let path = dir.join("All.sln");
        std::fs::write(&path, text).unwrap();
        path
    }

    fn check_solution(solution: &Path) {
        let cache = SharedCache::default();
        let source = |project: &str| solution.with_file_name(project).join("Class.cs");
        let add = |project: &str, code: &str| {
            let old = std::fs::read_to_string(source(project)).unwrap();
            std::fs::write(source(project), format!("{old}{code}\r\n")).unwrap();
            old
        };
        let dll = |project: &str| {
            let bin = solution.with_file_name(project).join("bin");
            let mut found = vec![bin];
            while let Some(path) = found.pop() {
                if path.ends_with(format!("{project}.dll")) {
                    return std::fs::metadata(&path).unwrap().modified().unwrap();
                }
                found.extend(
                    std::fs::read_dir(path)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|e| e.path()),
                );
            }
            panic!("{project}.dll fehlt")
        };
        let run = || build_with(&cache, solution, "Debug");

        let first = run();
        assert!(first.success && !first.up_to_date, "{first:#?}");
        assert_eq!(first.visited(), ["A", "B", "C", "D", "E"]);
        let second = run();
        assert!(second.success && second.up_to_date, "{second:#?}");

        // Only D is compiled, C is just what it needs.
        let (c, d) = (dll("C"), dll("D"));
        add("D", "class New { }");
        let changed = run();
        assert!(changed.success, "{changed:#?}");
        assert_eq!(changed.visited(), ["C", "D"]);
        assert!(dll("C") == c && dll("D") != d);
        assert!(run().up_to_date);

        // A changed project reaches its users.
        add("A", "public class Extra { }");
        let changed = run();
        assert_eq!(changed.visited(), ["A", "B"]);
        assert!(run().up_to_date);

        // Errors stay until they are fixed.
        let good = add("E", "fehler");
        for _ in 0..2 {
            let failed = run();
            assert!(!failed.success, "{failed:#?}");
            assert!(
                failed
                    .diagnostics
                    .iter()
                    .any(|d| d.file == Some(source("E")))
            );
        }
        std::fs::write(source("E"), good).unwrap();
        assert!(run().success);
        assert!(run().up_to_date);

        // Deleted output comes back.
        std::fs::remove_dir_all(solution.with_file_name("E").join("bin")).unwrap();
        assert_eq!(run().visited(), ["E"]);
        dll("E");

        // The other configuration is separate and leaves E out.
        let release = build_with(&cache, solution, "Release");
        assert!(release.success, "{release:#?}");
        assert_eq!(release.visited(), ["A", "B", "C", "D"]);
        assert!(build_with(&cache, solution, "Release").up_to_date);
        assert!(run().up_to_date);
        std::fs::remove_dir_all(solution.parent().unwrap()).unwrap();
    }

    #[test]
    #[ignore = "braucht das .NET SDK"]
    fn builds_only_changed_sdk_projects() {
        check_solution(&write_solution("IncSdk", |_, reference| {
            let reference = reference.map_or(String::new(), |r| {
                format!(
                    r#"<ItemGroup><ProjectReference Include="..\{r}\{r}.csproj" /></ItemGroup>"#
                )
            });
            format!(
                r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net6.0</TargetFramework></PropertyGroup>{reference}</Project>"#
            )
        }));
    }

    #[test]
    #[ignore = "braucht die Visual Studio Build Tools"]
    fn builds_only_changed_classic_projects() {
        check_solution(&write_solution("IncClassic", |name, reference| {
            let reference = reference.map_or(String::new(), |r| {
                format!(
                    r#"<ProjectReference Include="..\{r}\{r}.csproj"><Project>{{00000000-0000-0000-0000-00000000000{r}}}</Project><Name>{r}</Name></ProjectReference>"#
                )
            });
            format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<Project ToolsVersion="15.0" xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
  <PropertyGroup>
    <Configuration Condition=" '$(Configuration)' == '' ">Debug</Configuration>
    <Platform Condition=" '$(Platform)' == '' ">AnyCPU</Platform>
    <ProjectGuid>{{00000000-0000-0000-0000-00000000000{name}}}</ProjectGuid>
    <OutputType>Library</OutputType>
    <AssemblyName>{name}</AssemblyName>
    <TargetFrameworkVersion>v4.8</TargetFrameworkVersion>
    <OutputPath>bin\$(Configuration)\</OutputPath>
    <FrameworkPathOverride>$(windir)\Microsoft.NET\Framework64\v4.0.30319</FrameworkPathOverride>
  </PropertyGroup>
  <ItemGroup><Compile Include="Class.cs" />{reference}</ItemGroup>
  <Import Project="$(MSBuildToolsPath)\Microsoft.CSharp.targets" />
</Project>"#
            )
        }));
    }
}
