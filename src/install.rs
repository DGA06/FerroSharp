//! Installs and removes the program for the current user, without needing
//! administrator rights. The setup is the program itself: it installs when its
//! file name contains "setup" or with `--install`.

use crate::update::{Version, http::wide, replace_exe};
use std::ffi::{OsStr, OsString};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::null;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, IPersistFile,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, FOLDERID_UserProgramFiles, IShellLinkW, KF_FLAG_CREATE,
    SHGetKnownFolderPath, ShellLink,
};
use windows::core::{GUID, HSTRING, Interface};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE,
};

const NAME: &str = "FerroSharp";
const EXE: &str = "ferrosharp.exe";
const PAGE: &str = "https://github.com/DGA06/FerroSharp";

/// Everything an installation leaves on the computer.
struct Places {
    dir: PathBuf,
    shortcut: PathBuf,
    /// Below `HKEY_CURRENT_USER`, makes the program appear in the settings.
    key: String,
}

fn known_folder(id: &GUID) -> Result<PathBuf, String> {
    // SAFETY: the returned string is copied before it is freed.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_CREATE, None).map_err(|e| e.message())?;
        let result = path.to_string().map_err(|e| e.to_string());
        CoTaskMemFree(Some(path.0.cast()));
        result.map(PathBuf::from)
    }
}

impl Places {
    fn standard() -> Result<Self, String> {
        Ok(Self {
            dir: known_folder(&FOLDERID_UserProgramFiles)?.join(NAME),
            shortcut: known_folder(&FOLDERID_Programs)?.join(format!("{NAME}.lnk")),
            key: format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{NAME}"),
        })
    }

    fn exe(&self) -> PathBuf {
        self.dir.join(EXE)
    }

    fn install(&self, program: &[u8]) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| format!("{} kann nicht angelegt werden: {e}", self.dir.display()))?;
        replace_exe(&self.exe(), program)?;
        create_shortcut(&self.shortcut, &self.exe())
            .map_err(|e| format!("Der Eintrag im Startmenü ist fehlgeschlagen: {e}"))?;
        self.register(program.len() as u64)
    }

    fn register(&self, size: u64) -> Result<(), String> {
        let exe = self.exe();
        let exe = exe.to_string_lossy();
        let texts = [
            ("DisplayName", NAME.to_owned()),
            ("DisplayVersion", Version::current().to_string()),
            ("DisplayIcon", exe.clone().into_owned()),
            ("Publisher", "DGA06".to_owned()),
            ("InstallLocation", self.dir.to_string_lossy().into_owned()),
            ("UninstallString", format!("\"{exe}\" --uninstall")),
            (
                "QuietUninstallString",
                format!("\"{exe}\" --uninstall --quiet"),
            ),
            ("URLInfoAbout", PAGE.to_owned()),
        ];
        for (name, text) in texts {
            let value: Vec<u8> = wide(&text).iter().flat_map(|c| c.to_le_bytes()).collect();
            self.set_value(name, REG_SZ, &value)?;
        }
        let numbers = [
            ("EstimatedSize", (size / 1024) as u32),
            ("NoModify", 1),
            ("NoRepair", 1),
        ];
        for (name, number) in numbers {
            self.set_value(name, REG_DWORD, &number.to_le_bytes())?;
        }
        Ok(())
    }

    fn set_value(&self, name: &str, kind: u32, value: &[u8]) -> Result<(), String> {
        let (key, name) = (wide(&self.key), wide(name));
        // SAFETY: strings are null terminated, the value has the given length.
        let error = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                kind,
                value.as_ptr().cast(),
                value.len() as u32,
            )
        };
        check_registry(error)
    }

    fn installed_version(&self) -> Option<String> {
        let (key, name) = (wide(&self.key), wide("DisplayVersion"));
        let mut buffer = [0u16; 64];
        let mut size = size_of_val(&buffer) as u32;
        // SAFETY: strings are null terminated, `size` is that of the buffer.
        let error = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        let end = buffer.iter().position(|c| *c == 0)?;
        (error == 0).then(|| String::from_utf16_lossy(&buffer[..end]))
    }

    /// Removes all entries. The program file is removed by the caller.
    fn unregister(&self) -> Result<(), String> {
        if self.shortcut.exists() {
            std::fs::remove_file(&self.shortcut).map_err(|e| {
                format!(
                    "{} kann nicht gelöscht werden: {e}",
                    self.shortcut.display()
                )
            })?;
        }
        let key = wide(&self.key);
        // SAFETY: the key is null terminated and names only our own entry.
        let error = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
        if error == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check_registry(error)
    }
}

