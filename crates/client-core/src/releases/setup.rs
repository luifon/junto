//! The Windows setup program (ADR 0728): its file, which is the program `junto-installer`
//! followed by the compressed archive of the Windows folder, and the installation and the
//! removal of Junto for one account without administrator rights. The decisions are portable;
//! the operations of Windows are behind [`SetupSystem`].

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::compression::{Decompressor, compress};
use super::{Error, archive, install};
use crate::browser::STOP_MARK;
use crate::updates::Version;

/// The end of a setup program: the length of the compressed archive (eight bytes,
/// big-endian), its SHA-256, and this mark.
const MARK: &[u8; 16] = b"JUNTO-SETUP-2\0\0\0";
const TRAILER: u64 = 8 + 32 + 16;

/// The name of the installed folder and of the program in it (ADR 0755).
pub const FOLDER: &str = "Junto";
pub const PROGRAM: &str = "junto.exe";
/// The uninstall program of the package: `junto-installer` without an archive.
pub const UNINSTALLER: &str = "uninstall.exe";
/// The Start menu entry.
pub const SHORTCUT: &str = "Junto.lnk";

/// Writes a setup program: `installer`, then the compressed archive of the folder `Junto` of
/// `package`, then the trailer. `output` must not exist.
pub fn write(installer: &Path, package: &Path, output: &Path) -> Result<(), Error> {
    let stub = fs::read(installer)?;
    if find_trailer(&stub).is_some() {
        return Err(Error::Invalid("the installer already holds an archive"));
    }
    install::verify_source(
        &super::Target::new("windows", "directory", "x86_64")?,
        package,
        described(&package.join(FOLDER))?,
    )?;
    let mut archive = Vec::new();
    archive::pack(package, &mut archive)?;
    let compressed = compress(&archive)?;
    let mut restored = Vec::new();
    let mut decompressor = Decompressor::new(&compressed);
    decompressor.read_to_end(&mut restored)?;
    decompressor.finish()?;
    if restored != archive {
        return Err(Error::Invalid("the compressed archive differs"));
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    let written = (|| -> std::io::Result<()> {
        file.write_all(&stub)?;
        file.write_all(&compressed)?;
        file.write_all(&(compressed.len() as u64).to_be_bytes())?;
        file.write_all(&Sha256::digest(&compressed))?;
        file.write_all(MARK)?;
        file.sync_all()
    })();
    if let Err(error) = written {
        drop(file);
        let _ = fs::remove_file(output);
        return Err(error.into());
    }
    Ok(())
}

fn find_trailer(bytes: &[u8]) -> Option<(u64, [u8; 32])> {
    let end = bytes.len().checked_sub(TRAILER as usize)?;
    let trailer = &bytes[end..];
    if &trailer[40..] != MARK {
        return None;
    }
    let mut length = [0; 8];
    length.copy_from_slice(&trailer[..8]);
    let mut digest = [0; 32];
    digest.copy_from_slice(&trailer[8..40]);
    Some((u64::from_be_bytes(length), digest))
}

/// The compressed archive that a setup program holds, after the check of its length and
/// SHA-256: a download that ended early or changed is refused before anything is written.
pub fn payload(setup: &Path) -> Result<Vec<u8>, Error> {
    let mut file = File::open(setup)?;
    let size = file.metadata()?.len();
    if size < TRAILER {
        return Err(Error::Invalid("the setup program holds no archive"));
    }
    file.seek(SeekFrom::Start(size - TRAILER))?;
    let mut trailer = vec![0; TRAILER as usize];
    file.read_exact(&mut trailer)?;
    let (length, digest) =
        find_trailer(&trailer).ok_or(Error::Invalid("the setup program holds no archive"))?;
    if length > super::MAX_ARCHIVE || length > size - TRAILER {
        return Err(Error::Invalid("archive size"));
    }
    file.seek(SeekFrom::Start(size - TRAILER - length))?;
    let mut archive = vec![0; length as usize];
    file.read_exact(&mut archive)?;
    if Sha256::digest(&archive).as_slice() != digest {
        return Err(Error::Invalid(
            "the archive of the setup program is damaged",
        ));
    }
    Ok(archive)
}

/// Whether a program file is a setup program, which holds an archive.
pub fn holds_payload(program: &Path) -> bool {
    let read = || -> std::io::Result<bool> {
        let mut file = File::open(program)?;
        let size = file.metadata()?.len();
        if size < TRAILER {
            return Ok(false);
        }
        file.seek(SeekFrom::Start(size - TRAILER))?;
        let mut trailer = vec![0; TRAILER as usize];
        file.read_exact(&mut trailer)?;
        Ok(find_trailer(&trailer).is_some())
    };
    read().unwrap_or(false)
}

fn described(folder: &Path) -> Result<Version, Error> {
    #[derive(serde::Deserialize)]
    struct Description {
        format: u32,
        version: String,
        system: String,
        package: String,
        architecture: String,
    }
    let bytes = fs::read(folder.join(install::DESCRIPTION))?;
    let description: Description = serde_json::from_slice(&bytes)?;
    if description.format != 1
        || description.system != "windows"
        || description.package != "directory"
        || description.architecture != "x86_64"
    {
        return Err(Error::Invalid("package description"));
    }
    Version::parse(&description.version).map_err(|_| Error::Invalid("package description"))
}

/// The places of an installation for one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    /// The folder of the program: `%LOCALAPPDATA%\Programs\Junto` for the setup program.
    pub folder: PathBuf,
    /// The data directory, `%LOCALAPPDATA%\Junto` (ADR 0710).
    pub data: PathBuf,
    /// `%APPDATA%\Microsoft\Windows\Start Menu\Programs`.
    pub start_menu: PathBuf,
}

