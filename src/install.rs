//! Installs and removes the program for the current user, without needing
//! administrator rights. The setup is the program itself: it installs when its
//! file name contains "setup" or with `--install`.

use crate::setup::Setup;
use crate::update::{Version, http::wide, replace_exe};
use std::ffi::{OsStr, OsString};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::null;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_UserProgramFiles, IShellLinkW, KF_FLAG_CREATE,
    SHGetKnownFolderPath, ShellLink,
};
use windows::core::{GUID, HSTRING, Interface};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE,
};

pub const NAME: &str = "FerroSharp";
const EXE: &str = "ferrosharp.exe";
const PAGE: &str = "https://github.com/DGA06/FerroSharp";

/// Everything an installation leaves on the computer.
#[derive(Clone)]
pub struct Places {
    dir: PathBuf,
    shortcut: PathBuf,
    /// Only there if the user wants it.
    desktop: PathBuf,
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
    /// Where the program is installed, or would be by default.
    fn standard() -> Result<Self, String> {
        let shortcut = format!("{NAME}.lnk");
        let mut places = Self {
            dir: known_folder(&FOLDERID_UserProgramFiles)?.join(NAME),
            shortcut: known_folder(&FOLDERID_Programs)?.join(&shortcut),
            desktop: known_folder(&FOLDERID_Desktop)?.join(&shortcut),
            key: format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{NAME}"),
        };
        places.find();
        Ok(places)
    }

    /// Follows an installation in a folder the user chose.
    fn find(&mut self) {
        if let Some(dir) = self.value("InstallLocation").map(PathBuf::from)
            && check_folder(&dir).is_ok()
        {
            self.dir = dir;
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn is_in(&self, dir: &Path) -> bool {
        is_same(&self.dir, dir)
    }

    pub fn exe(&self) -> PathBuf {
        self.dir.join(EXE)
    }

    fn has_desktop_shortcut(&self) -> bool {
        shortcut_target(&self.desktop).is_some_and(|target| is_same(&target, &self.exe()))
    }

    /// Installs into `dir` and removes an installation somewhere else.
    pub fn install(&self, program: &[u8], dir: &Path, desktop: bool) -> Result<Self, String> {
        check_folder(dir)?;
        let new = Self {
            dir: dir.to_owned(),
            ..self.clone()
        };
        let moved = self.installed_version().is_some() && !self.is_in(dir);
        // Windows does not open a running program for writing.
        let open = |exe: &Path| std::fs::OpenOptions::new().write(true).open(exe);
        if moved && self.exe().is_file() && open(&self.exe()).is_err() {
            return Err("Bitte zuerst alle Fenster von FerroSharp schließen.".into());
        }
        check_writable(dir)?;
        replace_exe(&new.exe(), program)?;
        let shortcut = |path: &Path| {
            create_shortcut(path, &new.exe())
                .map_err(|e| format!("Die Verknüpfung {} ist fehlgeschlagen: {e}", path.display()))
        };
        shortcut(&new.shortcut)?;
        if desktop {
            shortcut(&new.desktop)?;
        } else if self.has_desktop_shortcut() || new.has_desktop_shortcut() {
            remove_shortcut(&new.desktop)?;
        }
        new.register(program.len() as u64)?;
        if moved {
            let _ = std::fs::remove_file(self.exe());
            crate::update::remove_old(&self.exe());
            // Stays if there is anything else in it.
            let _ = std::fs::remove_dir(&self.dir);
        }
        Ok(new)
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

    pub fn installed_version(&self) -> Option<String> {
        self.value("DisplayVersion")
    }

    fn value(&self, name: &str) -> Option<String> {
        let (key, name) = (wide(&self.key), wide(name));
        let mut buffer = [0u16; 2048];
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
        (error == 0).then(|| until_null(&buffer))
    }

    /// Removes all entries. The program file is removed by the caller.
    fn unregister(&self) -> Result<(), String> {
        if self.has_desktop_shortcut() {
            remove_shortcut(&self.desktop)?;
        }
        remove_shortcut(&self.shortcut)?;
        let key = wide(&self.key);
        // SAFETY: the key is null terminated and names only our own entry.
        let error = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
        if error == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check_registry(error)
    }
}

fn until_null(text: &[u16]) -> String {
    let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

/// Compares paths like Windows, which ignores case.
fn is_same(a: &Path, b: &Path) -> bool {
    let key = |path: &Path| {
        let parts = path.components().map(|c| c.as_os_str().to_string_lossy());
        parts.map(|p| p.to_lowercase()).collect::<Vec<_>>()
    };
    key(a) == key(b)
}

/// The folder to install to after the user picked `folder`: one of its own,
/// so that the program does not mix with other files.
pub fn chosen_folder(folder: &Path) -> PathBuf {
    let own = folder
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(NAME));
    if own || folder.join(EXE).is_file() {
        folder.to_owned()
    } else {
        folder.join(NAME)
    }
}

fn check_folder(dir: &Path) -> Result<(), String> {
    let invalid = |c: char| c.is_control() || "\"<>|?*".contains(c);
    // The colon after the drive letter is not part of the names.
    let names = dir
        .components()
        .skip(1)
        .map(|c| c.as_os_str().to_string_lossy());
    let valid = !dir.to_string_lossy().contains(invalid)
        && names.into_iter().all(|name| !name.contains(':'));
    if !dir.is_absolute() || !valid {
        return Err(
            r"Bitte einen vollständigen Pfad angeben, zum Beispiel D:\Programme\FerroSharp.".into(),
        );
    }
    if dir.parent().is_none() {
        return Err(
            "Bitte einen Ordner auf dem Laufwerk angeben, nicht das Laufwerk selbst.".into(),
        );
    }
    Ok(())
}

/// Creates the folder and makes sure that updates can replace the program.
fn check_writable(dir: &Path) -> Result<(), String> {
    let test = dir.join("ferrosharp.new.exe");
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&test, ""))
        .and_then(|()| std::fs::remove_file(&test))
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => format!(
                "In {} darfst du nicht schreiben. Bitte einen anderen Ordner wählen.",
                dir.display()
            ),
            _ => format!("{} kann nicht benutzt werden: {e}", dir.display()),
        })
}

