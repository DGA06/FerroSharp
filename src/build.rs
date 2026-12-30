//! Runs builds in the background and turns MSBuild output into an error list.

use crate::solution::Solution;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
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
    Finished { success: bool, duration: Duration },
}

pub struct Build {
    pub events: Receiver<BuildEvent>,
    pub started: Instant,
    job: Arc<Job>,
    cancelled: Arc<AtomicBool>,
}

impl Build {
    /// Starts building `target`. `notify` is called whenever events arrive.
    pub fn start(
        solution: &Solution,
        target: &Path,
        configuration: &str,
        rebuild: bool,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let mut command = build_command(solution, target, configuration, rebuild)?;
        command
            .current_dir(target.parent().unwrap_or(Path::new(".")))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_console(&mut command);

        let (sender, events) = channel();
        let program = Path::new(command.get_program());
        let name = program.file_name().unwrap_or_default();
        let name = name.to_string_lossy().into_owned();
        let arguments: Vec<_> = command.get_args().map(|a| a.to_string_lossy()).collect();
        let _ = sender.send(BuildEvent::Line(format!(
            "> {name} {}",
            arguments.join(" ")
        )));

        let mut child = command
            .spawn()
            .map_err(|e| format!("Der Build konnte nicht gestartet werden ({name}): {e}"))?;
        let job = Arc::new(Job::new(&child));
        let started = Instant::now();
        let notify = Arc::new(notify);
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let readers = [
            read_lines(stdout, sender.clone(), notify.clone()),
            read_lines(stderr, sender.clone(), notify.clone()),
        ];
        let thread_job = job.clone();
        std::thread::spawn(move || {
            let status = child.wait();
            // Ends compiler servers and MSBuild nodes that would otherwise stay
            // resident for minutes, and with them any inherited pipe.
            thread_job.kill();
            for reader in readers {
                let _ = reader.join();
            }
            let _ = sender.send(BuildEvent::Finished {
                success: status.is_ok_and(|s| s.success()),
                duration: started.elapsed(),
            });
            notify();
        });
        Ok(Self {
            events,
            started,
            job,
            cancelled: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.job.kill();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

fn read_lines(
    stream: impl Read + Send + 'static,
    sender: Sender<BuildEvent>,
    notify: Arc<impl Fn() + Send + Sync + 'static>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut bytes = Vec::new();
        while reader.read_until(b'\n', &mut bytes).is_ok_and(|n| n > 0) {
            let line = decode_console(bytes.trim_ascii_end());
            bytes.clear();
            if sender.send(BuildEvent::Line(line)).is_err() {
                return;
            }
            notify();
        }
    })
}

fn build_command(
    solution: &Solution,
    target: &Path,
    configuration: &str,
    rebuild: bool,
) -> Result<Command, String> {
    // Classic projects only build with the MSBuild of Visual Studio.
    let legacy = solution
        .projects
        .iter()
        .any(|p| p.legacy && (target == solution.path || target == p.path));
    let mut command;
    if legacy {
        let msbuild = find_msbuild().ok_or(
            "Das Projekt nutzt das klassische Projektformat und braucht MSBuild. \
             Bitte die \"Build Tools für Visual Studio\" installieren.",
        )?;
        command = Command::new(msbuild);
        command.arg(target).args([
            "/restore",
            "/m",
            "/p:RestorePackagesConfig=true",
            "/nologo",
            "/v:minimal",
            "/nodeReuse:false",
        ]);
        command.arg(format!("/p:Configuration={configuration}"));
        if rebuild {
            command.arg("/t:Rebuild");
        }
    } else {
        command = Command::new("dotnet");
        command.arg("build").arg(target).args([
            "--nologo",
            "-v:minimal",
            "-nodeReuse:false",
            "-c",
            configuration,
        ]);
        if rebuild {
            command.arg("-t:Rebuild");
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

    /// Runs a real build and returns success, output and messages.
    fn build(project: &Path, configuration: &str) -> (bool, Vec<String>, Vec<Diagnostic>) {
        let solution = Solution::open(project).unwrap();
        let build = Build::start(&solution, project, configuration, false, || {}).unwrap();
        let (mut lines, mut diagnostics) = (Vec::new(), Vec::new());
        loop {
            match build.events.recv_timeout(Duration::from_secs(180)).unwrap() {
                BuildEvent::Line(line) => {
                    diagnostics.extend(parse_diagnostic(&line));
                    lines.push(line);
                }
                BuildEvent::Finished { success, .. } => return (success, lines, diagnostics),
            }
        }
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
        let build = Build::start(&solution, &project, "Debug", false, || {}).unwrap();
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
}