impl Places {
    /// The places of the account from `LOCALAPPDATA` and `APPDATA`.
    pub fn of_account(local: &Path, roaming: &Path) -> Self {
        Self::of_folder(&local.join("Programs").join(FOLDER), local, roaming)
    }

    /// The places of the installation in `folder`, where a person extracted the ZIP file or
    /// the setup program installed it.
    pub fn of_folder(folder: &Path, local: &Path, roaming: &Path) -> Self {
        Self {
            folder: folder.to_owned(),
            data: local.join("Junto"),
            start_menu: ["Microsoft", "Windows", "Start Menu", "Programs"]
                .iter()
                .fold(roaming.to_owned(), |path, part| path.join(part)),
        }
    }

    pub fn folder(&self) -> PathBuf {
        self.folder.clone()
    }

    /// The folder that holds the folder of the program.
    pub fn programs(&self) -> PathBuf {
        self.folder
            .parent()
            .map_or_else(|| self.folder.clone(), Path::to_owned)
    }

    pub fn program(&self) -> PathBuf {
        self.folder.join(PROGRAM)
    }

    /// The directory of the updates of the folder: `.<name>.junto-update` beside it
    /// (ADR 0726).
    pub fn updates(&self) -> PathBuf {
        let name = self
            .folder
            .file_name()
            .map_or_else(|| FOLDER.into(), |name| name.to_string_lossy().into_owned());
        self.programs()
            .join(format!(".{name}{}", install::UPDATE_DIRECTORY))
    }

    pub fn shortcut(&self) -> PathBuf {
        self.start_menu.join(SHORTCUT)
    }

    /// The installed version, when the folder holds a description of the Windows folder.
    pub fn installed(&self) -> Option<Version> {
        described(&self.folder()).ok()
    }
}