fn remove_shortcut(shortcut: &Path) -> Result<(), String> {
    match std::fs::remove_file(shortcut) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!(
            "{} kann nicht gelöscht werden: {e}",
            shortcut.display()
        )),
        _ => Ok(()),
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

fn new_link() -> windows::core::Result<IShellLinkW> {
    // SAFETY: COM is initialized first. That fails if it is already
    // initialized differently, which is fine too.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
    }
}

fn create_shortcut(shortcut: &Path, exe: &Path) -> windows::core::Result<()> {
    let link = new_link()?;
    // SAFETY: all strings outlive the calls.
    unsafe {
        link.SetPath(&HSTRING::from(exe))?;
        link.SetDescription(&HSTRING::from("Leichtgewichtige IDE für C#"))?;
        link.cast::<IPersistFile>()?
            .Save(&HSTRING::from(shortcut), true)
    }
}

fn shortcut_target(shortcut: &Path) -> Option<PathBuf> {
    if !shortcut.is_file() {
        return None;
    }
    let link = new_link().ok()?;
    let mut buffer = [0u16; 2048];
    // SAFETY: the string outlives the call, the buffer knows its length.
    unsafe {
        let file = link.cast::<IPersistFile>().ok()?;
        file.Load(&HSTRING::from(shortcut), STGM_READ).ok()?;
        link.GetPath(&mut buffer, std::ptr::null_mut(), 0).ok()?;
    }
    Some(until_null(&buffer).into())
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
        && is_same(&exe, &places.exe())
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
        Task::Install => install(places, exe, arguments),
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

fn install(places: Places, setup: PathBuf, arguments: &[OsString]) -> Result<(), String> {
    let has = |name: &str| arguments.iter().any(|a| a == name);
    let folder = arguments.iter().skip_while(|a| *a != "--dir").nth(1);
    let dir = folder.map_or(places.dir.clone(), PathBuf::from);
    let desktop = has("--desktop") || (places.has_desktop_shortcut() && !has("--no-desktop"));
    if !has("--quiet") {
        return crate::setup::run(Setup::new(places, setup, &dir, desktop));
    }
    let program = std::fs::read(&setup)
        .map_err(|e| format!("{} kann nicht gelesen werden: {e}", setup.display()))?;
    places.install(&program, &dir, desktop).map(|_| ())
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
    let exe = dir.join(EXE);
    if !exe.is_file() {
        return Ok(());
    }
    // As variables, the paths may contain any character.
    let script = "/d /c \"ping -n 3 127.0.0.1 >nul & del /q \"%FERROSHARP_EXE%\" & rmdir \"%FERROSHARP_DIR%\"\"";
    Command::new("cmd")
        .raw_arg(script)
        .env("FERROSHARP_EXE", &exe)
        .env("FERROSHARP_DIR", dir)
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("{} kann nicht gelöscht werden: {e}", exe.display()))
}

/// An installation in a temporary folder that is removed after the test.
#[cfg(test)]
pub struct TestPlaces {
    pub root: PathBuf,
    pub places: Places,
}

