//! Signed client releases and bounded downloads (ADR 0724).

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::{Engine, prelude::BASE64_STANDARD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::updates::{NewestFuture, Release, UpdateError, UpdateSource, Version};

pub mod archive;
mod compression;
pub mod install;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod setup;
#[cfg(windows)]
pub mod setup_windows;
// Compiled on every system: its replacement by entries uses portable file operations only,
// and the tests of the other systems check it.
pub mod windows;

#[cfg(target_os = "linux")]
pub type Tools = linux::LinuxTools;
#[cfg(target_os = "macos")]
pub type Tools = macos::MacTools;
#[cfg(windows)]
pub type Tools = windows::WindowsTools;

/// The installer of this system.
pub type PlatformInstaller = install::Installer<Tools>;

impl install::Installer<Tools> {
    /// The installer of the installation that this process runs from.
    pub fn running() -> Result<Self, Error> {
        let (package, application) = install::running()?;
        Self::with_system(&application, package, Tools::for_running())
    }

    /// The installer of the installation at a path that a person names.
    pub fn at(application: &Path) -> Result<Self, Error> {
        Self::with_system(
            application,
            install::package_at(application)?,
            Tools::for_running(),
        )
    }
}

/// Downloads the newest release from the source of this build and installs it over the
/// installation that this process runs from.
pub async fn update_running() -> Result<install::Installed, Error> {
    update_running_from(None).await
}

/// [`update_running`] from the source at `base` instead of the compiled source, with the
/// compiled keys. Only a test configuration accepts another source: the package checks
/// serve their releases on an address that is known only when they run.
pub async fn update_running_from(base: Option<&str>) -> Result<install::Installed, Error> {
    accept_source(base, TEST_CONFIGURATION)?;
    let installer = PlatformInstaller::running()?;
    installer.location()?;
    let current = installer.installed_version()?;
    let target = installer.target().clone();
    let source = match base {
        Some(base) => HttpSource::new(base, TrustedKeys::compiled()?, current, target)?,
        None => {
            HttpSource::compiled_for(target, current)?.ok_or(Error::Invalid("no update source"))?
        }
    };
    update(installer, &source).await
}

/// Downloads the newest release from `source` and installs it. When the record beside the
/// application does not hold the release of the installed version, it is downloaded too,
/// so that the update can keep it for a rollback.
pub async fn update<S: install::System + Send + 'static>(
    installer: install::Installer<S>,
    source: &HttpSource,
) -> Result<install::Installed, Error> {
    let current = installer.installed_version()?;
    let mut archive = source.download(&installer.download_path()?).await?;
    let fetched = if installer.has_record_of(current) {
        install::Fetched::NotNeeded
    } else {
        match source
            .download_version(current, &installer.download_path()?)
            .await
        {
            Ok(release) => install::Fetched::Archive(Box::new(release)),
            Err(error) => install::Fetched::Unavailable(error.to_string()),
        }
    };
    tokio::task::spawn_blocking(move || installer.install(&mut archive, fetched))
        .await
        .map_err(|_| Error::Invalid("installer task stopped"))?
}

fn accept_source(base: Option<&str>, test_configuration: bool) -> Result<(), Error> {
    if base.is_some() && !test_configuration {
        return Err(Error::Invalid(
            "only a test configuration accepts another release source",
        ));
    }
    Ok(())
}

pub const TEST_CONFIGURATION: bool = env!("JUNTO_TEST_CONFIGURATION").as_bytes()[0] == b'1';

pub fn build_label() -> String {
    crate::release_configuration::label(&Version::THIS_BUILD.to_string(), TEST_CONFIGURATION)
}

pub const MAX_METADATA: usize = 64 * 1024;
pub const MAX_ARCHIVE: u64 = 512 * 1024 * 1024;
/// The redirects that one request of the source follows. GitHub answers a file of the newest
/// release with two redirects (to its tag, then to the storage of the file) and a file of a
/// tag with one.
pub const MAX_REDIRECTS: usize = 5;
/// The latest expiry of a freshness statement that a client accepts, counted from its clock.
/// The release tool signs 30 days; the rest allows for a clock that is behind.
pub const MAX_FRESHNESS_AHEAD: u64 = 45 * 24 * 60 * 60;

/// What a release is for: the system, the form of the package and the architecture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub system: String,
    pub package: String,
    pub architecture: String,
}

