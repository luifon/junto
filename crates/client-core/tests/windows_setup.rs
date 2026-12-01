//! The Windows setup program on every system (ADR 0728): its file, the installation for one
//! account, a second installation over the first, and the removal. The operations of
//! Windows are replaced by a system that records them.

#![allow(clippy::unwrap_used)]

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use junto_client_core::releases;
use junto_client_core::releases::setup::{self, Places, SetupSystem, UninstallEntry};
use junto_client_core::updates::Version;
use sha2::{Digest, Sha256};

#[derive(Default)]
struct Recorded {
    entry: RefCell<Option<UninstallEntry>>,
    shortcuts: RefCell<Vec<(PathBuf, PathBuf)>>,
    unregistered: RefCell<u32>,
    startup: RefCell<Option<PathBuf>>,
    scheme: RefCell<Option<PathBuf>>,
    browser_host: RefCell<Option<PathBuf>>,
    hosts: RefCell<Vec<Child>>,
}

impl Drop for Recorded {
    fn drop(&mut self) {
        for mut host in self.hosts.take() {
            let _ = host.kill();
            let _ = host.wait();
        }
    }
}

impl SetupSystem for Recorded {
    fn register_scheme(&self, program: &Path) -> std::io::Result<()> {
        *self.scheme.borrow_mut() = Some(program.to_owned());
        Ok(())
    }
    fn unregister_scheme(&self, program: &Path) -> std::io::Result<()> {
        if self.scheme.borrow().as_deref() == Some(program) {
            self.scheme.borrow_mut().take();
        }
        Ok(())
    }