#[cfg(test)]
impl TestPlaces {
    pub fn new(name: &str) -> Self {
        let id = format!("ferrosharp-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(&id);
        std::fs::create_dir_all(&root).unwrap();
        let places = Places {
            dir: root.join("Programme").join(NAME),
            shortcut: root.join("Startmenü.lnk"),
            desktop: root.join("Desktop.lnk"),
            key: format!(r"Software\{id}"),
        };
        Self { root, places }
    }

    pub fn has_desktop_shortcut(&self) -> bool {
        self.places.desktop.exists()
    }
}

#[cfg(test)]
impl Drop for TestPlaces {
    fn drop(&mut self) {
        let _ = self.places.unregister();
        let _ = std::fs::remove_dir_all(&self.root);
    }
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
    fn checks_folders() {
        for good in [
            r"C:\Tools\FerroSharp",
            r"\\server\share\x",
            r"d:\a & b\100% ü",
        ] {
            assert_eq!(check_folder(Path::new(good)), Ok(()), "{good}");
        }
        for bad in [
            "",
            "FerroSharp",
            r"\Tools",
            r"C:Tools",
            r"C:\",
            r"C:\a?b",
            r"C:\a:b",
        ] {
            assert!(check_folder(Path::new(bad)).is_err(), "{bad}");
        }
        let chosen = |folder: &str| chosen_folder(Path::new(folder));
        assert_eq!(chosen(r"D:\Tools"), Path::new(r"D:\Tools\FerroSharp"));
        assert_eq!(chosen(r"D:\ferrosharp"), Path::new(r"D:\ferrosharp"));
        assert!(is_same(Path::new(r"C:\A\b\"), Path::new(r"c:/a/B")));
    }

    #[test]
    fn installs_updates_moves_and_removes() {
        let test = TestPlaces::new("inst ü");
        let (root, places) = (&test.root, &test.places);
        let dir = &places.dir;
        assert_eq!(places.installed_version(), None);
        places.install(b"eins", dir, false).unwrap();
        places.install(b"zwei", dir, false).unwrap();
        assert_eq!(std::fs::read(places.exe()).unwrap(), b"zwei");
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
        let version = Some(env!("CARGO_PKG_VERSION"));
        assert_eq!(places.installed_version().as_deref(), version);
        assert_eq!(shortcut_target(&places.shortcut), Some(places.exe()));
        assert!(!places.desktop.exists());

        // The desktop shortcut comes and goes with the choice.
        places.install(b"drei", dir, true).unwrap();
        assert!(places.has_desktop_shortcut());
        places.install(b"drei", dir, false).unwrap();
        assert!(!places.desktop.exists());

        // Another folder, with characters that are special to the command prompt.
        places.install(b"vier", dir, true).unwrap();
        let other = root.join("a & b 100% (x)").join(NAME);
        let moved = places.install(b"vier", &other, true).unwrap();
        assert!(!dir.exists() && moved.exe().is_file());
        let mut found = places.clone();
        found.find();
        assert!(found.is_in(&other) && found.has_desktop_shortcut());
        assert_eq!(shortcut_target(&places.shortcut), Some(moved.exe()));

        // Someone else's shortcut of the same name is not touched.
        create_shortcut(&places.desktop, &root.join("fremd.exe")).unwrap();
        moved.unregister().unwrap();
        moved.unregister().unwrap();
        assert_eq!(places.installed_version(), None);
        assert!(!places.shortcut.exists() && places.desktop.exists());
        // Foreign files keep the folder alive.
        std::fs::write(other.join("notiz.txt"), "").unwrap();
        remove_program(&other).unwrap();
        for _ in 0..80 {
            if !moved.exe().exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(!moved.exe().exists() && other.join("notiz.txt").exists());
    }

    #[test]
    fn failures_leave_the_installation_alone() {
        let test = TestPlaces::new("fail");
        let places = &test.places;
        places.install(b"alt", &places.dir, false).unwrap();
        let file = test.root.join("datei");
        std::fs::write(&file, "").unwrap();
        assert!(places.install(b"neu", &file.join(NAME), false).is_err());
        assert!(places.install(b"neu", Path::new("relativ"), false).is_err());
        assert_eq!(std::fs::read(places.exe()).unwrap(), b"alt");
        assert!(places.is_in(Path::new(&places.value("InstallLocation").unwrap())));

        // A running program cannot be moved.
        let ping = Path::new(&std::env::var_os("SystemRoot").unwrap()).join(r"System32\PING.EXE");
        std::fs::copy(ping, places.exe()).unwrap();
        let mut running = Command::new(places.exe())
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let result = places.install(b"neu", &test.root.join("neu"), false);
        running.kill().unwrap();
        running.wait().unwrap();
        assert!(result.is_err_and(|e| e.contains("schließen")));
        assert!(!test.root.join("neu").exists());
    }
}