impl Target {
    pub fn new(system: &str, package: &str, architecture: &str) -> Result<Self, Error> {
        if !filename(system) || !filename(package) || !filename(architecture) {
            return Err(Error::Invalid("release target"));
        }
        Ok(Self {
            system: system.into(),
            package: package.into(),
            architecture: architecture.into(),
        })
    }

    /// The target of this build with the form of its package.
    pub fn this_build(package: install::Package) -> Self {
        Self {
            system: std::env::consts::OS.into(),
            package: package.name().into(),
            architecture: std::env::consts::ARCH.into(),
        }
    }

    /// The release information of the newest release.
    pub fn latest(&self) -> String {
        format!(
            "latest-{}-{}-{}.json",
            self.system, self.package, self.architecture
        )
    }

    /// The release information of one version, kept by the source for every release.
    pub fn release(&self, version: Version) -> String {
        format!(
            "release-{version}-{}-{}-{}.json",
            self.system, self.package, self.architecture
        )
    }

    pub fn archive(&self, version: Version) -> String {
        format!(
            "junto-{version}-{}-{}-{}.junto",
            self.system, self.package, self.architecture
        )
    }

    fn check(&self, manifest: &Manifest) -> Result<(), Error> {
        if manifest.system != self.system
            || manifest.package != self.package
            || manifest.architecture != self.architecture
        {
            return Err(Error::Invalid("release target"));
        }
        Ok(())
    }
}

/// The tag of the release of a version at the source: `v` and the version (ADR 0724).
pub fn tag(version: Version) -> String {
    format!("v{version}")
}

/// Whether a request of the source follows a redirect to `to`: to an HTTPS address without a
/// user name or a password, or to an address of the origin of the source, so that a loopback
/// test source can redirect as GitHub does. A redirect from HTTPS to plain HTTP is refused.
pub fn redirect_allowed(source: &url::Origin, to: &url::Url) -> bool {
    to.username().is_empty()
        && to.password().is_none()
        && (to.scheme() == "https" && to.host().is_some() || to.origin() == *source)
}

fn redirects(base: &url::Url) -> reqwest::redirect::Policy {
    let source = base.origin();
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else if redirect_allowed(&source, attempt.url()) {
            attempt.follow()
        } else {
            attempt.error("a redirect to another origin without HTTPS")
        }
    })
}