    fn write_uninstall_entry(&self, entry: &UninstallEntry) -> std::io::Result<()> {
        *self.entry.borrow_mut() = Some(entry.clone());
        Ok(())
    }
    fn uninstall_entry_location(&self) -> std::io::Result<Option<PathBuf>> {
        Ok(self.entry.borrow().as_ref().and_then(|entry| {
            entry
                .strings
                .iter()
                .find(|(name, _)| *name == "InstallLocation")
                .map(|(_, value)| PathBuf::from(value))
        }))
    }
    fn remove_uninstall_entry(&self) -> std::io::Result<()> {
        *self.entry.borrow_mut() = None;
        Ok(())
    }
    fn create_shortcut(&self, link: &Path, target: &Path) -> std::io::Result<()> {
        fs::create_dir_all(link.parent().unwrap())?;
        fs::write(link, b"shortcut")?;
        self.shortcuts
            .borrow_mut()
            .push((link.to_owned(), target.to_owned()));
        Ok(())
    }
    fn unregister_notifications(&self) -> std::io::Result<()> {
        *self.unregistered.borrow_mut() += 1;
        Ok(())
    }
    fn unregister_startup(&self, program: &Path) -> std::io::Result<()> {
        if self.startup.borrow().as_deref() == Some(program) {
            self.startup.borrow_mut().take();
        }
        Ok(())
    }
    fn unregister_browser_host(&self, manifest: &Path) -> std::io::Result<()> {
        if self.browser_host.borrow().as_deref() == Some(manifest) {
            self.browser_host.borrow_mut().take();
        }
        Ok(())
    }
    fn wait_for_browser_hosts(&self, folders: &[PathBuf], limit: Duration) -> bool {
        assert_eq!(folders.len(), 2);
        // Chrome starts no further host while this waits.
        assert!(self.browser_host.borrow().is_none());
        let until = Instant::now() + limit;
        for host in self.hosts.borrow_mut().iter_mut() {
            while host.try_wait().unwrap().is_none() {
                if Instant::now() >= until {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        true
    }
}

/// Starts the program `host` with the pipes of a Chrome that stays open.
fn connected_host(system: &Recorded, host: &Path, data: &Path) {
    let child = Command::new(host)
        .env("JUNTO_DATA_DIR", data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    system.hosts.borrow_mut().push(child);
}

/// An installation whose folder holds the real host, named to Chrome.
fn installed_with_host(root: &Path, system: &Recorded) -> (Places, PathBuf, PathBuf) {
    let places = places(root);
    let archive = setup::payload(&setup_program(root, "0.1.0")).unwrap();
    setup::install(&archive, &places, false, system).unwrap();
    let host = places
        .folder()
        .join(junto_client_core::browser::HOST_PROGRAM);
    fs::copy(env!("CARGO_BIN_EXE_junto-browser-host"), &host).unwrap();
    let manifest = name_browser_host(&places, system);
    (places, host, manifest)
}

/// The manifest of the host of the browser extension that a start of the client of
/// `places` writes on Windows, with its registry value.
fn name_browser_host(places: &Places, system: &Recorded) -> PathBuf {
    let manifest = places
        .data
        .join(junto_client_core::browser::install::MANIFEST_FILE);
    fs::create_dir_all(&places.data).unwrap();
    fs::write(
        &manifest,
        junto_client_core::browser::install::manifest(
            &places
                .folder()
                .join(junto_client_core::browser::HOST_PROGRAM),
        ),
    )
    .unwrap();
    *system.browser_host.borrow_mut() = Some(manifest.clone());
    manifest
}

/// A package directory of the Windows folder of `version`, with an uninstall program.
fn package(root: &Path, version: &str) -> PathBuf {
    let package = root.join(format!("package-{version}"));
    let folder = package.join("Junto");
    fs::create_dir_all(folder.join("licences")).unwrap();
    fs::write(folder.join("junto.exe"), format!("program {version}")).unwrap();
    fs::write(folder.join("junto-recover.exe"), "recover").unwrap();
    fs::write(folder.join("uninstall.exe"), "uninstall").unwrap();
    fs::write(folder.join("licences/Junto-LICENSE.txt"), "licence").unwrap();
    fs::write(
        folder.join("junto-package.json"),
        format!(
            r#"{{"format":1,"version":"{version}","system":"windows","package":"directory","architecture":"x86_64"}}"#
        ),
    )
    .unwrap();
    package
}

fn setup_program(root: &Path, version: &str) -> PathBuf {
    let installer = root.join("junto-installer.exe");
    if !installer.exists() {
        fs::write(&installer, b"MZ the installer program").unwrap();
    }
    let output = root.join(format!("Junto-{version}-windows-x86_64-setup.exe"));
    setup::write(&installer, &package(root, version), &output).unwrap();
    output
}

fn places(root: &Path) -> Places {
    Places::of_account(&root.join("Local"), &root.join("Roaming"))
}

#[test]
fn a_setup_program_holds_the_archive_of_the_folder_and_refuses_a_damaged_one() {
    let root = tempfile::tempdir().unwrap();
    let setup_file = setup_program(root.path(), "0.1.0");
    assert!(setup::holds_payload(&setup_file));
    assert!(!setup::holds_payload(
        &root.path().join("junto-installer.exe")
    ));
    let bytes = fs::read(&setup_file).unwrap();
    assert!(bytes.starts_with(b"MZ the installer program"));
    assert!(!setup::payload(&setup_file).unwrap().is_empty());
    // A byte changed in the archive, and a download that ended early.
    let mut changed = bytes.clone();
    changed[40] ^= 1;
    fs::write(root.path().join("changed.exe"), &changed).unwrap();
    assert!(setup::payload(&root.path().join("changed.exe")).is_err());
    fs::write(root.path().join("short.exe"), &bytes[..bytes.len() - 10]).unwrap();
    assert!(setup::payload(&root.path().join("short.exe")).is_err());
    // A setup program is not written over a file, nor from a setup program.
    assert!(
        setup::write(
            &root.path().join("junto-installer.exe"),
            &package(root.path(), "0.1.1"),
            &setup_file,
        )
        .is_err()
    );
    assert!(
        setup::write(
            &setup_file,
            &package(root.path(), "0.1.2"),
            &root.path().join("again.exe"),
        )
        .is_err()
    );
}

#[test]
fn the_setup_installs_for_the_account_and_a_second_setup_replaces_the_folder() {
    let root = tempfile::tempdir().unwrap();
    let places = places(root.path());
    let system = Recorded::default();
    let first = setup::payload(&setup_program(root.path(), "0.1.0")).unwrap();
    let installed = setup::install(&first, &places, false, &system).unwrap();
    assert_eq!(installed.version, Version::new(0, 1, 0));
    assert_eq!(installed.replaced, None);
    let folder = root.path().join("Local").join("Programs").join("Junto");
    assert_eq!(places.folder(), folder);
    assert_eq!(
        fs::read_to_string(folder.join("junto.exe")).unwrap(),
        "program 0.1.0"
    );
    assert!(folder.join("uninstall.exe").is_file());
    assert_eq!(
        system.shortcuts.borrow().as_slice(),
        [(
            root.path()
                .join("Roaming/Microsoft/Windows/Start Menu/Programs/Junto.lnk"),
            folder.join("junto.exe")
        )]
    );
    assert_eq!(*system.scheme.borrow(), Some(places.program()));
    let entry = system.entry.borrow().clone().unwrap();
    let value = |name: &str| {
        entry
            .strings
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.clone())
            .unwrap()
    };
    assert_eq!(value("DisplayName"), "Junto");
    assert_eq!(value("DisplayVersion"), "0.1.0");
    assert_eq!(
        value("UninstallString"),
        format!("\"{}\" --uninstall", folder.join("uninstall.exe").display())
    );
    assert_eq!(
        value("QuietUninstallString"),
        format!(
            "\"{}\" --uninstall --quiet",
            folder.join("uninstall.exe").display()
        )
    );
    assert!(entry.numbers.contains(&("NoModify", 1)));
    // The update directory of ADR 0726 holds no staging directory after the setup.
    let updates = root.path().join("Local/Programs/.Junto.junto-update");
    assert!(
        fs::read_dir(&updates)
            .unwrap()
            .flatten()
            .all(|entry| entry.file_name() == "lock"),
        "{:?}",
        fs::read_dir(&updates)
            .unwrap()
            .flatten()
            .collect::<Vec<_>>()
    );

    // A newer setup replaces the entries of the folder, as an update does.
    let second = setup::payload(&setup_program(root.path(), "0.1.1")).unwrap();
    let installed = setup::install(&second, &places, false, &system).unwrap();
    assert_eq!(installed.replaced, Some(Version::new(0, 1, 0)));
    assert_eq!(
        fs::read_to_string(folder.join("junto.exe")).unwrap(),
        "program 0.1.1"
    );
    assert_eq!(places.installed(), Some(Version::new(0, 1, 1)));
    // An older setup keeps the newer installation unless the person allows it.
    assert!(setup::install(&first, &places, false, &system).is_err());
    assert_eq!(places.installed(), Some(Version::new(0, 1, 1)));
    setup::install(&first, &places, true, &system).unwrap();
    assert_eq!(places.installed(), Some(Version::new(0, 1, 0)));
}

#[test]
fn the_removal_takes_away_every_part_and_keeps_the_data_unless_asked() {
    let root = tempfile::tempdir().unwrap();
    let places = places(root.path());
    let system = Recorded::default();
    let archive = setup::payload(&setup_program(root.path(), "0.1.0")).unwrap();
    setup::install(&archive, &places, false, &system).unwrap();
    fs::create_dir_all(&places.data).unwrap();
    fs::write(places.data.join("book.json"), "{}").unwrap();
    *system.startup.borrow_mut() = Some(places.program());
    let manifest = name_browser_host(&places, &system);
    setup::uninstall(&places, false, &system).unwrap();
    assert!(!manifest.exists());
    assert!(system.browser_host.borrow().is_none());
    assert!(!places.folder().exists());
    assert!(!places.updates().exists());
    assert!(!places.shortcut().exists());
    assert!(system.entry.borrow().is_none());
    assert_eq!(*system.unregistered.borrow(), 1);
    assert!(system.startup.borrow().is_none());
    assert!(system.scheme.borrow().is_none());
    assert!(places.data.join("book.json").is_file());
    // A second removal refuses an absent installation; a new installation can remove data.
    assert!(setup::uninstall(&places, true, &system).is_err());
    setup::install(&archive, &places, false, &system).unwrap();
    setup::uninstall(&places, true, &system).unwrap();
    assert!(!places.data.exists());
}

#[test]
fn the_removal_ends_the_browser_host_that_chrome_keeps_running() {
    let root = tempfile::tempdir().unwrap();
    let system = Recorded::default();
    let (places, host, manifest) = installed_with_host(root.path(), &system);
    connected_host(&system, &host, &places.data);
    assert!(setup::stop_browser_hosts(&places, &system, Duration::from_secs(30)).unwrap());
    assert!(system.hosts.borrow_mut()[0].wait().unwrap().success());
    assert!(!manifest.exists());
    assert!(host.is_file());
    // Chrome read the manifest before it was removed: a host that starts now ends as well.
    connected_host(&system, &host, &places.data);
    assert!(setup::stop_browser_hosts(&places, &system, Duration::from_secs(30)).unwrap());
    assert!(setup::stop_browser_hosts(&places, &system, Duration::ZERO).unwrap());

    setup::uninstall(&places, false, &system).unwrap();
    assert!(!places.folder().exists());
}

#[test]
fn a_browser_host_that_does_not_end_leaves_the_installation_and_a_cancel_lets_hosts_start() {
    let root = tempfile::tempdir().unwrap();
    let system = Recorded::default();
    let (places, host, _manifest) = installed_with_host(root.path(), &system);
    connected_host(&system, &host, &places.data);
    let mark = places.folder().join(junto_client_core::browser::STOP_MARK);
    assert!(!setup::stop_browser_hosts(&places, &system, Duration::ZERO).unwrap());
    assert!(mark.is_file());
    for name in ["junto.exe", "uninstall.exe", "junto-package.json"] {
        assert!(places.folder().join(name).is_file(), "{name}");
    }
    assert!(places.shortcut().exists());
    assert!(system.entry.borrow().is_some());
    setup::keep_browser_hosts(&places).unwrap();
    assert!(!mark.exists());
    setup::keep_browser_hosts(&places).unwrap();

    // A folder that is not an installation gets no mark.
    fs::remove_file(places.folder().join("uninstall.exe")).unwrap();
    assert!(setup::stop_browser_hosts(&places, &system, Duration::ZERO).is_err());
    assert!(!mark.exists());
}

#[test]
fn a_copy_extracted_elsewhere_keeps_the_entries_of_the_installation_of_the_setup_program() {
    let root = tempfile::tempdir().unwrap();
    let installed = places(root.path());
    let system = Recorded::default();
    let archive = setup::payload(&setup_program(root.path(), "0.1.0")).unwrap();
    setup::install(&archive, &installed, false, &system).unwrap();
    *system.startup.borrow_mut() = Some(installed.program());
    *system.scheme.borrow_mut() = Some(installed.program());
    let manifest = name_browser_host(&installed, &system);
    // A person extracted the ZIP file into another folder and runs its uninstall program.
    let other = Places::of_folder(
        &root.path().join("Apps/Junto"),
        &root.path().join("Local"),
        &root.path().join("Roaming"),
    );
    fs::create_dir_all(other.programs()).unwrap();
    fs::rename(package(root.path(), "0.2.0").join("Junto"), other.folder()).unwrap();
    setup::uninstall(&other, false, &system).unwrap();
    assert!(!other.folder().exists());
    assert!(system.entry.borrow().is_some());
    assert!(installed.shortcut().exists());
    assert!(installed.folder().join("junto.exe").exists());
    assert_eq!(*system.startup.borrow(), Some(installed.program()));
    assert_eq!(*system.scheme.borrow(), Some(installed.program()));
    assert!(manifest.is_file());
    assert_eq!(*system.browser_host.borrow(), Some(manifest));
}

#[test]
fn a_folder_that_a_person_extracted_elsewhere_has_its_update_directory_beside_it() {
    let root = tempfile::tempdir().unwrap();
    let places = Places::of_folder(
        &root.path().join("Apps/Junto copy"),
        &root.path().join("Local"),
        &root.path().join("Roaming"),
    );
    assert_eq!(
        places.updates(),
        root.path().join("Apps/.Junto copy.junto-update")
    );
    assert_eq!(places.data, root.path().join("Local/Junto"));
}

#[test]
fn uninstall_refuses_a_folder_without_a_windows_installation() {
    let root = tempfile::tempdir().unwrap();
    let places = places(root.path());
    let system = Recorded::default();
    fs::create_dir_all(places.folder()).unwrap();
    let personal = places.folder().join("personal.txt");
    fs::write(&personal, "keep").unwrap();
    assert!(setup::uninstall(&places, true, &system).is_err());
    assert_eq!(fs::read_to_string(personal).unwrap(), "keep");
    assert_eq!(*system.unregistered.borrow(), 0);
}

/// Bytes that do not repeat, from a fixed sequence.
fn noise(length: usize) -> Vec<u8> {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

#[test]
fn a_setup_program_carries_the_folder_compressed_and_installs_the_same_files() {
    let root = tempfile::tempdir().unwrap();
    let installer = root.path().join("junto-installer.exe");
    fs::write(&installer, b"MZ the installer program").unwrap();
    let package = package(root.path(), "0.1.0");
    // Machine code with calls, which the filter for x86 changes, an empty file, and bytes
    // that no compression makes smaller.
    let code: Vec<u8> = (0..100_000u32)
        .flat_map(|call| {
            let mut bytes = vec![0xe8];
            bytes.extend_from_slice(&(call * 5).wrapping_neg().to_le_bytes());
            bytes
        })
        .collect();
    let files = [
        ("junto.exe", code),
        ("junto-recover.exe", noise(70_000)),
        ("licences/empty.txt", Vec::new()),
        (
            "licences/Junto-LICENSE.txt",
            b"licence text\n".repeat(50_000),
        ),
    ];
    for (name, content) in &files {
        fs::write(package.join("Junto").join(name), content).unwrap();
    }
    let carried: usize = files.iter().map(|(_, content)| content.len()).sum();
    let output = root.path().join("setup.exe");
    setup::write(&installer, &package, &output).unwrap();
    let size = usize::try_from(fs::metadata(&output).unwrap().len()).unwrap();
    assert!(
        size < carried / 4,
        "the setup program of {carried} bytes of files has {size} bytes"
    );
    let places = places(root.path());
    let payload = setup::payload(&output).unwrap();
    setup::install(&payload, &places, false, &Recorded::default()).unwrap();
    for (name, content) in &files {
        assert_eq!(&fs::read(places.folder().join(name)).unwrap(), content);
    }
}

/// A setup program of any bytes, with the trailer that states their length and SHA-256.
fn setup_program_of(root: &Path, payload: &[u8]) -> PathBuf {
    let mut bytes = b"MZ the installer program".to_vec();
    bytes.extend_from_slice(payload);
    bytes.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    bytes.extend_from_slice(&Sha256::digest(payload));
    bytes.extend_from_slice(b"JUNTO-SETUP-2\0\0\0");
    let path = root.join("other-setup.exe");
    fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn a_payload_that_is_not_the_compressed_archive_changes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let places = places(root.path());
    let system = Recorded::default();
    let whole = setup::payload(&setup_program(root.path(), "0.1.1")).unwrap();
    setup::install(
        &setup::payload(&setup_program(root.path(), "0.1.0")).unwrap(),
        &places,
        false,
        &system,
    )
    .unwrap();
    let mut archive = Vec::new();
    releases::archive::pack(&package(root.path(), "0.1.2"), &mut archive).unwrap();
    for (case, payload) in [
        ("a truncated archive", whole[..whole.len() - 5].to_vec()),
        ("an empty payload", Vec::new()),
        ("bytes after the archive", [&whole[..], b"x"].concat()),
        ("an archive that is not compressed", archive),
        ("bytes that are no archive", noise(5000)),
    ] {
        let program = setup_program_of(root.path(), &payload);
        let payload = setup::payload(&program).unwrap();
        assert!(
            setup::install(&payload, &places, false, &system).is_err(),
            "{case} was installed"
        );
        assert_eq!(
            places.installed(),
            Some(Version::new(0, 1, 0)),
            "{case} changed the installation"
        );
        let left: Vec<_> = fs::read_dir(places.updates())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .filter(|name| name != "lock")
            .collect();
        assert!(left.is_empty(), "{case} left {left:?}");
    }
}