/// The entry of the list of installed programs of the account, below
/// `Software\Microsoft\Windows\CurrentVersion\Uninstall\Junto` of `HKEY_CURRENT_USER`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallEntry {
    pub strings: Vec<(&'static str, String)>,
    pub numbers: Vec<(&'static str, u32)>,
}

/// The key of the entry below `HKEY_CURRENT_USER`.
pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Junto";

/// The values of the entry of an installation of `version` whose files take `bytes`.
pub fn uninstall_entry(places: &Places, version: Version, bytes: u64) -> UninstallEntry {
    let folder = places.folder();
    let uninstaller = folder.join(UNINSTALLER);
    UninstallEntry {
        strings: vec![
            ("DisplayName", "Junto".to_owned()),
            ("DisplayVersion", version.to_string()),
            ("Publisher", "Junto".to_owned()),
            (
                "DisplayIcon",
                format!("{},0", folder.join(PROGRAM).display()),
            ),
            ("InstallLocation", folder.display().to_string()),
            (
                "UninstallString",
                format!("\"{}\" --uninstall", uninstaller.display()),
            ),
            (
                "QuietUninstallString",
                format!("\"{}\" --uninstall --quiet", uninstaller.display()),
            ),
        ],
        numbers: vec![
            ("NoModify", 1),
            ("NoRepair", 1),
            (
                "EstimatedSize",
                u32::try_from(bytes.div_ceil(1024)).unwrap_or(u32::MAX),
            ),
        ],
    }
}

/// The operations of Windows that an installation and a removal use.
pub trait SetupSystem {
    fn write_uninstall_entry(&self, entry: &UninstallEntry) -> std::io::Result<()>;
    /// The folder that the entry of the installed programs names, when the entry exists.
    fn uninstall_entry_location(&self) -> std::io::Result<Option<PathBuf>>;
    fn remove_uninstall_entry(&self) -> std::io::Result<()>;
    /// A shortcut at `link` that starts `target` and names the application identifier of
    /// the notifications and the taskbar (ADR 0755).
    fn create_shortcut(&self, link: &Path, target: &Path) -> std::io::Result<()>;
    /// Removes the key of the identity of the notifications (ADR 0742).
    fn unregister_notifications(&self) -> std::io::Result<()>;
    fn unregister_startup(&self, program: &Path) -> std::io::Result<()>;
    fn register_scheme(&self, program: &Path) -> std::io::Result<()>;
    fn unregister_scheme(&self, program: &Path) -> std::io::Result<()>;
    /// Removes the registry value that names `manifest`, the manifest of the host of the
    /// browser extension (ADR 0738). A value that names another file is kept.
    fn unregister_browser_host(&self, manifest: &Path) -> std::io::Result<()>;
    /// Waits, at most `limit`, until no host of the browser extension runs from a program file
    /// below one of `folders`. False when one still runs.
    fn wait_for_browser_hosts(&self, folders: &[PathBuf], limit: Duration) -> bool;
}

/// Whether the manifest of the host of the browser extension at `manifest` names a host in
/// `folder`.
fn names_a_host_in(manifest: &Path, folder: &Path) -> bool {
    let Ok(text) = fs::read_to_string(manifest) else {
        return false;
    };
    let Some(host) = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|value| {
            value
                .get("path")
                .and_then(|path| path.as_str())
                .map(PathBuf::from)
        })
    else {
        return false;
    };
    host.parent()
        .and_then(|parent| parent.canonicalize().ok())
        .zip(folder.canonicalize().ok())
        .is_some_and(|(parent, folder)| parent == folder)
}

/// What an installation did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub version: Version,
    /// The version that it replaced.
    pub replaced: Option<Version>,
}

