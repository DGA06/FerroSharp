//! Looks for newer releases on GitHub and replaces the program with them.

use crate::i18n::{tr, trf};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

const LATEST: &str = "https://api.github.com/repos/DGA06/FerroSharp/releases/latest";
const DOWNLOADS: &str = "https://github.com/DGA06/FerroSharp/releases/download/";
const PAGES: &str = "https://github.com/DGA06/FerroSharp/releases/";
/// The setup is the program itself, see `install.rs`.
const ASSET: &str = "ferrosharp-setup.exe";
const MAX_SIZE: usize = 100 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("the package version is valid")
    }

    /// `1.2.3` or `v1.2.3`.
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut next = || parts.next()?.parse().ok();
        let version = Self([next()?, next()?, next()?]);
        parts.next().is_none().then_some(version)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    /// Web page with the release notes.
    pub page: String,
    download: String,
    sha256: String,
}

/// Other addresses can only be used by development builds.
fn latest_url() -> String {
    let custom = std::env::var("FERROSHARP_UPDATE_URL").ok();
    custom
        .filter(|_| cfg!(debug_assertions))
        .unwrap_or_else(|| LATEST.to_owned())
}

impl Release {
    /// Reads the answer of GitHub. `trusted` skips the check of the addresses.
    fn parse(json: &[u8], trusted: bool) -> Result<Self, String> {
        #[derive(serde::Deserialize)]
        struct Answer {
            tag_name: String,
            html_url: String,
            assets: Vec<Asset>,
        }
        #[derive(serde::Deserialize)]
        struct Asset {
            name: String,
            browser_download_url: String,
            digest: Option<String>,
        }
        let answer: Answer =
            serde_json::from_slice(json).map_err(|e| trf!("update.invalid_response", error = e))?;
        let version = Version::parse(&answer.tag_name)
            .ok_or_else(|| trf!("update.unknown_version", version = answer.tag_name))?;
        let asset = answer
            .assets
            .into_iter()
            .find(|a| a.name == ASSET)
            .ok_or_else(|| trf!("update.file_missing", version = version, file = ASSET))?;
        let sha256 = asset
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
            .ok_or(tr("update.checksum_missing"))?
            .to_lowercase();
        let expected =
            asset.browser_download_url.starts_with(DOWNLOADS) && answer.html_url.starts_with(PAGES);
        if !trusted && !expected {
            return Err(tr("update.untrusted_address").into());
        }
        Ok(Self {
            version,
            page: answer.html_url,
            download: asset.browser_download_url,
            sha256,
        })
    }

    /// A release that cannot be downloaded.
    #[cfg(test)]
    pub fn example() -> Self {
        Self {
            version: Version([999, 0, 0]),
            page: String::new(),
            download: "ungültig".into(),
            sha256: String::new(),
        }
    }

    fn latest(url: &str) -> Result<Option<Self>, String> {
        match http::get(url, 1 << 20)? {
            (200, body) => Self::parse(&body, url != LATEST).map(Some),
            // There is no release yet.
            (404, _) => Ok(None),
            (status, _) => Err(trf!("update.bad_status", status = status)),
        }
    }

    /// The program may have been open for days since this release was found, so
    /// this asks again. Without a usable answer the known release has to do.
    fn or_newer(self, url: &str) -> Self {
        match Self::latest(url) {
            Ok(Some(latest)) if latest.version > self.version => latest,
            _ => self,
        }
    }

    fn install(&self, exe: &Path) -> Result<(), String> {
        let bytes = match http::get(&self.download, MAX_SIZE)? {
            (200, bytes) => bytes,
            (status, _) => {
                return Err(trf!("update.download_failed", status = status));
            }
        };
        if http::sha256(&bytes)? != self.sha256 {
            return Err(tr("update.checksum_mismatch").into());
        }
        replace_exe(exe, &bytes)
    }
}

/// Writes a program file, even if it is running at the moment.
pub fn replace_exe(exe: &Path, bytes: &[u8]) -> Result<(), String> {
    let failed = |e: std::io::Error| trf!("update.cannot_replace", path = exe.display(), error = e);
    let new = exe.with_extension("new.exe");
    std::fs::write(&new, bytes).map_err(failed)?;
    // Windows allows renaming a running program, but not overwriting it.
    let old = exe.with_extension(format!("{}.old.exe", std::process::id()));
    let result = match std::fs::rename(exe, &old) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        moved => std::fs::rename(&new, exe).inspect_err(|_| {
            if moved.is_ok() {
                let _ = std::fs::rename(&old, exe);
            }
        }),
    };
    if result.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    remove_old(exe);
    result.map_err(failed)
}