fn check_registry(error: u32) -> Result<(), String> {
    match error {
        0 => Ok(()),
        _ => Err(format!(
            "Der Eintrag in der Registry ist fehlgeschlagen: {}",
            std::io::Error::from_raw_os_error(error as i32)
        )),
    }
}

fn create_shortcut(shortcut: &Path, exe: &Path) -> windows::core::Result<()> {
    let exe = HSTRING::from(exe);
    // SAFETY: COM is initialized first, and all strings outlive the calls.
    unsafe {
        // Fails if COM is already initialized differently, which is fine too.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&exe)?;
        link.SetDescription(&HSTRING::from("Leichtgewichtige IDE für C#"))?;
        link.cast::<IPersistFile>()?
            .Save(&HSTRING::from(shortcut), true)
    }
}

const MUTEX: &str = r"Local\FerroSharp.Running";

/// Tells an uninstaller that the program is open, until the process ends.
pub fn mark_running() {
    // SAFETY: the name is null terminated. Windows closes the handle.
    unsafe { CreateMutexW(null(), 0, wide(MUTEX).as_ptr()) };
}

fn is_running() -> bool {
    // SAFETY: the name is null terminated, the handle is closed once.
    unsafe {
        let handle = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, wide(MUTEX).as_ptr());
        !handle.is_null() && CloseHandle(handle) != 0
    }
}

