//! The manifest that names the native messaging host to Chrome, and whether the extension is
//! installed (ADR 0738).
//!
//! The client of the normal profile writes the manifest of the user at each start, when the
//! data folder of Chrome exists and the manifest does not already name the host of this
//! installation: after an update or a move it names the host again. macOS and Linux read it
//! from `NativeMessagingHosts` in the data folder of Chrome; Windows from the file that the
//! registry value `HKCU\Software\Google\Chrome\NativeMessagingHosts\junto.browser` names,
//! which is in the data directory of Junto. A profile chosen with `JUNTO_DATA_DIR` or
//! `--data-dir` writes nothing.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use super::{EXTENSION_IDS, HOST_NAME, HOST_PROGRAM, STOP_MARK};
use crate::paths::System;

pub const MANIFEST_FILE: &str = "junto.browser.json";
pub const REGISTRY_KEY: &str = r"Software\Google\Chrome\NativeMessagingHosts\junto.browser";
/// The folder of the data directory into which an AppImage copies its host: the mount
/// path of an AppImage changes at each start.
pub const HOST_FOLDER: &str = "browser-host";

/// The data folder of Chrome of the user, whether it exists or not.
pub fn chrome_data(system: System, variable: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let absolute = |name: &str| {
        variable(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() || system != System::current())
    };
    match system {
        System::MacOs => absolute("HOME").map(|home| {
            home.join("Library")
                .join("Application Support")
                .join("Google")
                .join("Chrome")
        }),
        System::Windows => absolute("LOCALAPPDATA")
            .map(|local| local.join("Google").join("Chrome").join("User Data")),
        System::Linux => absolute("XDG_CONFIG_HOME")
            .or_else(|| absolute("HOME").map(|home| home.join(".config")))
            .map(|config| config.join("google-chrome")),
    }
}

/// The file of the manifest that Chrome of the user reads.
pub fn manifest_file(system: System, chrome_data: &Path, data_dir: &Path) -> PathBuf {
    match system {
        System::Windows => data_dir.join(MANIFEST_FILE),
        System::MacOs | System::Linux => {
            chrome_data.join("NativeMessagingHosts").join(MANIFEST_FILE)
        }
    }
}

/// The manifest of the host at `host`.
pub fn manifest(host: &Path) -> String {
    let manifest = serde_json::json!({
        "name": HOST_NAME,
        "description": "Junto: the share of a Chrome tab in a call",
        "path": host.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": EXTENSION_IDS
            .iter()
            .map(|id| format!("chrome-extension://{id}/"))
            .collect::<Vec<_>>(),
    });
    let mut text = serde_json::to_string_pretty(&manifest).unwrap_or_default();
    text.push('\n');
    text
}

/// The registry value of Windows that names the manifest. Other systems have none.
pub trait Registration {
    fn registered(&self) -> io::Result<Option<String>>;
    fn register(&self, manifest: &Path) -> io::Result<()>;
    fn unregister(&self) -> io::Result<()>;
}

/// macOS and Linux: Chrome reads the folder.
pub struct NoRegistration;

impl Registration for NoRegistration {
    fn registered(&self) -> io::Result<Option<String>> {
        Ok(None)
    }
    fn register(&self, _manifest: &Path) -> io::Result<()> {
        Ok(())
    }
    fn unregister(&self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
pub struct WindowsRegistration;

#[cfg(windows)]
impl Registration for WindowsRegistration {
    fn registered(&self) -> io::Result<Option<String>> {
        // `HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)`.
        const NOT_FOUND: i32 = 0x8007_0002_u32 as i32;
        match windows_registry::CURRENT_USER
            .options()
            .read()
            .open(REGISTRY_KEY)
        {
            Ok(key) => Ok(key.get_string("").ok()),
            Err(failure) if failure.code().0 == NOT_FOUND => Ok(None),
            Err(failure) => Err(io::Error::other(failure.to_string())),
        }
    }
    fn register(&self, manifest: &Path) -> io::Result<()> {
        windows_registry::CURRENT_USER
            .create(REGISTRY_KEY)
            .and_then(|key| key.set_string("", manifest.to_string_lossy().as_ref()))
            .map_err(|failure| io::Error::other(failure.to_string()))
    }
    fn unregister(&self) -> io::Result<()> {
        const NOT_FOUND: i32 = 0x8007_0002_u32 as i32;
        match windows_registry::CURRENT_USER.remove_tree(REGISTRY_KEY) {
            Ok(()) => Ok(()),
            Err(failure) if failure.code().0 == NOT_FOUND => Ok(()),
            Err(failure) => Err(io::Error::other(failure.to_string())),
        }
    }
}

/// The registration of this system.
pub fn system_registration() -> Box<dyn Registration> {
    #[cfg(windows)]
    {
        Box::new(WindowsRegistration)
    }
    #[cfg(not(windows))]
    {
        Box::new(NoRegistration)
    }
}

/// Where the manifest goes and which host it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub system: System,
    /// The data directory of the client that starts.
    pub data_dir: PathBuf,
    /// The data directory of the normal profile of the user.
    pub normal_data_dir: Option<PathBuf>,
    pub chrome_data: Option<PathBuf>,
    /// The host of this installation.
    pub host: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    /// The manifest or the registry value was written.
    Written(PathBuf),
    /// The manifest already named this host.
    Unchanged(PathBuf),
    /// The client runs another profile than the normal one.
    OtherProfile,
    /// The data folder of Chrome does not exist.
    NoChrome,
    /// The installation has no host program.
    NoHost,
}

fn write_replacing(path: &Path, text: &str) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "a manifest without a folder")
    })?;
    std::fs::create_dir_all(parent)?;
    let suffix = getrandom::u64().map_err(|_| io::Error::other("no random bytes"))?;
    let temporary = parent.join(format!(".{MANIFEST_FILE}.{suffix:016x}.tmp"));
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