const METADATA_DOMAIN: &[u8] = b"junto-release-metadata-v1\0";
const FRESHNESS_DOMAIN: &[u8] = b"junto-release-freshness-v1\0";
const ARCHIVE_DOMAIN: &[u8] = b"junto-release-archive-sha256-v1\0";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid release: {0}")]
    Invalid(&'static str),
    #[error("the release is not newer than this application")]
    NotNewer,
    #[error(
        "no valid freshness statement is available; check the system clock and try again after the source is refreshed"
    )]
    Expired,
    #[error("the update information is not signed by a key this version trusts")]
    UntrustedKeys,
    #[error("move Junto to a writable directory of your account before updating")]
    NotWritable,
    #[error(
        "cannot open or acquire the lock in .<application>.junto-update beside the application; check its permissions or another update in progress"
    )]
    Locked,
    #[error("this copy of Junto is not an installed package")]
    NotInstalled,
    #[error(
        "the replacement stopped and could not be undone; keep the stage-* directory in .<application>.junto-update beside the application, it holds the application"
    )]
    ExchangeIncomplete,
    #[error("the replacement stopped and could not be undone; recover the retained files from {stage}", stage = .0.display())]
    SetupIncomplete(PathBuf),
    #[error("the source did not give the release: {0}")]
    Unavailable(String),
    #[error("the release request timed out")]
    Timeout,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Network(#[from] reqwest::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Debug)]
pub struct TrustedKeys {
    release: Vec<VerifyingKey>,
    freshness: Vec<VerifyingKey>,
}

impl TrustedKeys {
    pub fn new(keys: Vec<VerifyingKey>) -> Self {
        Self {
            release: keys,
            freshness: Vec::new(),
        }
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, Error> {
        let texts: Vec<String> = serde_json::from_slice(bytes)?;
        if texts.len() > 32 {
            return Err(Error::Invalid("too many public keys"));
        }
        let mut keys = Vec::new();
        for text in texts {
            let bytes = decode::<32>(&text)?;
            keys.push(VerifyingKey::from_bytes(&bytes).map_err(|_| Error::Invalid("public key"))?);
        }
        Ok(Self {
            release: keys,
            freshness: Vec::new(),
        })
    }

    pub fn with_freshness(mut self, freshness: Self) -> Self {
        self.freshness = freshness.release;
        self
    }

    pub fn contains_freshness(&self, key: &VerifyingKey) -> bool {
        self.freshness.contains(key)
    }

    pub fn compiled() -> Result<Self, Error> {
        let release = include_bytes!(concat!(env!("OUT_DIR"), "/update-keys.json"));
        let freshness = include_bytes!(concat!(env!("OUT_DIR"), "/freshness-keys.json"));
        crate::release_configuration::distinct_roles(release, freshness).map_err(Error::Invalid)?;
        Ok(Self::from_json(release)?.with_freshness(Self::from_json(freshness)?))
    }

    /// Whether a key is in both sets, which gives its holder both roles.
    pub fn shares_a_key(&self) -> bool {
        self.release.iter().any(|key| self.freshness.contains(key))
    }

    pub fn contains(&self, key: &VerifyingKey) -> bool {
        self.release.contains(key)
    }

    pub fn is_empty(&self) -> bool {
        self.release.is_empty() || self.freshness.is_empty()
    }

    fn verify(
        &self,
        domain: &[u8],
        content: &[u8],
        signatures: &[NamedSignature],
    ) -> Result<(), Error> {
        if signatures.len() > 32 {
            return Err(Error::Invalid("too many signatures"));
        }
        let message = message(domain, content);
        let mut recognized = false;
        for entry in signatures {
            let Ok(bytes) = decode::<32>(&entry.key) else {
                continue;
            };
            let Some(key) = self.release.iter().find(|key| key.as_bytes() == &bytes) else {
                continue;
            };
            recognized = true;
            let Ok(bytes) = decode::<64>(&entry.signature) else {
                continue;
            };
            if key
                .verify_strict(&message, &Signature::from_bytes(&bytes))
                .is_ok()
            {
                return Ok(());
            }
        }
        Err(if recognized {
            Error::Invalid("untrusted signature")
        } else {
            Error::UntrustedKeys
        })
    }
}

fn decode<const N: usize>(text: &str) -> Result<[u8; N], Error> {
    BASE64_STANDARD
        .decode(text)
        .map_err(|_| Error::Invalid("base64"))?
        .try_into()
        .map_err(|_| Error::Invalid("encoded length"))
}

fn message(domain: &[u8], bytes: &[u8]) -> Vec<u8> {
    [domain, bytes].concat()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub version: String,
    pub system: String,
    pub package: String,
    pub architecture: String,
    pub archive: String,
    pub size: u64,
    pub sha256: String,
    #[serde(skip)]
    pub expires: u64,
    pub archive_signatures: Vec<NamedSignature>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NamedSignature {
    pub key: String,
    pub signature: String,
}

fn sign(domain: &[u8], content: &[u8], key: &SigningKey) -> NamedSignature {
    NamedSignature {
        key: BASE64_STANDARD.encode(key.verifying_key().as_bytes()),
        signature: BASE64_STANDARD.encode(key.sign(&message(domain, content)).to_bytes()),
    }
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    payload: String,
    signatures: Vec<NamedSignature>,
    #[serde(default)]
    freshness: Option<FreshnessEnvelope>,
}

#[derive(Serialize, Deserialize)]
struct FreshnessEnvelope {
    payload: String,
    signatures: Vec<NamedSignature>,
}
#[derive(Serialize, Deserialize)]
struct Freshness {
    format: u32,
    version: String,
    release_sha256: String,
    expires: u64,
}

pub fn expires_in_thirty_days() -> Result<u64, Error> {
    Ok(now()? + 30 * 24 * 60 * 60)
}
fn now() -> Result<u64, Error> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|time| time.as_secs())
        .map_err(|_| Error::Invalid("system clock"))
}

pub fn sign_manifest(
    manifest: &Manifest,
    release: &SigningKey,
    freshness: &SigningKey,
) -> Result<Vec<u8>, Error> {
    sign_manifest_many(manifest, &[release], &[freshness])
}

pub fn sign_manifest_many(
    manifest: &Manifest,
    release: &[&SigningKey],
    freshness: &[&SigningKey],
) -> Result<Vec<u8>, Error> {
    let payload = serde_json::to_vec(manifest)?;
    let mut envelope = Envelope {
        signatures: release
            .iter()
            .map(|key| sign(METADATA_DOMAIN, &payload, key))
            .collect(),
        payload: BASE64_STANDARD.encode(payload),
        freshness: None,
    };
    set_freshness(
        &mut envelope,
        &manifest.version,
        manifest.expires,
        freshness,
    )?;
    Ok(serde_json::to_vec(&envelope)?)
}

fn set_freshness(
    envelope: &mut Envelope,
    version: &str,
    expires: u64,
    keys: &[&SigningKey],
) -> Result<(), Error> {
    let release = BASE64_STANDARD
        .decode(&envelope.payload)
        .map_err(|_| Error::Invalid("payload"))?;
    let payload = serde_json::to_vec(&Freshness {
        format: 1,
        version: version.into(),
        release_sha256: hex(&Sha256::digest(release)),
        expires,
    })?;
    envelope.freshness = Some(FreshnessEnvelope {
        signatures: keys
            .iter()
            .map(|key| sign(FRESHNESS_DOMAIN, &payload, key))
            .collect(),
        payload: BASE64_STANDARD.encode(payload),
    });
    Ok(())
}

pub fn refresh_release(
    bytes: &[u8],
    archive: &Path,
    expected: Version,
    keys: &TrustedKeys,
    freshness: &[&SigningKey],
) -> Result<Vec<u8>, Error> {
    let manifest = verify_release(bytes, keys)?;
    if Version::parse(&manifest.version).map_err(|_| Error::Invalid("version"))? != expected {
        return Err(Error::Invalid(
            "release version differs from the version to refresh",
        ));
    }
    verify_archive(archive, &manifest, keys)?;
    if freshness.is_empty()
        || freshness
            .iter()
            .any(|key| !keys.contains_freshness(&key.verifying_key()))
    {
        return Err(Error::UntrustedKeys);
    }
    let mut envelope: Envelope = serde_json::from_slice(bytes)?;
    set_freshness(
        &mut envelope,
        &manifest.version,
        expires_in_thirty_days()?,
        freshness,
    )?;
    Ok(serde_json::to_vec(&envelope)?)
}

pub fn verify_release(bytes: &[u8], keys: &TrustedKeys) -> Result<Manifest, Error> {
    if bytes.len() > MAX_METADATA {
        return Err(Error::Invalid("metadata size"));
    }
    let envelope: Envelope = serde_json::from_slice(bytes)?;
    let payload = BASE64_STANDARD
        .decode(&envelope.payload)
        .map_err(|_| Error::Invalid("payload"))?;
    keys.verify(METADATA_DOMAIN, &payload, &envelope.signatures)?;
    let manifest: Manifest = serde_json::from_slice(&payload)?;
    if manifest.format != 1 {
        return Err(Error::Invalid("format"));
    }
    Version::parse(&manifest.version).map_err(|_| Error::Invalid("version"))?;
    Target::new(&manifest.system, &manifest.package, &manifest.architecture)?;
    if !filename(&manifest.archive) || manifest.size == 0 || manifest.size > MAX_ARCHIVE {
        return Err(Error::Invalid("archive name or size"));
    }
    hash_bytes(&manifest.sha256)?;
    if manifest.archive_signatures.len() > 32 {
        return Err(Error::Invalid("too many archive signatures"));
    }
    Ok(manifest)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Verifies the release information of one earlier or installed version with the release
/// keys only. Freshness is not required: the information describes a version that the
/// client already runs or ran, and it is used to keep or restore that version.
pub fn verify_version(
    bytes: &[u8],
    keys: &TrustedKeys,
    version: Version,
    target: &Target,
) -> Result<Manifest, Error> {
    let manifest = verify_release(bytes, keys)?;
    target.check(&manifest)?;
    if Version::parse(&manifest.version).map_err(|_| Error::Invalid("version"))? != version {
        return Err(Error::Invalid("release information of another version"));
    }
    Ok(manifest)
}

pub fn verify_manifest(
    bytes: &[u8],
    keys: &TrustedKeys,
    current: Version,
    target: &Target,
) -> Result<Manifest, Error> {
    verify_manifest_at(bytes, keys, current, target, now()?)
}

pub fn verify_manifest_at(
    bytes: &[u8],
    keys: &TrustedKeys,
    current: Version,
    target: &Target,
    now: u64,
) -> Result<Manifest, Error> {
    let mut manifest = verify_release(bytes, keys)?;
    let envelope: Envelope = serde_json::from_slice(bytes)?;
    let freshness = envelope.freshness.ok_or(Error::Expired)?;
    let payload = BASE64_STANDARD
        .decode(&freshness.payload)
        .map_err(|_| Error::Invalid("freshness payload"))?;
    TrustedKeys::new(keys.freshness.clone())
        .verify(FRESHNESS_DOMAIN, &payload, &freshness.signatures)
        .map_err(|error| match error {
            Error::UntrustedKeys => Error::UntrustedKeys,
            _ => Error::Expired,
        })?;
    let freshness: Freshness = serde_json::from_slice(&payload)?;
    let release = BASE64_STANDARD
        .decode(envelope.payload)
        .map_err(|_| Error::Invalid("payload"))?;
    if freshness.format != 1
        || freshness.version != manifest.version
        || freshness.release_sha256 != hex(&Sha256::digest(release))
    {
        return Err(Error::Invalid("freshness release binding"));
    }
    if freshness.expires <= now {
        return Err(Error::Expired);
    }
    // A date further ahead comes from a wrong clock at signing or here; it is not valid.
    if freshness.expires > now.saturating_add(MAX_FRESHNESS_AHEAD) {
        return Err(Error::Expired);
    }
    manifest.expires = freshness.expires;
    target.check(&manifest)?;
    if Version::parse(&manifest.version).map_err(|_| Error::Invalid("version"))? <= current {
        return Err(Error::NotNewer);
    }
    Ok(manifest)
}

fn filename(text: &str) -> bool {
    let stem = text.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && matches!(stem.as_bytes()[3], b'1'..=b'9');
    !text.is_empty()
        && text.len() <= 128
        && !text.ends_with('.')
        && !device
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn hash_bytes(text: &str) -> Result<[u8; 32], Error> {
    if text.len() != 64
        || !text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(Error::Invalid("SHA-256"));
    }
    let mut bytes = [0; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
            .map_err(|_| Error::Invalid("SHA-256"))?;
    }
    Ok(bytes)
}

fn hash_file(file: &mut File) -> Result<(u64, [u8; 32]), Error> {
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        if size > MAX_ARCHIVE {
            return Err(Error::Invalid("archive too large"));
        }
        hash.update(&buffer[..count]);
    }
    Ok((size, hash.finalize().into()))
}

pub fn sign_archive(path: &Path, manifest: &mut Manifest, key: &SigningKey) -> Result<(), Error> {
    let (size, hash) = hash_file(&mut File::open(path)?)?;
    manifest.size = size;
    manifest.sha256 = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    manifest
        .archive_signatures
        .retain(|entry| entry.key != BASE64_STANDARD.encode(key.verifying_key().as_bytes()));
    manifest
        .archive_signatures
        .push(sign(ARCHIVE_DOMAIN, &hash, key));
    Ok(())
}

fn verify_contents(file: &mut File, manifest: &Manifest, keys: &TrustedKeys) -> Result<(), Error> {
    let (size, hash) = hash_file(file)?;
    verify_digest(size, hash, manifest, keys)
}

fn verify_digest(
    size: u64,
    hash: [u8; 32],
    manifest: &Manifest,
    keys: &TrustedKeys,
) -> Result<(), Error> {
    if size != manifest.size || size == 0 || hash != hash_bytes(&manifest.sha256)? {
        return Err(Error::Invalid("archive size or hash"));
    }
    keys.verify(ARCHIVE_DOMAIN, &hash, &manifest.archive_signatures)
}

pub fn verify_archive(path: &Path, manifest: &Manifest, keys: &TrustedKeys) -> Result<(), Error> {
    verify_contents(&mut File::open(path)?, manifest, keys)
}

/// Owns a verified download. Dropping it removes its temporary file.
pub struct VerifiedArchive {
    /// The open download; `None` after `keep` moved the file away.
    pub(crate) file: Option<File>,
    pub(crate) manifest: Manifest,
    cleanup: RemoveFile,
    keys: TrustedKeys,
    pub(crate) wire: Vec<u8>,
}

impl VerifiedArchive {
    pub fn verify(&mut self) -> Result<(), Error> {
        use std::io::{Seek, SeekFrom};
        let file = self.file.as_mut().ok_or(Error::Invalid("archive moved"))?;
        file.seek(SeekFrom::Start(0))?;
        verify_contents(file, &self.manifest, &self.keys)
    }

    pub fn unpack(&mut self, destination: &Path) -> Result<(), Error> {
        self.verify()?;
        use std::io::{Seek, SeekFrom};
        let file = self.file.as_mut().ok_or(Error::Invalid("archive moved"))?;
        file.seek(SeekFrom::Start(0))?;
        archive::unpack(file, destination)
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    pub fn path(&self) -> &Path {
        &self.cleanup.0
    }
    /// The release information as the source served it.
    pub fn information(&self) -> &[u8] {
        &self.wire
    }

    /// Moves the file to `destination` on the same file system and closes it: Windows does
    /// not rename a directory that holds an open file. From then on the file is not removed
    /// when this value is dropped.
    pub fn keep(&mut self, destination: &Path) -> Result<(), Error> {
        self.file = None;
        std::fs::rename(&self.cleanup.0, destination)?;
        self.cleanup.0 = PathBuf::new();
        Ok(())
    }
}

pub fn write_atomic(destination: &Path, bytes: &[u8]) -> Result<(), Error> {
    use std::io::Write;
    let parent = destination
        .parent()
        .ok_or(Error::Invalid("metadata parent"))?;
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|_| Error::Invalid("random source"))?;
    let temporary = parent.join(format!(".Junto.write-{}", hex(&random)));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let _cleanup = RemoveFile(temporary.clone());
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(temporary, destination)?;
    Ok(())
}

/// Creates a new directory. On Unix only its owner can read, write and enter it from its
/// creation on.
fn create_private_directory(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::DirBuilder::new().create(path)
    }
}