/// Keeps the entry in the Windows settings correct after an update.
pub fn refresh() {
    if let (Ok(places), Ok(exe)) = (Places::standard(), std::env::current_exe())
        && exe == places.exe()
        && let Some(version) = places.installed_version()
        && version != Version::current().to_string()
    {
        let size = std::fs::metadata(&exe).map_or(0, |m| m.len());
        let _ = places.register(size);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Task {
    Install,
    Uninstall,
}

fn task(exe: &Path, arguments: &[OsString]) -> Option<Task> {
    let has = |name: &str| arguments.iter().any(|a| a == name);
    let name = exe.file_stem().unwrap_or(OsStr::new(""));
    let is_setup = name.to_string_lossy().to_lowercase().contains("setup");
    if has("--uninstall") {
        Some(Task::Uninstall)
    } else if has("--install") || is_setup {
        Some(Task::Install)
    } else {
        None
    }
}

/// Installs or uninstalls if asked to, and returns the exit code. `None` means
/// that the program should start normally.
pub fn handle(arguments: &[OsString]) -> Option<i32> {
    let exe = std::env::current_exe().ok()?;
    let task = task(&exe, arguments)?;
    let quiet = arguments.iter().any(|a| a == "--quiet");
    let result = Places::standard().and_then(|places| match task {
        Task::Install => install(&places, &exe, quiet),
        Task::Uninstall => uninstall(&places, quiet),
    });
    let Err(error) = result else {
        return Some(0);
    };
    if !quiet {
        message(rfd::MessageLevel::Error, &error, rfd::MessageButtons::Ok);
    }
    Some(1)
}

fn message(level: rfd::MessageLevel, text: &str, buttons: rfd::MessageButtons) -> bool {
    let answer = rfd::MessageDialog::new()
        .set_level(level)
        .set_title(NAME)
        .set_description(text)
        .set_buttons(buttons)
        .show();
    answer == rfd::MessageDialogResult::Ok
}

fn install(places: &Places, setup: &Path, quiet: bool) -> Result<(), String> {
    let new = Version::current();
    let question = match places.installed_version() {
        Some(old) => format!("FerroSharp {old} durch Version {new} ersetzen?"),
        None => format!("FerroSharp {new} installieren?"),
    };
    let text = format!(
        "{question}\n\nOrdner: {}\nAdministratorrechte sind nicht nötig.",
        places.dir.display()
    );
    if !quiet
        && !message(
            rfd::MessageLevel::Info,
            &text,
            rfd::MessageButtons::OkCancel,
        )
    {
        return Ok(());
    }
    let program = std::fs::read(setup)
        .map_err(|e| format!("{} kann nicht gelesen werden: {e}", setup.display()))?;
    places.install(&program)?;
    if !quiet {
        Command::new(places.exe())
            .spawn()
            .map_err(|e| format!("FerroSharp ist installiert, startet aber nicht: {e}"))?;
    }
    Ok(())
}

fn uninstall(places: &Places, quiet: bool) -> Result<(), String> {
    let text = "FerroSharp deinstallieren?\n\nDeine Projekte und Einstellungen bleiben erhalten.";
    if !quiet
        && !message(
            rfd::MessageLevel::Warning,
            text,
            rfd::MessageButtons::OkCancel,
        )
    {
        return Ok(());
    }
    if is_running() {
        return Err("Bitte zuerst alle Fenster von FerroSharp schließen.".into());
    }
    places.unregister()?;
    crate::update::remove_old(&places.exe());
    remove_program(&places.dir)
}

/// A running program cannot delete itself, so the command prompt does it a
/// moment later. The folder only goes if nothing else is in it.
fn remove_program(dir: &Path) -> Result<(), String> {
    let (exe, dir) = (dir.join(EXE), dir.display());
    if !exe.is_file() {
        return Ok(());
    }
    let script = format!(
        "/d /c \"ping -n 3 127.0.0.1 >nul & del /q \"{}\" & rmdir \"{dir}\"\"",
        exe.display()
    );
    Command::new("cmd")
        .raw_arg(script)
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("{} kann nicht gelöscht werden: {e}", exe.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_the_task() {
        let task = |exe: &str, arguments: &[&str]| {
            let arguments: Vec<OsString> = arguments.iter().map(OsString::from).collect();
            task(Path::new(exe), &arguments)
        };
        assert_eq!(task(r"C:\Setup\ferrosharp.exe", &[r"C:\setup.sln"]), None);
        assert_eq!(task("ferrosharp-setup (1).exe", &[]), Some(Task::Install));
        assert_eq!(
            task("ferrosharp.exe", &["--install", "--quiet"]),
            Some(Task::Install)
        );
        assert_eq!(
            task("ferrosharp.exe", &["--uninstall"]),
            Some(Task::Uninstall)
        );
    }

    #[test]
    fn installs_updates_and_removes() {
        let root = std::env::temp_dir().join(format!("ferrosharp-inst ü {}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let places = Places {
            dir: root.join("Programme").join(NAME),
            shortcut: root.join("FerroSharp.lnk"),
            key: format!(r"Software\FerroSharp-Test-{}", std::process::id()),
        };
        assert_eq!(places.installed_version(), None);
        places.install(b"eins").unwrap();
        places.install(b"zwei").unwrap();
        assert_eq!(std::fs::read(places.exe()).unwrap(), b"zwei");
        assert_eq!(std::fs::read_dir(&places.dir).unwrap().count(), 1);
        assert_eq!(
            places.installed_version().as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        assert!(std::fs::metadata(&places.shortcut).unwrap().len() > 100);

        places.unregister().unwrap();
        places.unregister().unwrap();
        assert_eq!(places.installed_version(), None);
        assert!(!places.shortcut.exists());
        // Foreign files keep the folder alive.
        std::fs::write(places.dir.join("notiz.txt"), "").unwrap();
        remove_program(&places.dir).unwrap();
        for _ in 0..80 {
            if !places.exe().exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(!places.exe().exists() && places.dir.join("notiz.txt").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