/// Writes the manifest of the host for Chrome of the user (module documentation).
pub fn install(placement: &Placement, registration: &dyn Registration) -> io::Result<Installed> {
    if placement.normal_data_dir.as_deref() != Some(placement.data_dir.as_path()) {
        return Ok(Installed::OtherProfile);
    }
    let Some(chrome_data) = placement
        .chrome_data
        .as_deref()
        .filter(|data| data.is_dir())
    else {
        return Ok(Installed::NoChrome);
    };
    if !placement.host.is_file() {
        return Ok(Installed::NoHost);
    }
    // A removal of Windows that did not end left its mark.
    if placement.system == System::Windows {
        match std::fs::remove_file(placement.host.with_file_name(STOP_MARK)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    let file = manifest_file(placement.system, chrome_data, &placement.data_dir);
    let text = manifest(&placement.host);
    let mut written = false;
    if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
        write_replacing(&file, &text)?;
        written = true;
    }
    if placement.system == System::Windows
        && registration.registered()?.as_deref() != Some(file.to_string_lossy().as_ref())
    {
        registration.register(&file)?;
        written = true;
    }
    Ok(if written {
        Installed::Written(file)
    } else {
        Installed::Unchanged(file)
    })
}

/// Removes the manifest and the registry value: the uninstaller of Windows.
pub fn remove(file: &Path, registration: &dyn Registration) -> io::Result<()> {
    registration.unregister()?;
    match std::fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The host program of an installation whose client program is `program`. An AppImage
/// (`appimage`) copies its host into the data directory, whose path stays.
pub fn host_of(program: &Path, appimage: bool, data_dir: &Path) -> io::Result<PathBuf> {
    let installed = program
        .parent()
        .map(|folder| folder.join(HOST_PROGRAM))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a program without a folder"))?;
    if !appimage {
        return Ok(installed);
    }
    let folder = data_dir.join(HOST_FOLDER);
    let copy = folder.join(HOST_PROGRAM);
    let bytes = std::fs::read(&installed)?;
    if std::fs::read(&copy).ok().as_deref() != Some(bytes.as_slice()) {
        std::fs::create_dir_all(&folder)?;
        let temporary = folder.join(format!(".{HOST_PROGRAM}.tmp"));
        std::fs::write(&temporary, &bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o700))?;
        }
        std::fs::rename(&temporary, &copy)?;
    }
    Ok(copy)
}

/// Whether a profile of Chrome in `chrome_data` (`Default`, `Profile 1`, ...) has the folder
/// of the extension. Only the existence of that folder is read, nothing inside it.
pub fn extension_installed(chrome_data: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(chrome_data) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        (name == "Default" || name.starts_with("Profile "))
            && EXTENSION_IDS
                .iter()
                .any(|id| entry.path().join("Extensions").join(id).is_dir())
    })
}

/// Names the host of this installation to Chrome of the user, for the client of the data
/// directory `data_dir` (module documentation).
pub fn install_for_this_user(data_dir: &Path) -> io::Result<Installed> {
    let system = System::current();
    let normal = crate::paths::normal_data_dir_of_this_user().ok();
    if normal.as_deref() != Some(data_dir) {
        return Ok(Installed::OtherProfile);
    }
    let program = std::env::current_exe()?;
    let appimage = system == System::Linux && std::env::var_os("APPIMAGE").is_some();
    let placement = Placement {
        system,
        data_dir: data_dir.to_owned(),
        normal_data_dir: normal,
        chrome_data: chrome_data(system, |name| std::env::var_os(name)),
        host: host_of(&program, appimage, data_dir)?,
    };
    install(&placement, system_registration().as_ref())
}