struct RemoveFile(PathBuf);
impl Drop for RemoveFile {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// The source of releases at one base address, laid out as the releases of a GitHub
/// repository (ADR 0724): the release information of the newest release at
/// `latest/download/<file>`, and every file of the release of a version at
/// `download/v<version>/<file>`.
#[derive(Clone)]
pub struct HttpSource {
    base: url::Url,
    client: reqwest::Client,
    keys: TrustedKeys,
    current: Version,
    target: Target,
    timeout: Duration,
    idle: Duration,
}

impl HttpSource {
    pub fn new(
        base: &str,
        keys: TrustedKeys,
        current: Version,
        target: Target,
    ) -> Result<Self, Error> {
        let mut base = crate::release_configuration::source(base).map_err(Error::Invalid)?;
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(redirects(&base))
            .referer(false)
            .connect_timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            base,
            client,
            keys,
            current,
            target,
            timeout: Duration::from_secs(60),
            idle: Duration::from_secs(60),
        })
    }

    /// The source of this build for the package that it runs from: the package of the
    /// installation when this copy is one, else the usual package of its system.
    pub fn compiled() -> Result<Option<Self>, Error> {
        let package = install::Package::running();
        Self::compiled_for(Target::this_build(package), Version::THIS_BUILD)
    }

    pub fn compiled_for(target: Target, current: Version) -> Result<Option<Self>, Error> {
        let Some(base) = option_env!("JUNTO_UPDATE_SOURCE").filter(|base| !base.is_empty()) else {
            return Ok(None);
        };
        let keys = TrustedKeys::compiled()?;
        if keys.is_empty() {
            return Ok(None);
        }
        Self::new(base, keys, current, target).map(Some)
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    /// The page of the newest release, where a person downloads it: `latest` of the source.
    pub fn download_page(&self) -> Option<url::Url> {
        self.address("latest").ok()
    }

    /// The page of the release of a version, with its notes and files: `tag/v<version>`.
    pub fn notes_page(&self, version: Version) -> Option<String> {
        self.address(&format!("tag/{}", tag(version)))
            .ok()
            .map(String::from)
    }

    fn address(&self, path: &str) -> Result<url::Url, Error> {
        self.base
            .join(path)
            .map_err(|_| Error::Invalid("release address"))
    }

    /// The release information of the newest release: `latest/download/<file>`. GitHub
    /// serves there the file of the newest release that is not a pre-release.
    pub fn latest_address(&self) -> Result<url::Url, Error> {
        self.address(&format!("latest/download/{}", self.target.latest()))
    }

    /// A file of the release of one version: `download/v<version>/<file>`. These addresses
    /// stay valid after newer releases.
    pub fn version_address(&self, version: Version, file: &str) -> Result<url::Url, Error> {
        if !filename(file) {
            return Err(Error::Invalid("release file name"));
        }
        self.address(&format!("download/{}/{file}", tag(version)))
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Result<Self, Error> {
        if timeout.is_zero() || timeout > Duration::from_secs(600) {
            return Err(Error::Invalid("timeout"));
        }
        self.timeout = timeout;
        self.idle = timeout;
        Ok(self)
    }

    async fn get(&self, address: url::Url) -> Result<reqwest::Response, Error> {
        let response = self.client.get(address).send().await?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(Error::Invalid("HTTP status"));
        }
        Ok(response)
    }

    pub async fn check(&self) -> Result<Manifest, Error> {
        self.check_with_wire().await.map(|(manifest, _)| manifest)
    }

    async fn information(&self, address: url::Url) -> Result<Vec<u8>, Error> {
        let mut response = self.get(address).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if bytes.len() + chunk.len() > MAX_METADATA {
                return Err(Error::Invalid("metadata size"));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    async fn check_with_wire(&self) -> Result<(Manifest, Vec<u8>), Error> {
        tokio::time::timeout(self.timeout, async {
            let bytes = self.information(self.latest_address()?).await?;
            let manifest = verify_manifest(&bytes, &self.keys, self.current, &self.target)?;
            Ok((manifest, bytes))
        })
        .await
        .map_err(|_| Error::Timeout)?
    }

    pub async fn download(&self, destination: &Path) -> Result<VerifiedArchive, Error> {
        let (manifest, wire) = self.check_with_wire().await?;
        self.download_archive(manifest, wire, destination).await
    }

    /// Downloads the release of one version that this client runs or ran, from the release
    /// information that the source keeps for each version. Only the release keys are
    /// checked (ADR 0726).
    pub async fn download_version(
        &self,
        version: Version,
        destination: &Path,
    ) -> Result<VerifiedArchive, Error> {
        let (manifest, wire) = tokio::time::timeout(self.timeout, async {
            let address = self.version_address(version, &self.target.release(version))?;
            let bytes = self.information(address).await?;
            let manifest = verify_version(&bytes, &self.keys, version, &self.target)?;
            Ok::<_, Error>((manifest, bytes))
        })
        .await
        .map_err(|_| Error::Timeout)??;
        self.download_archive(manifest, wire, destination).await
    }

    async fn download_archive(
        &self,
        manifest: Manifest,
        wire: Vec<u8>,
        destination: &Path,
    ) -> Result<VerifiedArchive, Error> {
        let version = Version::parse(&manifest.version).map_err(|_| Error::Invalid("version"))?;
        let address = self.version_address(version, &manifest.archive)?;
        let total = self.idle + Duration::from_secs(manifest.size.div_ceil(16 * 1024));
        tokio::time::timeout(total, async {
            let mut options = OpenOptions::new();
            options.read(true).write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(destination)?;
            let cleanup = RemoveFile(destination.to_owned());
            let mut file = tokio::fs::File::from_std(file);
            use tokio::io::AsyncWriteExt;
            let mut response = tokio::time::timeout(self.idle, self.get(address))
                .await
                .map_err(|_| Error::Timeout)??;
            if response
                .content_length()
                .is_some_and(|size| size != manifest.size)
            {
                return Err(Error::Invalid("download size"));
            }
            let mut size = 0;
            while let Some(chunk) = idle(self.idle, response.chunk()).await?? {
                size += chunk.len() as u64;
                if size > manifest.size {
                    return Err(Error::Invalid("download size"));
                }
                file.write_all(&chunk).await?;
            }
            file.flush().await?;
            if size != manifest.size {
                return Err(Error::Invalid("download size"));
            }
            file.sync_all().await?;
            let mut archive = VerifiedArchive {
                file: Some(file.into_std().await),
                manifest,
                cleanup,
                keys: self.keys.clone(),
                wire,
            };
            tokio::task::spawn_blocking(move || {
                archive.verify()?;
                Ok(archive)
            })
            .await
            .map_err(|_| Error::Invalid("archive verification task stopped"))?
        })
        .await
        .map_err(|_| Error::Timeout)?
    }
}

impl UpdateSource for HttpSource {
    fn newest(&self) -> NewestFuture {
        let source = self.clone();
        Box::pin(async move {
            match source.check().await {
                Ok(manifest) => {
                    let version =
                        Version::parse(&manifest.version).map_err(|_| UpdateError::Invalid)?;
                    Ok(Release::new(version, source.notes_page(version).as_deref()))
                }
                Err(Error::NotNewer) => Ok(Release::new(source.current, None)),
                Err(Error::Expired) => Err(UpdateError::Expired),
                Err(Error::UntrustedKeys) => Err(UpdateError::UntrustedKeys),
                Err(Error::Network(_) | Error::Timeout) => Err(UpdateError::Unreachable),
                Err(_) => Err(UpdateError::Invalid),
            }
        })
    }
}

async fn idle<F: std::future::Future>(duration: Duration, future: F) -> Result<F::Output, Error> {
    tokio::time::timeout(duration, future)
        .await
        .map_err(|_| Error::Timeout)
}

#[cfg(test)]
mod timing_tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn continued_bytes_reset_idle_time_and_silence_reaches_the_deadline() {
        let start = tokio::time::Instant::now();
        for _ in 0..3 {
            assert!(
                idle(
                    Duration::from_secs(60),
                    tokio::time::sleep(Duration::from_secs(40))
                )
                .await
                .is_ok()
            );
        }
        assert_eq!(start.elapsed(), Duration::from_secs(120));
        assert!(matches!(
            idle(Duration::from_secs(60), std::future::pending::<()>()).await,
            Err(Error::Timeout)
        ));
        assert_eq!(start.elapsed(), Duration::from_secs(180));
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;

    #[test]
    fn a_redirect_is_followed_to_https_or_within_the_origin_of_the_source() {
        let github = url::Url::parse("https://github.com/luifon/junto/releases/").unwrap();
        let loopback = url::Url::parse("http://127.0.0.1:8080/").unwrap();
        let address = |text: &str| url::Url::parse(text).unwrap();
        for to in [
            "https://github.com/luifon/junto/releases/download/v0.1.0/latest-linux-directory-x86_64.json",
            "https://release-assets.example.test/production/1/2?sp=r&sig=abc%3D",
            "https://objects.example.test/a",
        ] {
            assert!(redirect_allowed(&github.origin(), &address(to)), "{to}");
            assert!(redirect_allowed(&loopback.origin(), &address(to)), "{to}");
        }
        for to in [
            "http://github.com/luifon/junto/releases/download/v0.1.0/a",
            "http://release-assets.example.test/a",
            "http://127.0.0.1:8080/a",
            "https://user@release-assets.example.test/a",
            "https://user:secret@release-assets.example.test/a",
            "ftp://release-assets.example.test/a",
            "file:///etc/passwd",
        ] {
            assert!(!redirect_allowed(&github.origin(), &address(to)), "{to}");
        }
        assert!(redirect_allowed(
            &loopback.origin(),
            &address("http://127.0.0.1:8080/download/v1.0.0/a")
        ));
        for to in [
            "http://127.0.0.1:8081/a",
            "http://localhost:8080/a",
            "http://[::1]:8080/a",
            "http://user@127.0.0.1:8080/a",
        ] {
            assert!(!redirect_allowed(&loopback.origin(), &address(to)), "{to}");
        }
    }

    #[test]
    fn the_files_of_a_source_are_laid_out_as_github_releases() {
        let keys = TrustedKeys::new(Vec::new());
        let target = Target::new("linux", "directory", "x86_64").unwrap();
        let version = Version::new(0, 1, 2);
        for base in [
            "https://github.com/luifon/junto/releases/",
            "https://github.com/luifon/junto/releases",
        ] {
            let source = HttpSource::new(base, keys.clone(), version, target.clone()).unwrap();
            assert_eq!(
                source.latest_address().unwrap().as_str(),
                "https://github.com/luifon/junto/releases/latest/download/latest-linux-directory-x86_64.json"
            );
            assert_eq!(
                source
                    .version_address(version, &target.archive(version))
                    .unwrap()
                    .as_str(),
                "https://github.com/luifon/junto/releases/download/v0.1.2/junto-0.1.2-linux-directory-x86_64.junto"
            );
            assert_eq!(
                source
                    .version_address(version, &target.release(version))
                    .unwrap()
                    .as_str(),
                "https://github.com/luifon/junto/releases/download/v0.1.2/release-0.1.2-linux-directory-x86_64.json"
            );
            assert_eq!(
                source.download_page().unwrap().as_str(),
                "https://github.com/luifon/junto/releases/latest"
            );
            assert_eq!(
                source.notes_page(Version::new(0, 2, 0)).as_deref(),
                Some("https://github.com/luifon/junto/releases/tag/v0.2.0")
            );
            for file in ["../a", "a/b", "", "a?b", "https://other.example.test/a"] {
                assert!(source.version_address(version, file).is_err(), "{file}");
            }
        }
        assert_eq!(tag(Version::new(10, 0, 3)), "v10.0.3");
    }

    #[test]
    fn only_a_test_configuration_accepts_another_release_source() {
        let other = Some("http://127.0.0.1:9/");
        assert!(matches!(
            accept_source(other, false),
            Err(Error::Invalid(reason)) if reason.contains("test configuration")
        ));
        assert!(accept_source(other, true).is_ok());
        assert!(accept_source(None, false).is_ok());
    }
}