/// Removes replaced versions, unless they are still running.
pub fn remove_old(exe: &Path) {
    let prefix = format!("{}.", exe.file_stem().unwrap_or_default().to_string_lossy());
    let entries = exe.parent().and_then(|dir| std::fs::read_dir(dir).ok());
    for entry in entries.into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let id = name
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(".old.exe"));
        if id.is_some_and(|id| id.parse::<u32>().is_ok()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

enum Message {
    Checked(Result<Option<Release>, String>),
    Installed(Result<PathBuf, String>),
}

/// Something the user should hear about.
#[derive(Debug, PartialEq)]
pub enum Event {
    Available(Version),
    UpToDate,
    Failed(String),
    /// The new program is in place and can be started.
    Installed(PathBuf),
}

#[derive(Default)]
pub struct Updater {
    pub available: Option<Release>,
    pub installing: bool,
    /// The user asked for the check and expects an answer.
    manual: bool,
    messages: Option<Receiver<Message>>,
}

impl Updater {
    pub fn is_busy(&self) -> bool {
        self.messages.is_some()
    }

    fn work(
        &mut self,
        notify: impl Fn() + Send + 'static,
        work: impl FnOnce() -> Message + Send + 'static,
    ) {
        let (sender, receiver) = channel();
        self.messages = Some(receiver);
        std::thread::spawn(move || {
            let _ = sender.send(work());
            notify();
        });
    }

    pub fn check(&mut self, manual: bool, notify: impl Fn() + Send + 'static) {
        self.manual |= manual;
        if !self.is_busy() {
            self.work(notify, || Message::Checked(Release::latest(&latest_url())));
        }
    }

    pub fn install(&mut self, notify: impl Fn() + Send + 'static) {
        if let Some(release) = self.available.clone()
            && !self.is_busy()
        {
            self.installing = true;
            self.work(notify, move || {
                let release = release.or_newer(&latest_url());
                let exe = std::env::current_exe().map_err(|e| e.to_string());
                Message::Installed(exe.and_then(|exe| release.install(&exe).map(|()| exe)))
            });
        }
    }

    pub fn poll(&mut self) -> Option<Event> {
        let message = self.messages.as_ref()?.try_recv().ok()?;
        self.messages = None;
        self.installing = false;
        let manual = std::mem::take(&mut self.manual);
        match message {
            Message::Checked(Ok(Some(release))) if release.version > Version::current() => {
                let version = release.version;
                self.available = Some(release);
                Some(Event::Available(version))
            }
            Message::Checked(Ok(_)) => manual.then_some(Event::UpToDate),
            // Being offline is normal and no reason to bother anyone.
            Message::Checked(Err(error)) => manual.then_some(Event::Failed(error)),
            Message::Installed(Ok(exe)) => {
                self.available = None;
                Some(Event::Installed(exe))
            }
            Message::Installed(Err(error)) => Some(Event::Failed(error)),
        }
    }
}

/// Opens a web page in the browser.
pub fn open_page(url: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let (open, url) = (http::wide("open"), http::wide(url));
        let null = std::ptr::null;
        // SAFETY: all strings are null terminated and outlive the call.
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                open.as_ptr(),
                url.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
    }
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

/// HTTP through Windows, which knows the proxy and the certificates of the
/// company network and adds nothing to the size of the program.
#[cfg(windows)]
pub mod http {
    use crate::i18n::{tr, trf};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Networking::WinHttp::*;
    use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

    struct Handle(*mut c_void);

    impl Handle {
        fn new(handle: *mut c_void) -> Result<Self, String> {
            check(!handle.is_null()).map(|()| Self(handle))
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the handle is valid, owned, and closed only here.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }

    fn check(success: bool) -> Result<(), String> {
        if success {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        let code = error.raw_os_error().unwrap_or(0);
        Err(match code as u32 {
            ERROR_WINHTTP_NAME_NOT_RESOLVED | ERROR_WINHTTP_CANNOT_CONNECT => {
                tr("update.offline").into()
            }
            ERROR_WINHTTP_TIMEOUT => tr("update.timeout").into(),
            _ => trf!("update.connection_failed", code = code),
        })
    }

    pub fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// Splits an address into encryption, host, port and path.
    pub(super) fn split(url: &str) -> Option<(bool, &str, u16, &str)> {
        let (secure, rest) = match url.strip_prefix("https://") {
            Some(rest) => (true, rest),
            None => (false, url.strip_prefix("http://")?),
        };
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = match host.split_once(':') {
            Some((host, port)) => (host, port.parse().ok()?),
            None => (host, if secure { 443 } else { 80 }),
        };
        // Unencrypted connections exist for tests only.
        ((secure || cfg!(debug_assertions)) && !host.is_empty()).then_some((
            secure,
            host,
            port,
            if path.is_empty() { "/" } else { path },
        ))
    }

    /// Returns the status and the content, following redirects.
    pub fn get(url: &str, limit: usize) -> Result<(u32, Vec<u8>), String> {
        let (secure, host, port, path) =
            split(url).ok_or_else(|| trf!("update.invalid_address", url = url))?;
        let (agent, host, path) = (wide("FerroSharp"), wide(host), wide(path));
        // SAFETY: handles are checked before use, strings are null terminated,
        // and every buffer is valid for the length passed with it.
        unsafe {
            let access = WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY;
            let session = Handle::new(WinHttpOpen(agent.as_ptr(), access, null(), null(), 0))?;
            WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000);
            let connection = Handle::new(WinHttpConnect(session.0, host.as_ptr(), port, 0))?;
            let request = Handle::new(WinHttpOpenRequest(
                connection.0,
                wide("GET").as_ptr(),
                path.as_ptr(),
                null(),
                null(),
                null(),
                if secure { WINHTTP_FLAG_SECURE } else { 0 },
            ))?;
            check(WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) != 0)?;
            check(WinHttpReceiveResponse(request.0, null_mut()) != 0)?;
            let (mut status, mut size) = (0u32, 4u32);
            check(
                WinHttpQueryHeaders(
                    request.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    null(),
                    (&raw mut status).cast(),
                    &mut size,
                    null_mut(),
                ) != 0,
            )?;
            let mut body = Vec::new();
            let mut chunk = vec![0u8; 64 << 10];
            loop {
                let mut read = 0;
                let buffer = chunk.as_mut_ptr().cast();
                check(WinHttpReadData(request.0, buffer, chunk.len() as u32, &mut read) != 0)?;
                if read == 0 {
                    return Ok((status, body));
                }
                body.extend_from_slice(&chunk[..read as usize]);
                if body.len() > limit {
                    return Err(tr("update.response_too_large").into());
                }
            }
        }
    }

    pub fn sha256(bytes: &[u8]) -> Result<String, String> {
        let mut hash = [0u8; 32];
        // SAFETY: both buffers are valid for the lengths passed.
        let status = unsafe {
            BCryptHash(
                BCRYPT_SHA256_ALG_HANDLE,
                null(),
                0,
                bytes.as_ptr(),
                bytes.len() as u32,
                hash.as_mut_ptr(),
                hash.len() as u32,
            )
        };
        if status != 0 {
            return Err(trf!(
                "update.checksum_failed",
                status = format!("{status:#x}")
            ));
        }
        Ok(hash.iter().map(|byte| format!("{byte:02x}")).collect())
    }
}

#[cfg(not(windows))]
pub mod http {
    use crate::i18n::tr;
    pub fn get(_url: &str, _limit: usize) -> Result<(u32, Vec<u8>), String> {
        Err(tr("update.windows_only").into())
    }

    pub fn sha256(_bytes: &[u8]) -> Result<String, String> {
        Err(tr("update.windows_only").into())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    #[test]
    fn versions() {
        let v = |text| Version::parse(text).unwrap();
        assert!(v("v0.10.0") > v("0.9.9") && v("1.0.0") > v("0.99.99"));
        assert_eq!(v("v1.2.3").to_string(), "1.2.3");
        for bad in ["", "1.2", "1.2.3.4", "1.2.3-beta", "x"] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    fn answer(tag: &str, download: &str, page: &str, digest: &str) -> String {
        serde_json::json!({
            "tag_name": tag, "html_url": page,
            "assets": [
                { "name": "other.zip", "browser_download_url": "x", "digest": null },
                { "name": ASSET, "browser_download_url": download, "digest": digest },
            ],
        })
        .to_string()
    }

    #[test]
    fn reads_only_expected_releases() {
        let file = format!("{DOWNLOADS}v9.0.0/{ASSET}");
        let page = format!("{PAGES}tag/v9.0.0");
        let parse = |json: String| Release::parse(json.as_bytes(), false);
        let release = parse(answer("v9.0.0", &file, &page, "sha256:AB")).unwrap();
        assert_eq!(
            (release.version, release.sha256.as_str()),
            (Version([9, 0, 0]), "ab")
        );
        assert!(
            parse(answer(
                "v9.0.0",
                "https://evil.example/x.exe",
                &page,
                "sha256:ab"
            ))
            .is_err()
        );
        assert!(parse(answer("v9.0.0", &file, "file:///c:/x.exe", "sha256:ab")).is_err());
        assert!(parse(answer("v9.0.0", &file, &page, "md5:ab")).is_err());
        assert!(parse(answer("neu", &file, &page, "sha256:ab")).is_err());
        assert!(parse("{}".into()).is_err());
    }

    #[test]
    fn splits_addresses() {
        let url = "https://github.com/a?b";
        assert_eq!(http::split(url), Some((true, "github.com", 443, "/a?b")));
        assert_eq!(http::split("http://[::1"), None);
        assert_eq!(http::split("ftp://x/"), None);
    }

    #[test]
    fn hashes() {
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(http::sha256(b"abc").unwrap(), expected);
    }

    /// Serves files over HTTP on this computer until the test ends.
    fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let first = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
                let path = first.split(' ').nth(1).unwrap();
                let file = files.iter().find(|(name, _)| *name == path);
                let (status, body) = match file {
                    Some((_, body)) => ("200 OK", body.as_slice()),
                    None => ("404 Not Found", &b""[..]),
                };
                let length = body.len();
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        address
    }

    #[test]
    fn downloads_and_replaces() {
        let program = vec![7u8; 300_000];
        let server = serve(vec![("/good", program.clone())]);
        let release = |path: &str, sha256: String| Release {
            version: Version([9, 0, 0]),
            page: String::new(),
            download: format!("{server}{path}"),
            sha256,
        };
        let dir = std::env::temp_dir().join(format!("ferrosharp-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("ferrosharp.exe");
        std::fs::write(&exe, "alt").unwrap();
        std::fs::write(dir.join("ferrosharp.123.old.exe"), "älter").unwrap();
        std::fs::write(dir.join("ferrosharp.meins.old.exe"), "fremd").unwrap();

        let hash = http::sha256(&program).unwrap();
        assert!(release("/missing", hash.clone()).install(&exe).is_err());
        assert!(release("/good", "00".into()).install(&exe).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"alt");
        release("/good", hash).install(&exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), program);
        let count = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(count, 2, "only foreign files may be left");
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(http::get(&format!("{server}/good"), 10).ok(), None);
    }

    #[test]
    fn installs_the_newest_release() {
        let offered = Release {
            version: Version([9, 0, 1]),
            page: String::new(),
            download: "offered".into(),
            sha256: String::new(),
        };
        let release = |tag| answer(tag, tag, "", "sha256:ab").into_bytes();
        let server = serve(vec![
            ("/newer", release("v9.0.2")),
            ("/same", release("v9.0.1")),
            ("/older", release("v9.0.0")),
            ("/broken", b"{}".to_vec()),
        ]);
        let chosen = |path| offered.clone().or_newer(&format!("{server}{path}"));
        assert_eq!(chosen("/newer").version, Version([9, 0, 2]));
        assert_eq!(chosen("/newer").download, "v9.0.2");
        for path in ["/same", "/older", "/broken", "/missing"] {
            assert_eq!(chosen(path), offered, "{path}");
        }
    }

    #[test]
    fn reports_only_what_matters() {
        let checked = |manual, result| {
            let mut updater = Updater::default();
            let (sender, receiver) = channel();
            sender.send(Message::Checked(result)).unwrap();
            updater.messages = Some(receiver);
            updater.manual = manual;
            let event = updater.poll();
            assert!(!updater.is_busy());
            (event, updater.available)
        };
        let release = |version| Release {
            version,
            page: String::new(),
            download: String::new(),
            sha256: String::new(),
        };
        let version = Version([999, 0, 0]);
        let newer = release(version);
        assert_eq!(
            checked(false, Ok(Some(newer.clone()))),
            (Some(Event::Available(version)), Some(newer))
        );
        let same = || Ok(Some(release(Version::current())));
        assert_eq!(checked(false, same()), (None, None));
        assert_eq!(checked(true, same()), (Some(Event::UpToDate), None));
        assert_eq!(checked(false, Err("offline".into())), (None, None));
        let failed = Some(Event::Failed("offline".into()));
        assert_eq!(checked(true, Err("offline".into())), (failed, None));
    }

    #[test]
    #[ignore = "braucht eine Internetverbindung"]
    fn github_answers() {
        let (status, body) = http::get(LATEST, 1 << 20).unwrap();
        assert!(status == 200 || status == 404, "{status}");
        assert!(body.starts_with(b"{"));
        // Redirects to another host, like the real downloads.
        let url = "https://github.com/DGA06/FerroSharp/raw/main/README.md";
        let (status, body) = http::get(url, 1 << 20).unwrap();
        assert!(status == 200 && body.starts_with(b"# FerroSharp"));
    }
}