/// The total size of the files below a directory.
fn size_of(directory: &Path) -> u64 {
    fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => size_of(&entry.path()),
            Ok(_) => entry.metadata().map(|data| data.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

/// Installs the compressed archive of a setup program for the account: the folder `Junto` in
/// `programs`, replaced entry by entry when it exists, as an update replaces it (ADR 0755),
/// the Start menu entry and the entry of the list of installed programs. A newer installed
/// version is kept unless `allow_older` is set.
pub fn install(
    compressed: &[u8],
    places: &Places,
    allow_older: bool,
    system: &impl SetupSystem,
) -> Result<Installed, Error> {
    install_with(
        compressed,
        places,
        allow_older,
        system,
        super::windows::exchange_entries,
    )
}

fn install_with(
    compressed: &[u8],
    places: &Places,
    allow_older: bool,
    system: &impl SetupSystem,
    exchange: impl FnOnce(&Path, &Path) -> Result<(), Error>,
) -> Result<Installed, Error> {
    fs::create_dir_all(places.programs())?;
    let updates = places.updates();
    if !updates.is_dir() {
        super::create_private_directory(&updates)?;
    }
    let lock = updates_lock(&updates)?;
    let stage = updates.join(install::random_name("stage-")?);
    unpack(compressed, &stage)?;
    let result = install_from(&stage, places, allow_older, system, exchange);
    if matches!(result, Err(Error::ExchangeIncomplete)) {
        return Err(Error::SetupIncomplete(stage));
    }
    finish(&updates, &stage);
    drop(lock);
    result
}

/// Extracts the compressed archive into the new directory `stage`. Errors remove it.
fn unpack(compressed: &[u8], stage: &Path) -> Result<(), Error> {
    let mut decompressor = Decompressor::new(compressed);
    archive::unpack(&mut decompressor, stage)?;
    let finished = decompressor.finish();
    if finished.is_err() {
        let _ = fs::remove_dir_all(stage);
    }
    finished
}

fn install_from(
    stage: &Path,
    places: &Places,
    allow_older: bool,
    system: &impl SetupSystem,
    exchange: impl FnOnce(&Path, &Path) -> Result<(), Error>,
) -> Result<Installed, Error> {
    let candidate = stage.join(FOLDER);
    let version = described(&candidate)?;
    let entries = fs::read_dir(stage)?.count();
    if entries != 1 {
        return Err(Error::Invalid("package contents"));
    }
    archive::verify_modes(&candidate)?;
    let folder = places.folder();
    let replaced = places.installed();
    if let Some(installed) = replaced
        && installed > version
        && !allow_older
    {
        return Err(Error::Invalid("a newer version of Junto is installed"));
    }
    if fs::symlink_metadata(&folder).is_ok() {
        exchange(&folder, &candidate)?;
    } else {
        fs::rename(&candidate, &folder)?;
    }
    system.create_shortcut(&places.shortcut(), &places.program())?;
    system.register_scheme(&places.program())?;
    system.write_uninstall_entry(&uninstall_entry(places, version, size_of(&folder)))?;
    Ok(Installed { version, replaced })
}

fn updates_lock(updates: &Path) -> Result<File, Error> {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(updates.join("lock"))
        .map_err(|_| Error::Locked)?;
    file.try_lock().map_err(|_| Error::Locked)?;
    Ok(file)
}

/// Removes a staging directory, as an update does: a running program that the setup
/// replaced keeps it, and a mark lets the next update remove it (ADR 0726).
fn finish(updates: &Path, stage: &Path) {
    let Some(name) = stage.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    let mark = updates.join(format!("finished-{name}"));
    if fs::write(&mark, b"").is_ok() && fs::remove_dir_all(stage).is_ok() {
        let _ = fs::remove_file(mark);
    }
}

/// Refuses removal unless the folder holds a complete Windows installation.
pub fn validate_removal(places: &Places) -> std::io::Result<()> {
    let invalid = || std::io::Error::other("this folder is not a Junto Windows installation");
    let folder = &places.folder;
    if !fs::symlink_metadata(folder)?.is_dir() || described(folder).is_err() {
        return Err(invalid());
    }
    for name in [
        PROGRAM,
        UNINSTALLER,
        "junto-recover.exe",
        install::DESCRIPTION,
    ] {
        if !fs::symlink_metadata(folder.join(name))?.is_file() {
            return Err(invalid());
        }
    }
    Ok(())
}

/// Makes the hosts of the browser extension of this installation end before its removal, at
/// most in `limit` (ADR 0738): Chrome keeps a host running after Junto quit, and Windows does
/// not delete a running program. The manifest and its registry value are removed first, so
/// that Chrome starts no further host, then the mark makes each host end, also one of a
/// replaced version, which runs from the update directory. False when a host still runs; no
/// file of the installation is removed.
pub fn stop_browser_hosts(
    places: &Places,
    system: &impl SetupSystem,
    limit: Duration,
) -> std::io::Result<bool> {
    validate_removal(places)?;
    unregister_browser_host(places, system)?;
    fs::write(places.folder.join(STOP_MARK), b"")?;
    Ok(system.wait_for_browser_hosts(&[places.folder(), places.updates()], limit))
}

/// The removal does not take place: a host of this installation can start again. The next
/// start of Junto names it to Chrome again.
pub fn keep_browser_hosts(places: &Places) -> std::io::Result<()> {
    absent(fs::remove_file(places.folder.join(STOP_MARK)))
}

fn absent(result: std::io::Result<()>) -> std::io::Result<()> {
    match result {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Removes the manifest of the host of the browser extension and its registry value when the
/// manifest names the host of this folder.
fn unregister_browser_host(places: &Places, system: &impl SetupSystem) -> std::io::Result<()> {
    let manifest = places.data.join(crate::browser::install::MANIFEST_FILE);
    if !names_a_host_in(&manifest, &places.folder()) {
        return Ok(());
    }
    let unregistered = system.unregister_browser_host(&manifest);
    absent(fs::remove_file(&manifest)).and(unregistered)
}

/// Removes Junto from the account: the registration of its notifications, the folder and
/// the directory of its updates, and with `remove_data` the data directory. The Start menu
/// entry and the entry of the list of installed programs are removed when the entry names
/// this folder: a copy that a person extracted elsewhere does not remove those of an
/// installation of the setup program. The manifest of the host of the browser extension and
/// its registry value are removed when the manifest names the host of this folder; the caller
/// has made its hosts end ([`stop_browser_hosts`]). Each part is tried; the first failure is
/// returned after the others.
pub fn uninstall(
    places: &Places,
    remove_data: bool,
    system: &impl SetupSystem,
) -> std::io::Result<()> {
    validate_removal(places)?;
    let same = |named: &Path| {
        named
            .canonicalize()
            .ok()
            .zip(places.folder.canonicalize().ok())
            .is_some_and(|(named, folder)| named == folder)
    };
    let owned = system
        .uninstall_entry_location()
        .map(|location| location.as_deref().is_some_and(same));
    let mut results = vec![
        system.unregister_notifications(),
        system.unregister_startup(&places.program()),
        system.unregister_scheme(&places.program()),
    ];
    results.push(unregister_browser_host(places, system));
    match owned {
        Ok(true) => {
            results.push(absent(fs::remove_file(places.shortcut())));
            results.push(system.remove_uninstall_entry());
        }
        Ok(false) => {}
        Err(error) => results.push(Err(error)),
    }
    results.push(absent(fs::remove_dir_all(places.folder())));
    results.push(absent(fs::remove_dir_all(places.updates())));
    if remove_data {
        results.push(absent(fs::remove_dir_all(&places.data)));
    }
    results.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Unused;
    impl SetupSystem for Unused {
        fn write_uninstall_entry(&self, _: &UninstallEntry) -> std::io::Result<()> {
            panic!("unexpected registration")
        }
        fn uninstall_entry_location(&self) -> std::io::Result<Option<PathBuf>> {
            panic!("unexpected registration")
        }
        fn remove_uninstall_entry(&self) -> std::io::Result<()> {
            panic!("unexpected registration")
        }
        fn create_shortcut(&self, _: &Path, _: &Path) -> std::io::Result<()> {
            panic!("unexpected shortcut")
        }
        fn unregister_notifications(&self) -> std::io::Result<()> {
            panic!("unexpected registration")
        }
        fn register_scheme(&self, _: &Path) -> std::io::Result<()> {
            Ok(())
        }
        fn unregister_scheme(&self, _: &Path) -> std::io::Result<()> {
            Ok(())
        }
        fn unregister_startup(&self, _: &Path) -> std::io::Result<()> {
            panic!("unexpected registration")
        }
        fn unregister_browser_host(&self, _: &Path) -> std::io::Result<()> {
            panic!("unexpected registration")
        }
        fn wait_for_browser_hosts(&self, _: &[PathBuf], _: Duration) -> bool {
            panic!("unexpected wait")
        }
    }

    #[test]
    fn incomplete_setup_restoration_keeps_the_only_old_files_without_a_finished_marker()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let places = Places::of_account(root.path(), &root.path().join("Roaming"));
        fs::create_dir_all(places.folder())?;
        fs::write(places.folder().join("old.txt"), b"old installation")?;
        let package = root.path().join("package");
        fs::create_dir_all(package.join(FOLDER))?;
        fs::write(package.join(FOLDER).join(install::DESCRIPTION),
            br#"{"format":1,"version":"0.1.0","system":"windows","package":"directory","architecture":"x86_64"}"#)?;
        let mut bytes = Vec::new();
        archive::pack(&package, &mut bytes)?;
        let result = install_with(
            &compress(&bytes)?,
            &places,
            false,
            &Unused,
            |application, candidate| {
                super::super::windows::exchange_entries_with(application, candidate, |from, to| {
                    if from.parent() == Some(application) {
                        fs::rename(from, to)
                    } else {
                        Err(std::io::Error::other("replacement and restoration refused"))
                    }
                })
            },
        );
        let error = result.err().ok_or("replacement succeeded")?;
        let entries = fs::read_dir(places.updates())?.collect::<Result<Vec<_>, _>>()?;
        assert!(
            !entries
                .iter()
                .any(|entry| entry.file_name().to_string_lossy().starts_with("finished-"))
        );
        let stage = entries
            .iter()
            .find(|entry| entry.file_name().to_string_lossy().starts_with("stage-"))
            .ok_or("the only old files were deleted")?
            .path();
        assert_eq!(
            fs::read(stage.join("Junto.replaced/old.txt"))?,
            b"old installation"
        );
        assert!(error.to_string().contains(&stage.display().to_string()));
        Ok(())
    }

    /// The header of an archive entry that declares `size` bytes of content.
    fn header(name: &str, size: u64) -> Vec<u8> {
        let mut bytes = (name.len() as u16).to_be_bytes().to_vec();
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(&size.to_be_bytes());
        bytes
    }

    /// The part of a header that the reader has when it checks the name.
    fn name_only(name: &str) -> Vec<u8> {
        header(name, 0)[..2 + name.len()].to_vec()
    }

    /// Every path below a directory, with the content of the files.
    fn tree(directory: &Path) -> std::io::Result<Vec<(PathBuf, Option<Vec<u8>>)>> {
        let mut found = Vec::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                found.push((path.clone(), None));
                found.extend(tree(&path)?);
            } else {
                found.push((path.clone(), Some(fs::read(&path)?)));
            }
        }
        found.sort();
        Ok(found)
    }

    #[test]
    fn a_compressed_archive_beyond_the_limits_is_refused_at_the_header_that_shows_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let places = Places::of_account(&root.path().join("Local"), &root.path().join("Roaming"));
        fs::create_dir_all(places.folder())?;
        fs::write(places.program(), b"installed program")?;
        fs::write(places.folder().join(install::DESCRIPTION),
            br#"{"format":1,"version":"0.1.0","system":"windows","package":"directory","architecture":"x86_64"}"#)?;
        super::super::create_private_directory(&places.updates())?;
        fs::write(places.updates().join("lock"), b"")?;
        let before = tree(root.path())?;

        // Every archive starts with a valid file, so that a refusal has something to remove.
        let mut start = b"JUNTO-ARCHIVE-1\n".to_vec();
        start.extend(header("Junto/junto.exe", 11));
        start.extend_from_slice(b"new program");
        let mut many = start.clone();
        for index in 1..10_000 {
            many.extend(header(&format!("Junto/{index}"), 0));
        }
        // Each case: the bytes up to the header, the part of the header that shows the
        // refusal, the rest of the entry, and the error.
        let absolute = root.path().join("escaped.txt").display().to_string();
        let escape = b"\0\0\0\0\0\0\0\0\x07escaped".to_vec();
        let max = super::super::MAX_ARCHIVE;
        let mut cases = vec![
            (
                "an oversized file",
                &start,
                header("Junto/large", max + 1),
                Vec::new(),
                "archive size",
            ),
            (
                "files that are oversized together",
                &start,
                header("Junto/large", max - 10),
                Vec::new(),
                "archive size",
            ),
            (
                "too many entries",
                &many,
                name_only("Junto/10000"),
                header("", 0)[2..].to_vec(),
                "archive path",
            ),
        ];
        for name in [
            "../escaped.txt",
            "Junto/../../../../../escaped.txt",
            "Junto\\..\\..\\escaped.txt",
            absolute.as_str(),
        ] {
            cases.push((
                "an escaping name",
                &start,
                name_only(name),
                escape.clone(),
                "archive path",
            ));
        }
        let filler = vec![0; 1024 * 1024];
        for (case, start, shown, rest, message) in cases {
            let mut archive = [start.as_slice(), &shown, &rest].concat();
            let refused_at = (start.len() + shown.len()) as u64;
            archive.extend(header("Junto/filler", filler.len() as u64));
            archive.extend_from_slice(&filler);
            archive.extend_from_slice(&0u16.to_be_bytes());
            let compressed = compress(&archive)?;
            assert!(compressed.len() < archive.len() / 10, "{case}");

            super::super::compression::DECODED.set(0);
            let result = install(&compressed, &places, true, &Unused);
            assert!(
                matches!(&result, Err(Error::Invalid(error)) if *error == message),
                "{case}: {result:?}"
            );
            let decoded = super::super::compression::DECODED.get();
            assert_eq!(decoded, refused_at, "{case}: bytes decoded at the refusal");
            assert!(tree(root.path())? == before, "{case} changed a file");
        }
        Ok(())
    }
}
