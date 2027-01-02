//! Language-neutral run integrity fingerprints.
//!
//! A frontend contributes only its transformation/runtime shim identity. The
//! Rust engine owns source, test, dependency, configuration and execution
//! fingerprints for every language.

use crate::fault_fs as fs;
use crate::fault_process::Launch;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use sha2::{Digest, Sha256};

use crate::{
    project_discovery::CoverageProject,
    run_store::{GitIntegrity, RunFingerprint, RunIntegrity},
    source_manifest::{Files, Inputs},
    workspace::canonicalize_simplified,
};

pub const RUN_INTEGRITY_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendIntegrityInputs {
    pub language: String,
    pub version: String,
    pub root: PathBuf,
    pub instrumenter_files: Vec<PathBuf>,
    pub execution_files: Vec<PathBuf>,
    pub engine_instrumenter_sha256: String,
    pub engine_execution_sha256: String,
}

impl FrontendIntegrityInputs {
    pub fn embedded_csharp() -> Self {
        Self {
            language: "csharp".into(),
            version: "csharp-owned-v1".into(),
            root: PathBuf::from("."),
            instrumenter_files: Vec::new(),
            execution_files: Vec::new(),
            engine_instrumenter_sha256: env!("SUPERCOV_CSHARP_FRONTEND_SOURCE_SHA256").into(),
            engine_execution_sha256: env!("SUPERCOV_SHARED_SOURCE_SHA256").into(),
        }
    }

    pub fn embedded_swift() -> Self {
        Self {
            language: "swift".into(),
            version: crate::swift_evidence::SWIFT_FRONTEND_VERSION.into(),
            root: PathBuf::from("."),
            instrumenter_files: Vec::new(),
            execution_files: Vec::new(),
            engine_instrumenter_sha256: env!("SUPERCOV_SWIFT_FRONTEND_SOURCE_SHA256").into(),
            engine_execution_sha256: env!("SUPERCOV_SHARED_SOURCE_SHA256").into(),
        }
    }

    pub fn embedded_javascript() -> Self {
        Self {
            language: "javascript".into(),
            version: "javascript-v1".into(),
            root: PathBuf::from("."),
            instrumenter_files: Vec::new(),
            execution_files: Vec::new(),
            engine_instrumenter_sha256: env!("SUPERCOV_JS_FRONTEND_SOURCE_SHA256").into(),
            engine_execution_sha256: env!("SUPERCOV_SHARED_SOURCE_SHA256").into(),
        }
    }

    pub fn embedded_rust() -> Self {
        Self {
            language: "rust".into(),
            version: "rust-owned-v1".into(),
            root: PathBuf::from("."),
            instrumenter_files: Vec::new(),
            execution_files: Vec::new(),
            engine_instrumenter_sha256: env!("SUPERCOV_RUST_FRONTEND_SOURCE_SHA256").into(),
            engine_execution_sha256: env!("SUPERCOV_SHARED_SOURCE_SHA256").into(),
        }
    }

    pub fn embedded_python() -> Self {
        Self {
            language: "python".into(),
            version: crate::python_evidence::PYTHON_FRONTEND_VERSION.into(),
            root: PathBuf::from("."),
            instrumenter_files: Vec::new(),
            execution_files: Vec::new(),
            engine_instrumenter_sha256: env!("SUPERCOV_PYTHON_FRONTEND_SOURCE_SHA256").into(),
            engine_execution_sha256: env!("SUPERCOV_SHARED_SOURCE_SHA256").into(),
        }
    }

    pub fn embedded_go() -> Self {
        Self {
            language: "go".into(),
            version: "go-owned-v1".into(),
            root: PathBuf::from("."),
            instrumenter_files: Vec::new(),
            execution_files: Vec::new(),
            engine_instrumenter_sha256: env!("SUPERCOV_GO_FRONTEND_SOURCE_SHA256").into(),
            engine_execution_sha256: env!("SUPERCOV_SHARED_SOURCE_SHA256").into(),
        }
    }

    pub fn embedded_jvm() -> Self {
        Self {
            language: "jvm".into(),
            version: "jvm-owned-v1".into(),
            root: PathBuf::from("."),
            instrumenter_files: Vec::new(),
            execution_files: Vec::new(),
            engine_instrumenter_sha256: env!("SUPERCOV_JVM_FRONTEND_SOURCE_SHA256").into(),
            engine_execution_sha256: env!("SUPERCOV_SHARED_SOURCE_SHA256").into(),
        }
    }

    pub fn embedded_dart() -> Self {
        Self {
            language: "dart".into(),
            version: crate::dart_evidence::DART_FRONTEND_VERSION.into(),
            root: PathBuf::from("."),
            instrumenter_files: Vec::new(),
            execution_files: Vec::new(),
            engine_instrumenter_sha256: env!("SUPERCOV_DART_FRONTEND_SOURCE_SHA256").into(),
            engine_execution_sha256: env!("SUPERCOV_SHARED_SOURCE_SHA256").into(),
        }
    }

    pub fn embedded_cpp() -> Self {
        Self {
            language: "cpp".into(),
            version: crate::cpp_evidence::CPP_FRONTEND_VERSION.into(),
            root: PathBuf::from("."),
            instrumenter_files: Vec::new(),
            execution_files: Vec::new(),
            engine_instrumenter_sha256: env!("SUPERCOV_CPP_FRONTEND_SOURCE_SHA256").into(),
            engine_execution_sha256: env!("SUPERCOV_SHARED_SOURCE_SHA256").into(),
        }
    }

    pub fn embedded_php() -> Self {
        Self {
            language: "php".into(),
            version: crate::php_evidence::PHP_FRONTEND_VERSION.into(),
            root: PathBuf::from("."),
            instrumenter_files: Vec::new(),
            execution_files: Vec::new(),
            engine_instrumenter_sha256: env!("SUPERCOV_PHP_FRONTEND_SOURCE_SHA256").into(),
            engine_execution_sha256: env!("SUPERCOV_SHARED_SOURCE_SHA256").into(),
        }
    }

    pub fn embedded_ruby() -> Self {
        Self {
            language: "ruby".into(),
            version: "ruby-coverage-v1".into(),
            root: PathBuf::from("."),
            instrumenter_files: Vec::new(),
            execution_files: Vec::new(),
            engine_instrumenter_sha256: env!("SUPERCOV_RUBY_FRONTEND_SOURCE_SHA256").into(),
            engine_execution_sha256: env!("SUPERCOV_SHARED_SOURCE_SHA256").into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplicitIntegrityInputs {
    pub source_files: Vec<PathBuf>,
    pub test_files: Vec<PathBuf>,
    pub dependency_files: Vec<PathBuf>,
    pub configuration_files: Vec<PathBuf>,
    pub execution_configuration: Vec<u8>,
}

impl ExplicitIntegrityInputs {
    pub(crate) fn assertion_paths(&self) -> Vec<PathBuf> {
        self.source_files
            .iter()
            .chain(&self.test_files)
            .chain(&self.dependency_files)
            .chain(&self.configuration_files)
            .cloned()
            .collect()
    }
}

#[derive(Debug)]
pub enum IntegrityError {
    Io { path: PathBuf, source: io::Error },
    UnsafeFile(PathBuf),
    NonUtf8Path(PathBuf),
    OutsideRoot { root: PathBuf, path: PathBuf },
    InvalidEngineDigest(&'static str),
}

impl std::fmt::Display for IntegrityError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::UnsafeFile(path) => {
                write!(
                    formatter,
                    "fingerprint input is not a regular file: {}",
                    path.display()
                )
            }
            Self::NonUtf8Path(path) => {
                write!(
                    formatter,
                    "fingerprint path is not valid UTF-8: {}",
                    path.display()
                )
            }
            Self::OutsideRoot { root, path } => write!(
                formatter,
                "fingerprint input {} is outside {}",
                path.display(),
                root.display()
            ),
            Self::InvalidEngineDigest(field) => write!(formatter, "invalid {field} SHA-256"),
        }
    }
}

impl std::error::Error for IntegrityError {}

fn io_error(path: &Path, source: io::Error) -> IntegrityError {
    IntegrityError::Io {
        path: path.to_owned(),
        source,
    }
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn local_path(root: &Path, path: &Path) -> Result<String, IntegrityError> {
    let path = path
        .strip_prefix(root)
        .map_err(|_| IntegrityError::OutsideRoot {
            root: root.to_owned(),
            path: path.to_owned(),
        })?;
    path.components()
        .map(|component| {
            component
                .as_os_str()
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| IntegrityError::NonUtf8Path(path.to_owned()))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|parts| parts.join("/"))
}

/// Fields that name the project rather than its dependencies. None of them can
/// change how installed code behaves, so none of them belong in a fingerprint
/// whose only job is to say whether the execution context moved.
const RELEASE_METADATA: &[&str] = &[
    "author",
    "authors",
    "bugs",
    "categories",
    "classifiers",
    "contributors",
    "description",
    "documentation",
    "funding",
    "homepage",
    "keywords",
    "license",
    "license-file",
    "maintainers",
    "man",
    "readme",
    "repository",
    "urls",
    "version",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum ManifestKind {
    PackageJson,
    PackageLock,
    CargoToml,
    PyprojectToml,
}

fn manifest_kind(path: &Path) -> Option<ManifestKind> {
    match path.file_name()?.to_str()? {
        "package.json" => Some(ManifestKind::PackageJson),
        "package-lock.json" | "npm-shrinkwrap.json" => Some(ManifestKind::PackageLock),
        "Cargo.toml" => Some(ManifestKind::CargoToml),
        "pyproject.toml" => Some(ManifestKind::PyprojectToml),
        _ => None,
    }
}

/// The part of a manifest that decides behaviour, in a canonical encoding.
///
/// Only release metadata is dropped, and only from the tables that describe
/// this project. Every other field survives, including one a future npm or
/// cargo invents, so an unrecognised key is conservative by default. A lockfile
/// keeps every dependency's version and loses only the project's own, which it
/// mirrors from `package.json`.
fn behavioural_manifest(kind: ManifestKind, raw: &[u8]) -> Option<Vec<u8>> {
    let mut value: serde_json::Value = match kind {
        ManifestKind::PackageJson | ManifestKind::PackageLock => {
            serde_json::from_slice(raw).ok()?
        }
        ManifestKind::CargoToml | ManifestKind::PyprojectToml => {
            let text = std::str::from_utf8(raw).ok()?;
            serde_json::to_value(toml::from_str::<toml::Value>(text).ok()?)
                .expect("a TOML value is JSON")
        }
    };
    match kind {
        ManifestKind::PackageJson => strip_metadata(&mut value, &[]),
        // A lockfile repeats this project's own version at its root and again
        // in `packages[""]`. Every other entry is a real dependency whose
        // version must still be hashed.
        ManifestKind::PackageLock => {
            strip_metadata(&mut value, &[]);
            strip_metadata(&mut value, &["packages", ""]);
        }
        ManifestKind::CargoToml => {
            strip_metadata(&mut value, &["package"]);
            strip_metadata(&mut value, &["workspace", "package"]);
        }
        ManifestKind::PyprojectToml => {
            strip_metadata(&mut value, &["project"]);
            strip_metadata(&mut value, &["tool", "poetry"]);
        }
    }
    let mut bytes = Vec::new();
    canonical(&value, &mut bytes);
    Some(bytes)
}

fn strip_metadata(value: &mut serde_json::Value, path: &[&str]) {
    let mut table = value;
    for key in path {
        match table.get_mut(*key) {
            Some(next) => table = next,
            None => return,
        }
    }
    let Some(table) = table.as_object_mut() else {
        return;
    };
    for key in RELEASE_METADATA {
        table.remove(*key);
    }
}

/// A length-prefixed, key-sorted encoding, so the digest does not move when a
/// formatter reorders keys or rewrites whitespace.
fn canonical(value: &serde_json::Value, out: &mut Vec<u8>) {
    match value {
        serde_json::Value::Null => out.push(0),
        serde_json::Value::Bool(flag) => out.extend([1, u8::from(*flag)]),
        serde_json::Value::Number(number) => tagged(out, 2, number.to_string().as_bytes()),
        serde_json::Value::String(text) => tagged(out, 3, text.as_bytes()),
        serde_json::Value::Array(items) => {
            tagged(out, 4, &(items.len() as u64).to_le_bytes());
            for item in items {
                canonical(item, out);
            }
        }
        serde_json::Value::Object(table) => {
            let mut keys = table.keys().collect::<Vec<_>>();
            keys.sort();
            tagged(out, 5, &(keys.len() as u64).to_le_bytes());
            for key in keys {
                tagged(out, 6, key.as_bytes());
                canonical(&table[key], out);
            }
        }
    }
}

fn tagged(out: &mut Vec<u8>, tag: u8, bytes: &[u8]) {
    out.push(tag);
    out.extend((bytes.len() as u64).to_le_bytes());
    out.extend(bytes);
}

fn digest_files(
    root: &Path,
    paths: impl IntoIterator<Item = PathBuf>,
) -> Result<String, IntegrityError> {
    digest_paths(root, paths, false, None)
}

/// Digest a set of files the way this module digests any set of files.
///
/// This is not a run's source fingerprint and cannot be compared with one. That
/// fingerprint keys the instrumented build cache, so it deliberately covers
/// every file the frontend may rewrite and reuse, which is wider than any
/// caller here is describing.
///
/// Exported so a caller outside a run gets the same construction rather than a
/// second one: two copies of a hash agree until one of them is changed.
pub fn digest_source_files(
    root: &Path,
    paths: impl IntoIterator<Item = PathBuf>,
) -> Result<String, IntegrityError> {
    digest_files(root, paths)
}

/// Dependency manifests, hashed by what they say rather than by their bytes.
///
/// A manifest carries two unrelated things: what the project depends on, and
/// how the project describes itself. Hashing both means every release
/// invalidates every claim in the map, because a manifest is where the version
/// number lives. Across supergateway's last sixty commits thirty percent
/// touched a manifest, and seven of those eighteen changed nothing but a
/// version string.
fn digest_manifests(
    root: &Path,
    paths: impl IntoIterator<Item = PathBuf>,
) -> Result<String, IntegrityError> {
    digest_paths(root, paths, true, None)
}

/// The digest of a set of files, each by its name in the project and what it
/// holds, in the order of the names.
#[derive(Default)]
struct FilesDigest(Sha256);

impl FilesDigest {
    fn begin(&mut self, name: &str) {
        self.0.update(name.as_bytes());
        self.0.update([0]);
    }

    fn holds(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn end(&mut self) {
        self.0.update([0]);
    }

    fn finish(self) -> String {
        format!("{:x}", self.0.finalize())
    }
}

/// What a manifest says ([`behavioural_manifest`]). One that cannot be parsed
/// is hashed by its bytes, which keeps an unfamiliar or malformed file
/// conservative.
fn meaning(path: &Path, bytes: &[u8]) -> Option<Vec<u8>> {
    behavioural_manifest(manifest_kind(path)?, bytes)
}

fn digest_paths(
    root: &Path,
    paths: impl IntoIterator<Item = PathBuf>,
    manifests: bool,
    captured: Option<&Files>,
) -> Result<String, IntegrityError> {
    let paths = paths.into_iter().collect::<BTreeSet<_>>();
    let mut labeled = paths
        .into_iter()
        .map(|path| local_path(root, &path).map(|label| (label, path)))
        .collect::<Result<Vec<_>, _>>()?;
    labeled.sort_by(|left, right| left.0.cmp(&right.0));
    let mut digest = FilesDigest::default();
    let mut buffer = [0_u8; 128 * 1024];
    for (label, path) in labeled {
        let metadata = fs::symlink_metadata(&path).map_err(|source| io_error(&path, source))?;
        if !metadata.file_type().is_file() {
            return Err(IntegrityError::UnsafeFile(path));
        }
        digest.begin(&label);
        let manifest = manifests && manifest_kind(&path).is_some();
        let said = manifest
            .then(|| fs::read(&path).ok())
            .flatten()
            .and_then(|bytes| meaning(&path, &bytes));
        if let Some(text) = captured.and_then(|files| files.get(&label)) {
            digest.holds(text.as_bytes());
        } else if let Some(said) = said {
            digest.holds(&said);
        } else {
            // fault-site: integrity.digest-paths
            let mut file = fs::open(&path).map_err(|source| io_error(&path, source))?;
            loop {
                // fault-site: integrity.digest-paths.read
                let read = fs::read_from(&mut file, &mut buffer)
                    .map_err(|source| io_error(&path, source))?;
                if read == 0 {
                    break;
                }
                digest.holds(&buffer[..read]);
            }
        }
        digest.end();
    }
    Ok(digest.finish())
}

fn domain_hash(domain: &str, fields: &[(&str, &[u8])]) -> String {
    let mut hash = Sha256::new();
    hash.update(domain.as_bytes());
    hash.update([0]);
    for (name, value) in fields {
        hash.update((*name).len().to_le_bytes());
        hash.update(name.as_bytes());
        hash.update(value.len().to_le_bytes());
        hash.update(value);
    }
    format!("{:x}", hash.finalize())
}

fn source_file(path: &Path) -> bool {
    let lower = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    [
        ".js", ".jsx", ".ts", ".tsx", ".cjs", ".cjsx", ".cts", ".ctsx", ".mjs", ".mjsx", ".mts",
        ".mtsx",
    ]
    .iter()
    .any(|extension| lower.ends_with(extension))
}

fn skipped_directory(name: &str) -> bool {
    [
        ".cache",
        ".git",
        ".mcdc-pool",
        ".next",
        ".nuxt",
        ".output",
        ".supercov",
        "build",
        "coverage",
        "dist",
        "node_modules",
        "out",
        "playwright-report",
        "results",
        "test-results",
        "vendor",
    ]
    .contains(&name)
}

fn owned_workspace_store(path: &Path) -> bool {
    crate::workspace::owned_workspace_path(path)
}

/// Whether a source file is a test by its path in the project.
fn test_file(root: &Path, path: &Path) -> bool {
    let local = path.strip_prefix(root).unwrap_or(path).to_string_lossy();
    local
        .to_ascii_lowercase()
        .split(['/', '\\', '_', '.', '-'])
        .any(|part| matches!(part, "test" | "spec"))
}

/// The project's own directories of tests, where every source file is one.
const TEST_DIRECTORIES: &[&str] = &["test", "tests", "__tests__"];

/// Lockfiles at the project's root.
const ROOT_LOCKFILES: &[&str] = &[
    "package-lock.json",
    "npm-shrinkwrap.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
];

/// What a directory's files are to a walk of the project.
#[derive(Clone, Copy)]
struct Within {
    /// Every source file is a test.
    tests: bool,
    /// Its manifests and configuration are the project's.
    project: bool,
}

/// The files of a JavaScript project, but for its sources, that decide what
/// its tests do.
#[derive(Debug, Default)]
pub(crate) struct ProjectFiles {
    tests: Vec<PathBuf>,
    dependencies: Vec<PathBuf>,
    configuration: Vec<PathBuf>,
}

impl ProjectFiles {
    /// Those of the project at `root`, found in one walk. A link is not
    /// followed.
    pub(crate) fn of(root: &Path) -> Result<Self, IntegrityError> {
        let mut found = Self::default();
        match fs::symlink_metadata(root) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => return Err(IntegrityError::UnsafeFile(root.to_owned())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(found),
            Err(source) => return Err(io_error(root, source)),
        }
        let within = Within {
            tests: false,
            project: true,
        };
        found.walk(root, root, within)?;
        // One that is a link is what it leads to, as package managers read it.
        let lockfiles = ROOT_LOCKFILES.iter().map(|name| root.join(name));
        found
            .dependencies
            .extend(lockfiles.filter(|path| path.is_file()));
        Ok(found)
    }

    fn walk(
        &mut self,
        root: &Path,
        directory: &Path,
        within: Within,
    ) -> Result<(), IntegrityError> {
        // fault-site: integrity.walk-files
        let mut entries = fs::read_dir(directory)
            .map_err(|source| io_error(directory, source))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|source| io_error(directory, source))?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            // fault-site: integrity.walk-files.file-type
            let file_type = fs::file_type(&entry).map_err(|source| io_error(&path, source))?;
            if file_type.is_file() {
                self.take(root, path, within);
            } else if file_type.is_dir() {
                let name = entry.file_name();
                let name = name.to_str().unwrap_or_default();
                if name.starts_with('.') || skipped_directory(name) {
                    continue;
                }
                let own_tests = directory == root && TEST_DIRECTORIES.contains(&name);
                // A repository of its own, or a copy Supercov made, is not
                // the project: only where it is the project's directory of
                // tests are its tests.
                let project = !path.join(".git").exists() && !owned_workspace_store(&path);
                if project || own_tests {
                    let within = Within {
                        tests: within.tests || own_tests,
                        project: within.project && project,
                    };
                    self.walk(root, &path, within)?;
                }
            }
        }
        Ok(())
    }

    /// Notes the file at `path` as each kind it is.
    fn take(&mut self, root: &Path, path: PathBuf, within: Within) {
        let test = source_file(&path) && (within.tests || test_file(root, &path));
        self.tests.extend(test.then(|| path.clone()));
        if within.project {
            let manifest = path.file_name().is_some_and(|name| name == "package.json");
            self.dependencies.extend(manifest.then(|| path.clone()));
            self.configuration
                .extend(configuration_file(&path).then_some(path));
        }
    }
}

pub(crate) fn configuration_file(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if formatting_only(&name) {
        return false;
    }
    name == ".npmrc"
        || name == "bunfig.toml"
        || (name.starts_with("tsconfig") && name.ends_with(".json"))
        || name.contains(".config.")
        || name.starts_with(".babelrc.")
}

/// Linters and formatters do not change what the code does when it runs, so
/// editing their settings is not a change of execution context. Counting it as
/// one meant a Prettier tweak invalidated every flow in the map. Transpiler
/// configuration is a different matter and stays: Babel and tsconfig decide
/// what actually executes.
fn formatting_only(name: &str) -> bool {
    let stem = name.strip_prefix('.').unwrap_or(name);
    stem.starts_with("eslint") || stem.starts_with("prettier")
}

/// Files whose content already reaches the run fingerprint, for any language
/// Supercov supports.
///
/// When one of these changes the whole map is marked dirty, so a flow that also
/// names one in `watch` buys nothing. Worse, it teaches the author a model of
/// the tool that is not true: that per-flow watching is what catches dependency
/// drift.
const TRACKED_MANIFESTS: &[&str] = &[
    "Cargo.lock",
    "Cargo.toml",
    "Gemfile",
    "Gemfile.lock",
    "Pipfile",
    "Pipfile.lock",
    "bun.lock",
    "bun.lockb",
    "composer.json",
    "composer.lock",
    "npm-shrinkwrap.json",
    "package-lock.json",
    "package.json",
    "pdm.lock",
    "pnpm-lock.yaml",
    "poetry.lock",
    "pubspec.lock",
    "pubspec.yaml",
    "pyproject.toml",
    "setup.cfg",
    "setup.py",
    "uv.lock",
    "yarn.lock",
    ".ruby-version",
    ".tool-versions",
];

/// A dependency manifest or lockfile, for any language Supercov supports.
///
/// These already have a dedicated signal: the run's dependency fingerprint,
/// which reads what a manifest declares rather than its bytes. Reporting their
/// raw bytes a second time would say a release changed something when it
/// changed nothing.
pub fn tracked_manifest(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    TRACKED_MANIFESTS.contains(&name)
        || name.ends_with(".gemspec")
        || (name.starts_with("requirements") && name.ends_with(".txt"))
}

pub fn globally_tracked(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    tracked_manifest(name) || configuration_file(Path::new(name))
}

/// The configuration files below `root` as the fingerprint walks for them,
/// without the ones a project names elsewhere.
pub(crate) fn walked_configuration_files(root: &Path) -> Result<Vec<PathBuf>, IntegrityError> {
    ProjectFiles::of(root).map(|files| files.configuration)
}

/// What `git` says of the checkout at `root`, one command's whole output.
fn git(root: &Path, arguments: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(arguments)
        .current_dir(root)
        .launch_output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn git_integrity(root: &Path) -> Option<GitIntegrity> {
    // One process says all three; counting the commits between the branch and
    // its upstream would walk the history for a number nothing reads.
    let status = git(
        root,
        &["status", "--porcelain=v2", "--branch", "--no-ahead-behind"],
    );
    let Some(status) = status else {
        // An index git cannot read still has a commit beside it.
        let revision = git(root, &["rev-parse", "HEAD"])?;
        return Some(GitIntegrity {
            branch: git(root, &["symbolic-ref", "--quiet", "--short", "HEAD"])
                .map(|branch| branch.trim().to_owned()),
            revision: Some(revision.trim().to_owned()),
            dirty: true,
        });
    };
    // `(initial)` before the first commit, and `(detached)` on no branch.
    let header = |name: &str| {
        status
            .lines()
            .find_map(|line| {
                line.strip_prefix("# branch.")
                    .and_then(|line| line.strip_prefix(name))
            })
            .filter(|value| !value.starts_with('('))
            .map(str::to_owned)
    };
    Some(GitIntegrity {
        branch: header("head "),
        revision: header("oid "),
        dirty: !status
            .lines()
            .filter(|line| !line.starts_with("# "))
            .all(|line| not_a_change(root, line)),
    })
}

/// [`git_integrity`] on a core of its own: git reads the whole checkout, and
/// so does the fingerprint beside it. Where the run ends without the answer,
/// it has waited for it all the same: git would still be in the project's
/// folder, with the index locked for the command after Supercov's.
pub(crate) struct GitBeside(Option<crate::threads::Thread<Option<GitIntegrity>>>);

impl GitBeside {
    pub(crate) fn of(root: &Path) -> Self {
        let root = root.to_owned();
        Self(Some(crate::threads::spawn(move || git_integrity(&root))))
    }

    pub(crate) fn said(mut self) -> Option<GitIntegrity> {
        let asked = self.0.take();
        asked.and_then(|git| git.join().unwrap_or_else(crate::threads::rethrow))
    }
}

impl Drop for GitBeside {
    fn drop(&mut self) {
        let _ = self.0.take().map(crate::threads::Thread::join);
    }
}

/// Lockfiles an install rewrites: no line of one is code a change holds.
const LOCKFILES: &[&str] = &[
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "bun.lockb",
    "Gemfile.lock",
    "poetry.lock",
    "uv.lock",
    "Pipfile.lock",
    "Cargo.lock",
    "go.sum",
    "composer.lock",
    "packages.lock.json",
    "pubspec.lock",
];

/// Directories package managers install into, where a project does not
/// ignore them: `bundle config set path vendor/bundle`, a virtual
/// environment, `node_modules`.
const INSTALL_DIRECTORIES: &[&str] = &[
    "node_modules/",
    "bower_components/",
    "jspm_packages/",
    ".bundle/",
    "vendor/bundle/",
    ".venv/",
    "venv/",
    "__pypackages__/",
    ".pnpm-store/",
    ".yarn/",
    ".dart_tool/",
];

/// Whether an entry of `git status --porcelain=v2` is no change to what the
/// project is made of: a lockfile an install rewrote, or a directory a
/// package manager installed into. A run measured with only those is
/// measured on its commit.
fn not_a_change(root: &Path, line: &str) -> bool {
    let Some(untracked) = line.strip_prefix("? ") else {
        // Its state, modes and objects come before the path, and a rename's
        // earlier path after it.
        let before = match line.as_bytes().first() {
            Some(b'1') => 8,
            Some(b'2') => 9,
            _ => 10,
        };
        let path = line.splitn(before + 1, ' ').nth(before).unwrap_or_default();
        let path = path.split('\t').next().unwrap_or(path).trim_matches('"');
        let name = path.rsplit('/').next().unwrap_or(path);
        return LOCKFILES.contains(&name);
    };
    let path = untracked.trim_matches('"');
    // Git names an untracked directory once, at its top (`vendor/`).
    INSTALL_DIRECTORIES
        .iter()
        .any(|directory| path == *directory || path.ends_with(&format!("/{directory}")))
        || crate::php_project::installed_by_composer(&root.join(path))
        || root.join(path).join("CMakeCache.txt").is_file()
        || (path.ends_with('/')
            // Git lists no empty directory.
            && fs::read_dir(root.join(path)).is_ok_and(|entries| {
                let mut entries = entries.flatten();
                entries.all(|entry| {
                        let inner = format!("{path}{}/", entry.file_name().to_string_lossy());
                        entry.path().is_dir()
                            && INSTALL_DIRECTORIES
                                .iter()
                                .any(|directory| inner.ends_with(directory))
                    })
            }))
}

/// Kinds of files a JavaScript run is fingerprinted by. A file can be of
/// several: a configuration among the tests is both.
const SOURCE: u8 = 1;
const TEST: u8 = 2;
const DEPENDENCY: u8 = 4;
const CONFIGURATION: u8 = 8;

/// A file a run is fingerprinted by.
struct InputFile {
    path: PathBuf,
    kinds: u8,
}

/// What a JavaScript run is fingerprinted by: its files, each read once, so
/// that what is measured, what is recorded of it and what the fingerprint is
/// of are the same bytes.
pub(crate) struct JavascriptInputs {
    /// The text of each file of the project that has one.
    pub(crate) captured: Arc<Inputs>,
    /// What the others hold: a file that is not UTF-8, and a lockfile that is
    /// a link out of the project.
    others: BTreeMap<String, Vec<u8>>,
    /// The kinds of each, by its name.
    kinds: BTreeMap<String, u8>,
    source_files: usize,
}

impl JavascriptInputs {
    /// Reads the sources of `project`, at `root`, and its other `files`.
    pub(crate) fn read(
        root: &Path,
        project: &CoverageProject,
        files: ProjectFiles,
    ) -> Result<Self, IntegrityError> {
        let ProjectFiles {
            tests,
            dependencies,
            mut configuration,
        } = files;
        configuration.extend(
            [
                project.playwright_config.as_ref(),
                project.vitest_config.as_ref(),
                project.jest_config.as_ref(),
            ]
            .into_iter()
            .flatten()
            .cloned(),
        );
        // Scope entries outside the instrumented set still execute in the run,
        // and ones that carry assertions or capability imports are rewritten
        // and cached. Everything the frontend may cache must feed the
        // fingerprint, or an edit to such a file would be overwritten by a
        // stale cached copy. Entries that another domain already digests stay
        // out of the source domain so each stale reason keeps naming exactly
        // one kind of change.
        //
        // Generated outputs stay out too. A theme extension's hashed bundles
        // are rebuilt by the wrapped command and synced back into the project,
        // with a new name every build, so digesting them marked every run
        // stale with "instrumented source changed" the moment it finished --
        // while nothing instrumented had changed at all.
        let covered_elsewhere = tests
            .iter()
            .chain(&dependencies)
            .chain(&configuration)
            .cloned()
            .collect::<BTreeSet<_>>();
        let sources = project.source_files.iter().map(|file| root.join(file));
        let sources = sources.chain(
            project
                .source_scope
                .entries
                .iter()
                .filter(|entry| !entry.is_generated_output())
                .map(|entry| root.join(&entry.file))
                .filter(|path| !covered_elsewhere.contains(path)),
        );
        let bases = crate::typescript_imports::config_paths(root, &project.source_files);
        let kinds = [
            (SOURCE, sources.collect::<Vec<_>>()),
            (TEST, tests),
            (DEPENDENCY, dependencies),
            (CONFIGURATION, configuration),
            (CONFIGURATION, bases.into_iter().collect()),
        ];
        let mut files = BTreeMap::<String, InputFile>::new();
        for (kind, path) in kinds
            .into_iter()
            .flat_map(|(kind, paths)| paths.into_iter().map(move |path| (kind, path)))
        {
            let file = files
                .entry(local_path(root, &path)?)
                .or_insert(InputFile { path, kinds: 0 });
            file.kinds |= kind;
        }
        // Where it cannot be resolved, neither can the files below it.
        let real = canonicalize_simplified(root).unwrap_or(root.to_owned());
        let listed = files.iter().collect::<Vec<_>>();
        let read =
            crate::threads::parallel_map_up_to(&listed, listed.len().div_ceil(16), |(_, file)| {
                text_or_bytes(&real, file)
            });
        let read = read.into_iter().collect::<Result<Vec<_>, _>>()?;
        let mut captured = Files::new();
        let mut others = BTreeMap::new();
        let mut kinds = BTreeMap::new();
        for ((name, file), read) in files.into_iter().zip(read) {
            kinds.insert(name.clone(), file.kinds);
            match read {
                Ok(text) => drop(captured.insert(name, text)),
                Err(bytes) => drop(others.insert(name, bytes)),
            }
        }
        Ok(Self {
            captured: Arc::new(Inputs {
                language: "javascript".into(),
                files: captured,
            }),
            others,
            kinds,
            source_files: project.source_files.len(),
        })
    }

    fn of_kind(&self, kind: u8) -> impl Iterator<Item = &String> {
        self.kinds
            .iter()
            .filter(move |(_, kinds)| **kinds & kind != 0)
            .map(|(name, _)| name)
    }

    /// The digest of the files of one kind, made as [`digest_paths`] makes it.
    fn digest(&self, kind: u8) -> String {
        let mut digest = FilesDigest::default();
        for name in self.of_kind(kind) {
            let text = self.captured.files.get(name).map(String::as_bytes);
            let bytes = text.unwrap_or_else(|| &self.others[name]);
            let said = (kind == DEPENDENCY)
                .then(|| meaning(Path::new(name), bytes))
                .flatten();
            digest.begin(name);
            digest.holds(said.as_deref().unwrap_or(bytes));
            digest.end();
        }
        digest.finish()
    }

    /// The run's fingerprint, without the state of its checkout.
    pub(crate) fn integrity(
        &self,
        frontend: &FrontendIntegrityInputs,
    ) -> Result<RunIntegrity, IntegrityError> {
        if !valid_sha256(&frontend.engine_instrumenter_sha256) {
            return Err(IntegrityError::InvalidEngineDigest("instrumenter engine"));
        }
        if !valid_sha256(&frontend.engine_execution_sha256) {
            return Err(IntegrityError::InvalidEngineDigest("execution engine"));
        }
        let [source, tests, dependencies, configuration] =
            [SOURCE, TEST, DEPENDENCY, CONFIGURATION].map(|kind| self.digest(kind));
        let frontend_instrumenter =
            digest_files(&frontend.root, frontend.instrumenter_files.iter().cloned())?;
        let frontend_execution =
            digest_files(&frontend.root, frontend.execution_files.iter().cloned())?;
        let instrumenter = domain_hash(
            "supercov-run-instrumenter-v1",
            &[
                ("language", frontend.language.as_bytes()),
                ("version", frontend.version.as_bytes()),
                ("engine", frontend.engine_instrumenter_sha256.as_bytes()),
                ("shim", frontend_instrumenter.as_bytes()),
                // The runtime shim decides what evidence looks like, so it is part
                // of who instrumented the run rather than of the run's setup.
                (
                    "executionEngine",
                    frontend.engine_execution_sha256.as_bytes(),
                ),
                ("executionShim", frontend_execution.as_bytes()),
            ],
        );
        // `execution` describes the run's setup, not who instrumented it. Supercov's
        // own source used to be folded in here as well, so upgrading Supercov made
        // every stored run stale for a checkout that had not changed. Its identity
        // still lives in `instrumenter`, which the build caches and run merging
        // consult directly.
        let execution = domain_hash(
            "supercov-run-execution-v1",
            &[
                ("language", frontend.language.as_bytes()),
                ("version", frontend.version.as_bytes()),
                ("source", source.as_bytes()),
                ("dependencies", dependencies.as_bytes()),
                ("configuration", configuration.as_bytes()),
                // Supercov once inferred settings for a build it ran. The field
                // stays in the hash, empty, so a run stored before still compares
                // equal to the same checkout now.
                ("buildEnvironment", &[]),
            ],
        );
        let combined = domain_hash(
            "supercov-run-combined-v1",
            &[
                ("language", frontend.language.as_bytes()),
                ("version", frontend.version.as_bytes()),
                ("source", source.as_bytes()),
                ("tests", tests.as_bytes()),
                ("dependencies", dependencies.as_bytes()),
                ("configuration", configuration.as_bytes()),
                ("instrumenter", instrumenter.as_bytes()),
            ],
        );
        Ok(RunIntegrity {
            schema_version: RUN_INTEGRITY_SCHEMA_VERSION,
            instrumenter_version: frontend.version.clone(),
            git: None,
            fingerprint: RunFingerprint {
                algorithm: "sha256".into(),
                source,
                tests,
                dependencies,
                configuration,
                instrumenter,
                execution,
                combined,
                source_files: self.source_files,
                test_files: self.of_kind(TEST).count(),
            },
            stale: None,
            stale_reasons: None,
        })
    }
}

/// The text of `file`, or its bytes where it is no text of the project at
/// `real`: not UTF-8, or a lockfile that is a link out of it.
fn text_or_bytes(real: &Path, file: &InputFile) -> Result<Result<String, Vec<u8>>, IntegrityError> {
    let InputFile { path, kinds } = file;
    // What a walk found lies behind no link; a configuration the command
    // names, or a lockfile, can.
    let outside = kinds & (DEPENDENCY | CONFIGURATION) != 0
        // fault-site: integrity.real-path
        && !canonicalize_simplified(path)
            .map_err(|source| io_error(path, source))?
            .starts_with(real);
    if outside && kinds & CONFIGURATION != 0 {
        return Err(IntegrityError::OutsideRoot {
            root: real.to_owned(),
            path: path.clone(),
        });
    }
    // fault-site: integrity.read
    let bytes = fs::read(path).map_err(|source| io_error(path, source))?;
    if outside {
        return Ok(Err(bytes));
    }
    // A file that is not UTF-8 has no text to fingerprint by declaration or
    // to show: it is not among those the run records.
    Ok(String::from_utf8(bytes).map_err(std::string::FromUtf8Error::into_bytes))
}

pub fn create_run_integrity(
    root: &Path,
    project: &CoverageProject,
    frontend: &FrontendIntegrityInputs,
) -> Result<RunIntegrity, IntegrityError> {
    let git = GitBeside::of(root);
    let inputs = JavascriptInputs::read(root, project, ProjectFiles::of(root)?)?;
    let mut integrity = inputs.integrity(frontend)?;
    integrity.git = git.said();
    Ok(integrity)
}

/// Language-neutral integrity construction for frontends whose discovery does
/// not use the JavaScript `CoverageProject` compatibility structure.
pub fn create_explicit_run_integrity(
    root: &Path,
    inputs: &ExplicitIntegrityInputs,
    frontend: &FrontendIntegrityInputs,
) -> Result<RunIntegrity, IntegrityError> {
    let git = GitBeside::of(root);
    let mut integrity = explicit_run_integrity(root, inputs, frontend)?;
    integrity.git = git.said();
    Ok(integrity)
}

/// [`create_explicit_run_integrity`] without what git says, for a run that
/// asked it already and takes the answer when its tests start.
pub(crate) fn explicit_run_integrity(
    root: &Path,
    inputs: &ExplicitIntegrityInputs,
    frontend: &FrontendIntegrityInputs,
) -> Result<RunIntegrity, IntegrityError> {
    fingerprint_inputs(root, inputs, frontend, None)
}

/// Read the source text once for a new run. Only this call can reuse its
/// own capture. A later check of the run always opens the current files.
pub(crate) fn capture_run_inputs(
    root: &Path,
    inputs: &ExplicitIntegrityInputs,
    frontend: &FrontendIntegrityInputs,
) -> Result<(Inputs, RunIntegrity), String> {
    let paths = inputs.assertion_paths();
    // Capture uses slash-separated display names. If a literal backslash
    // or a lossy conversion can give two files the same name, read each
    // by its original path for the fingerprint.
    let distinct = paths
        .iter()
        .all(|path| path.to_str().is_some_and(|s| !s.contains('\\')));
    let sources = crate::source_capture::capture(root, &frontend.language, paths)?;
    let integrity = fingerprint_inputs(root, inputs, frontend, distinct.then_some(&sources.files))
        .map_err(|error| error.to_string())?;
    Ok((sources, integrity))
}

fn fingerprint_inputs(
    root: &Path,
    inputs: &ExplicitIntegrityInputs,
    frontend: &FrontendIntegrityInputs,
    captured: Option<&Files>,
) -> Result<RunIntegrity, IntegrityError> {
    if !valid_sha256(&frontend.engine_instrumenter_sha256) {
        return Err(IntegrityError::InvalidEngineDigest("instrumenter engine"));
    }
    if !valid_sha256(&frontend.engine_execution_sha256) {
        return Err(IntegrityError::InvalidEngineDigest("execution engine"));
    }
    let digest = |paths: &[PathBuf]| {
        digest_paths(
            root,
            paths.iter().map(|path| root.join(path)),
            false,
            captured,
        )
    };
    let source = digest(&inputs.source_files)?;
    // Rust's are the same files: any source may hold tests.
    let tests = if inputs.test_files == inputs.source_files {
        source.clone()
    } else {
        digest(&inputs.test_files)?
    };
    let dependencies = digest_manifests(
        root,
        inputs.dependency_files.iter().map(|path| root.join(path)),
    )?;
    let configuration = digest_files(
        root,
        inputs
            .configuration_files
            .iter()
            .map(|path| root.join(path)),
    )?;
    let frontend_instrumenter =
        digest_files(&frontend.root, frontend.instrumenter_files.iter().cloned())?;
    let frontend_execution =
        digest_files(&frontend.root, frontend.execution_files.iter().cloned())?;
    let instrumenter = domain_hash(
        "supercov-run-instrumenter-v1",
        &[
            ("language", frontend.language.as_bytes()),
            ("version", frontend.version.as_bytes()),
            ("engine", frontend.engine_instrumenter_sha256.as_bytes()),
            ("shim", frontend_instrumenter.as_bytes()),
            // The runtime shim decides what evidence looks like, so it is part
            // of who instrumented the run rather than of the run's setup.
            (
                "executionEngine",
                frontend.engine_execution_sha256.as_bytes(),
            ),
            ("executionShim", frontend_execution.as_bytes()),
        ],
    );
    // `execution` describes the run's setup, not who instrumented it. Supercov's
    // own source used to be folded in here as well, so upgrading Supercov made
    // every stored run stale for a checkout that had not changed. Its identity
    // still lives in `instrumenter`, which the build caches and run merging
    // consult directly.
    let execution = domain_hash(
        "supercov-run-execution-v1",
        &[
            ("language", frontend.language.as_bytes()),
            ("version", frontend.version.as_bytes()),
            ("source", source.as_bytes()),
            ("dependencies", dependencies.as_bytes()),
            ("configuration", configuration.as_bytes()),
            ("executionConfiguration", &inputs.execution_configuration),
        ],
    );
    let combined = domain_hash(
        "supercov-run-combined-v1",
        &[
            ("language", frontend.language.as_bytes()),
            ("version", frontend.version.as_bytes()),
            ("source", source.as_bytes()),
            ("tests", tests.as_bytes()),
            ("dependencies", dependencies.as_bytes()),
            ("configuration", configuration.as_bytes()),
            ("instrumenter", instrumenter.as_bytes()),
            ("execution", execution.as_bytes()),
        ],
    );
    Ok(RunIntegrity {
        schema_version: RUN_INTEGRITY_SCHEMA_VERSION,
        instrumenter_version: format!("supercov-{}-{}", frontend.language, frontend.version),
        git: None,
        fingerprint: RunFingerprint {
            // The frozen store contract names the digest primitive here. The
            // domain-separation version belongs to the producer implementation,
            // not this wire field.
            algorithm: "sha256".into(),
            source,
            tests,
            dependencies,
            configuration,
            instrumenter,
            execution,
            combined,
            source_files: inputs.source_files.len(),
            test_files: inputs.test_files.len(),
        },
        stale: None,
        stale_reasons: None,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        fs,
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    use crate::{project_discovery::discover_coverage_project, run_store::compare_run_integrity};

    use super::*;

    /// A path whose name is not UTF-8 is named, not read as some other.
    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_utf8_is_refused_by_name() {
        use std::os::unix::ffi::OsStrExt;
        let root = std::path::Path::new("/root");
        let path = root.join(std::ffi::OsStr::from_bytes(b"\xff.js"));
        assert!(matches!(
            local_path(root, &path),
            Err(IntegrityError::NonUtf8Path(named)) if root.join(&named) == path
        ));
    }

    static TEMPORARY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn directory(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "supercov-integrity-{label}-{}-{nonce}-{}",
            std::process::id(),
            TEMPORARY_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn git_context_records_branch_and_local_changes_without_guessing_detached_heads() {
        let root = directory("git-context");
        assert!(git_integrity(&root).is_none());
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "--initial-branch=report-test"]);
        git(&[
            "-c",
            "user.name=Report Test",
            "-c",
            "user.email=report@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ]);
        let clean = git_integrity(&root).unwrap();
        assert_eq!(clean.branch.as_deref(), Some("report-test"));
        assert!(!clean.dirty);
        // What an install leaves is no change: a lockfile it rewrote, and
        // the directory it installed into where nothing ignores it.
        fs::create_dir_all(root.join("vendor/bundle/ruby")).unwrap();
        fs::write(root.join("vendor/bundle/ruby/gem.rb"), "").unwrap();
        fs::create_dir_all(root.join("app/node_modules/x")).unwrap();
        fs::write(root.join("app/node_modules/x/index.js"), "").unwrap();
        fs::write(root.join("yarn.lock"), "# v1\n").unwrap();
        // A tracked directory's own install directory is named in it.
        fs::write(root.join("app/keep.txt"), "").unwrap();
        git(&["add", "yarn.lock", "app/keep.txt"]);
        git(&[
            "-c",
            "user.name=R",
            "-c",
            "user.email=r@example.invalid",
            "commit",
            "-qm",
            "lock",
        ]);
        fs::write(root.join("yarn.lock"), "# v2\n").unwrap();
        let installed = git_integrity(&root).unwrap();
        assert!(!installed.dirty);
        // A directory that holds more than an install, or nothing, is a
        // change, as is an uncommitted file.
        fs::create_dir_all(root.join("vendor/own")).unwrap();
        fs::write(root.join("vendor/own/lib.rb"), "").unwrap();
        assert!(git_integrity(&root).unwrap().dirty);
        fs::remove_dir_all(root.join("vendor/own")).unwrap();
        fs::write(root.join("local.txt"), "uncommitted").unwrap();
        let dirty = git_integrity(&root).unwrap();
        assert!(dirty.dirty);
        assert!(!not_a_change(&root, "?"));
        assert!(!not_a_change(&root, "? empty/"));
        // What CMake builds in, by any name.
        fs::create_dir_all(root.join("out")).unwrap();
        assert!(!not_a_change(&root, "? out"));
        fs::write(root.join("out/CMakeCache.txt"), "").unwrap();
        assert!(not_a_change(&root, "? out"));
        // Composer's packages are where composer.json says, by any name.
        fs::create_dir_all(root.join("libraries/composer")).unwrap();
        fs::write(root.join("libraries/autoload.php"), "").unwrap();
        assert!(!not_a_change(&root, "? libraries/"));
        fs::write(root.join("libraries/composer/autoload_real.php"), "").unwrap();
        assert!(not_a_change(&root, "? libraries/"));
        // A lockfile renamed, and one two branches both changed.
        let objects = "0123456 0123456";
        assert!(not_a_change(
            &root,
            &format!("2 R. N... 100644 100644 100644 {objects} R100 a/yarn.lock\told name.txt")
        ));
        assert!(not_a_change(
            &root,
            &format!("u UU N... 100644 100644 100644 100644 {objects} 0123456 yarn.lock")
        ));
        assert!(!not_a_change(
            &root,
            &format!("1 .M N... 100644 100644 100644 {objects} not yarn.lock")
        ));
        // HEAD is the lockfile's commit now.
        let clean = installed;
        assert_eq!(dirty.revision, clean.revision);
        git(&["checkout", "--detach"]);
        let detached = git_integrity(&root).unwrap();
        assert!(detached.branch.is_none());
        assert_eq!(detached.revision, clean.revision);
        // Older stored runs remain readable without a branch field.
        let old: GitIntegrity = serde_json::from_value(serde_json::json!({
            "revision": clean.revision, "dirty": false
        }))
        .unwrap();
        assert!(old.branch.is_none());
        fs::remove_dir_all(root).unwrap();
    }

    const PACKAGE: &str = r#"{"name":"g","version":"1.0.0","dependencies":{"a":"^1.2.3"}}"#;
    const LOCK: &str = r#"{"name":"g","version":"1.0.0","packages":{"":{"name":"g","version":"1.0.0"},"node_modules/a":{"version":"1.2.3"}}}"#;
    const CARGO: &str =
        "[package]\nname = \"g\"\nversion = \"1.0.0\"\n\n[dependencies]\na = \"1.2.3\"\n";
    const PYPROJECT: &str =
        "[project]\nname = \"g\"\nversion = \"1.0.0\"\ndependencies = [\"a==1.2.3\"]\n";

    #[test]
    fn a_release_bump_leaves_a_manifest_digest_alone() {
        // A version number says what the project calls itself, not what it
        // depends on, and it lives in the same file as the dependencies. Hashing
        // it meant every release invalidated every claim in the map.
        for (kind, before, after) in [
            (
                ManifestKind::PackageJson,
                PACKAGE.to_owned(),
                PACKAGE.replace("1.0.0", "2.0.0"),
            ),
            (
                ManifestKind::PackageLock,
                LOCK.to_owned(),
                LOCK.replace("\"version\":\"1.0.0\"", "\"version\":\"2.0.0\""),
            ),
            (
                ManifestKind::CargoToml,
                CARGO.to_owned(),
                CARGO.replace("1.0.0", "2.0.0"),
            ),
            (
                ManifestKind::PyprojectToml,
                PYPROJECT.to_owned(),
                PYPROJECT.replace("1.0.0", "2.0.0"),
            ),
        ] {
            let stable = behavioural_manifest(kind, before.as_bytes());
            assert!(stable.is_some());
            assert_eq!(stable, behavioural_manifest(kind, after.as_bytes()));
        }
    }

    #[test]
    fn a_dependency_change_still_moves_a_manifest_digest() {
        // Dropping metadata must not drop the signal. A lockfile keeps every
        // dependency's version and loses only the project's own.
        for (kind, before, after) in [
            (
                ManifestKind::PackageJson,
                PACKAGE.to_owned(),
                PACKAGE.replace("^1.2.3", "^2.0.0"),
            ),
            (
                ManifestKind::PackageLock,
                LOCK.to_owned(),
                LOCK.replace(
                    "\"node_modules/a\":{\"version\":\"1.2.3\"}",
                    "\"node_modules/a\":{\"version\":\"9.9.9\"}",
                ),
            ),
            (
                ManifestKind::CargoToml,
                CARGO.to_owned(),
                CARGO.replace("a = \"1.2.3\"", "a = \"9.9.9\""),
            ),
            (
                ManifestKind::PyprojectToml,
                PYPROJECT.to_owned(),
                PYPROJECT.replace("a==1.2.3", "a==9.9.9"),
            ),
        ] {
            assert_ne!(
                behavioural_manifest(kind, before.as_bytes()),
                behavioural_manifest(kind, after.as_bytes())
            );
        }
    }

    #[test]
    fn the_dependency_fingerprint_survives_a_release_but_not_an_upgrade() {
        // The whole point, at the seam the fingerprint actually uses: cutting a
        // release must cost nothing, and changing a dependency must still cost
        // a recheck.
        let root = directory("manifest-fingerprint");
        let paths = || [root.join("package.json"), root.join("package-lock.json")];
        write(&root, "package.json", PACKAGE);
        write(&root, "package-lock.json", LOCK);
        let before = digest_manifests(&root, paths()).unwrap();

        write(&root, "package.json", &PACKAGE.replace("1.0.0", "2.0.0"));
        write(
            &root,
            "package-lock.json",
            &LOCK.replace("\"version\":\"1.0.0\"", "\"version\":\"2.0.0\""),
        );
        assert_eq!(
            before,
            digest_manifests(&root, paths()).unwrap(),
            "a release must not move the dependency fingerprint"
        );

        write(&root, "package.json", &PACKAGE.replace("^1.2.3", "^2.0.0"));
        assert_ne!(
            before,
            digest_manifests(&root, paths()).unwrap(),
            "an upgrade must still move it"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reformatting_a_manifest_leaves_its_digest_alone() {
        // Key order and whitespace are not meaning, and a formatter rewriting
        // either should not cost the author a re-acknowledgement.
        let reordered = r#"{"dependencies":{"a":"^1.2.3"},  "version":"1.0.0",
            "name":"g"}"#;
        assert_eq!(
            behavioural_manifest(ManifestKind::PackageJson, PACKAGE.as_bytes()),
            behavioural_manifest(ManifestKind::PackageJson, reordered.as_bytes())
        );
    }

    #[test]
    fn an_unreadable_manifest_falls_back_to_its_bytes() {
        // A file we cannot parse is hashed whole, so a format we do not
        // understand stays conservative instead of silently hashing nothing.
        assert!(behavioural_manifest(ManifestKind::PackageJson, b"{ not json").is_none());
        assert!(behavioural_manifest(ManifestKind::CargoToml, b"[[[").is_none());
        // A manifest that is no text, a null kept apart from false, a path
        // with no name, and a hash of no fields.
        assert!(behavioural_manifest(ManifestKind::CargoToml, &[0xff, 0xfe]).is_none());
        assert_ne!(
            behavioural_manifest(ManifestKind::PackageJson, b"{\"x\": null}"),
            behavioural_manifest(ManifestKind::PackageJson, b"{\"x\": false}")
        );
        assert!(manifest_kind(Path::new("/")).is_none());
        assert_ne!(domain_hash("a", &[]), domain_hash("b", &[]));
        let root = directory("manifest-fallback");
        write(&root, "package.json", "{ not json");
        let first = digest_manifests(&root, [root.join("package.json")]).unwrap();
        write(&root, "package.json", "{ still not json");
        assert_ne!(
            first,
            digest_manifests(&root, [root.join("package.json")]).unwrap()
        );
        // A `package` that is no table has no release metadata to drop.
        assert!(behavioural_manifest(ManifestKind::CargoToml, b"package = \"x\"\n").is_some());
        // A manifest that opens but cannot be read for its meaning is hashed
        // by its bytes; a path outside the root is refused.
        write(&root, "Cargo.toml", "[package]\nname = \"x\"\n");
        let cargo = [root.join("Cargo.toml")];
        let meant = digest_manifests(&root, cargo.clone()).unwrap();
        let bytes = crate::fault::during("fs.read", || digest_manifests(&root, cargo.clone()));
        assert_ne!(bytes.unwrap(), meant);
        assert!(digest_files(&root, [std::env::temp_dir().join("elsewhere")]).is_err());
        // A name that is no text is no manifest, where the system allows one.
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            assert!(manifest_kind(Path::new(std::ffi::OsStr::from_bytes(b"\xff"))).is_none());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn linter_and_formatter_settings_are_not_execution_context() {
        // Neither tool changes what runs, so neither belongs in a fingerprint
        // that answers whether the execution context moved. Transpiler config
        // is a different matter and stays.
        for inert in [
            ".prettierrc",
            ".prettierrc.json",
            "prettier.config.js",
            ".eslintrc",
            ".eslintrc.json",
            "eslint.config.mjs",
        ] {
            assert!(!configuration_file(Path::new(inert)), "{inert}");
        }
        for real in [
            "tsconfig.json",
            ".babelrc.js",
            "vite.config.ts",
            ".npmrc",
            "bunfig.toml",
        ] {
            assert!(configuration_file(Path::new(real)), "{real}");
        }
    }

    #[test]
    fn globally_tracked_names_what_the_fingerprint_already_covers() {
        for tracked in [
            "package-lock.json",
            "package.json",
            "Cargo.toml",
            "Gemfile.lock",
            "requirements-dev.txt",
            "supercov.gemspec",
            "tsconfig.json",
            "nested/pyproject.toml",
        ] {
            assert!(globally_tracked(tracked), "{tracked}");
        }
        for own in [
            "src/index.ts",
            "tests/helpers/gateway-process.ts",
            "README.md",
        ] {
            assert!(!globally_tracked(own), "{own}");
        }
    }

    #[test]
    fn names_that_only_resemble_configuration_or_manifests_are_neither() {
        assert!(!configuration_file(Path::new("tsconfig.txt")));
        assert!(!tracked_manifest("requirements.in"));
        assert!(!globally_tracked("docs/requirements.md"));
    }

    /// A repository whose status cannot be read (its index is damaged) is
    /// not claimed clean.
    #[test]
    fn a_repository_whose_status_cannot_be_read_is_not_called_clean() {
        let root = directory("git-damaged");
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "--initial-branch=report-test"]);
        git(&[
            "-c",
            "user.name=Report Test",
            "-c",
            "user.email=report@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ]);
        fs::write(root.join(".git/index"), "not an index").unwrap();
        let damaged = git_integrity(&root).unwrap();
        assert!(damaged.dirty);
        assert!(damaged.revision.is_some());
        fs::remove_dir_all(root).unwrap();
    }

    /// The configuration walk refuses a root that is a file, fails on one
    /// below a file, and finds nothing where there is nothing.
    #[cfg(unix)]
    #[test]
    fn a_configuration_root_that_is_no_directory_is_refused() {
        let root = directory("walk");
        write(&root, "notes.txt", "x");
        assert!(matches!(
            walked_configuration_files(&root.join("notes.txt")),
            Err(IntegrityError::UnsafeFile(_))
        ));
        // So does the digest of a file that is not there any more.
        assert!(matches!(
            digest_paths(&root, [root.join("absent.txt")], false, None),
            Err(IntegrityError::Io { .. })
        ));
        assert!(matches!(
            walked_configuration_files(&root.join("notes.txt/below")),
            Err(IntegrityError::Io { .. })
        ));
        assert!(
            walked_configuration_files(&root.join("missing"))
                .unwrap()
                .is_empty()
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// An engine digest must be 64 lowercase hex digits, for either kind
    /// of run, before anything is read.
    #[test]
    fn an_engine_digest_that_is_not_lowercase_sha256_is_refused() {
        let (root, shim) = fixture();
        let project = discover_coverage_project(&root, &BTreeMap::new(), &[]).unwrap();
        let inputs = ExplicitIntegrityInputs {
            source_files: Vec::new(),
            test_files: Vec::new(),
            dependency_files: Vec::new(),
            configuration_files: Vec::new(),
            execution_configuration: Vec::new(),
        };
        let good = "0123456789abcdef".repeat(4);
        assert!(valid_sha256(&good));
        for (instrumenter, execution, said) in [
            ("abc".to_owned(), good.clone(), "instrumenter engine"),
            ("A".repeat(64), good.clone(), "instrumenter engine"),
            (good.clone(), "g".repeat(64), "execution engine"),
        ] {
            let mut frontend = frontend(&shim);
            frontend.engine_instrumenter_sha256 = instrumenter;
            frontend.engine_execution_sha256 = execution;
            assert!(
                matches!(
                    create_run_integrity(&root, &project, &frontend),
                    Err(IntegrityError::InvalidEngineDigest(which)) if which == said
                ),
                "{said}"
            );
            assert!(
                matches!(
                    create_explicit_run_integrity(&root, &inputs, &frontend),
                    Err(IntegrityError::InvalidEngineDigest(which)) if which == said
                ),
                "{said}"
            );
        }
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    fn write(root: &Path, path: &str, contents: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn frontend(root: &Path) -> FrontendIntegrityInputs {
        FrontendIntegrityInputs {
            language: "javascript".into(),
            version: "javascript-v1".into(),
            root: root.to_owned(),
            instrumenter_files: vec![root.join("instrumenter.js")],
            execution_files: vec![root.join("runtime.mjs")],
            engine_instrumenter_sha256: env!("SUPERCOV_JS_FRONTEND_SOURCE_SHA256").into(),
            engine_execution_sha256: env!("SUPERCOV_SHARED_SOURCE_SHA256").into(),
        }
    }

    fn fixture() -> (PathBuf, PathBuf) {
        let root = directory("project");
        let shim = directory("shim");
        write(
            &root,
            "package.json",
            r#"{"scripts":{"build":"vite build","test":"node --test"}}"#,
        );
        write(&root, "package-lock.json", "lock");
        write(&root, "src/index.ts", "export const ready = true");
        write(&root, "tests/index.test.ts", "test('ready', () => {})");
        write(&root, "vite.config.ts", "export default {}");
        write(&root, ".cache/test262/fake.test.js", "ignored");
        write(
            &root,
            "supercov/.supercov-workspace-store",
            "Supercov instrumented workspace. Safe to delete.\n",
        );
        write(
            &root,
            "supercov/workspace/copy/tests/copied.test.ts",
            "ignored copied test",
        );
        write(&shim, "instrumenter.js", "instrument");
        write(&shim, "runtime.mjs", "runtime");
        (root, shim)
    }

    fn integrity(root: &Path, shim: &Path, environment: &BTreeMap<String, String>) -> RunIntegrity {
        let project = discover_coverage_project(root, environment, &[]).unwrap();
        create_run_integrity(root, &project, &frontend(shim)).unwrap()
    }

    /// Each input domain's file that cannot be opened fails the fingerprint,
    /// naming the file: a source, a test, a manifest, the configuration, and
    /// the frontend's instrumenter and runtime; for a project discovered, and
    /// for inputs a language names itself.
    #[cfg(unix)]
    #[test]
    fn each_input_domain_that_cannot_be_read_names_its_file() {
        let (root, shim) = fixture();
        let project = discover_coverage_project(&root, &BTreeMap::new(), &[]).unwrap();
        for (fault, file) in [
            ("fs.read#integrity.read", "package-lock.json"),
            ("fs.read#integrity.read@2", "package.json"),
            ("fs.read#integrity.read@3", "src/index.ts"),
            ("fs.read#integrity.read@4", "tests/index.test.ts"),
            ("fs.read#integrity.read@5", "vite.config.ts"),
            ("fs.open", "instrumenter.js"),
            ("fs.open@2", "runtime.mjs"),
        ] {
            let refused = crate::fault::during(fault, || {
                create_run_integrity(&root, &project, &frontend(&shim))
            });
            assert!(
                refused.is_err_and(|error| error.to_string().contains(file)),
                "{fault} {file}"
            );
        }
        write(
            &root,
            "Cargo.toml",
            "[package]\nname='fixture'\nversion='0.0.0'\n",
        );
        let inputs = ExplicitIntegrityInputs {
            source_files: vec!["src/index.ts".into()],
            test_files: vec!["tests/index.test.ts".into()],
            dependency_files: vec!["package-lock.json".into()],
            configuration_files: vec!["vite.config.ts".into()],
            execution_configuration: Vec::new(),
        };
        for (n, file) in [
            "tests/index.test.ts",
            "package-lock.json",
            "vite.config.ts",
            "instrumenter.js",
            "runtime.mjs",
        ]
        .into_iter()
        .enumerate()
        {
            let fault = format!("fs.open@{}", n + 2);
            let refused = crate::fault::during(&fault, || {
                create_explicit_run_integrity(&root, &inputs, &frontend(&shim))
            });
            assert!(
                refused.is_err_and(|error| error.to_string().contains(file)),
                "explicit {fault} {file}"
            );
        }
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    #[test]
    fn built_assets_the_command_regenerates_do_not_move_the_source_fingerprint() {
        // A theme extension's Vite build lands hashed bundles in `assets/`
        // and the run syncs them back into the project. They are excluded
        // from instrumentation, so a rebuild must not read as a source change.
        let (root, shim) = fixture();
        write(
            &root,
            "package.json",
            r#"{"workspaces":["app_extensions/*"],"scripts":{"test":"node --test"}}"#,
        );
        write(&root, "app_extensions/upsells/package.json", "{}");
        write(&root, "app_extensions/upsells/frontend/embed.ts", "source");
        write(
            &root,
            "app_extensions/upsells/assets/app-embed-Be-aUw9g.js",
            "bundle one",
        );
        let first = integrity(&root, &shim, &BTreeMap::new());

        fs::remove_file(root.join("app_extensions/upsells/assets/app-embed-Be-aUw9g.js")).unwrap();
        write(
            &root,
            "app_extensions/upsells/assets/app-embed-CygpnWPQ.js",
            "bundle two",
        );
        let rebuilt = integrity(&root, &shim, &BTreeMap::new());
        assert_eq!(rebuilt.fingerprint.source, first.fingerprint.source);
        assert!(!compare_run_integrity(Some(&first), &rebuilt).stale);

        write(
            &root,
            "app_extensions/upsells/frontend/embed.ts",
            "edited source",
        );
        let edited = integrity(&root, &shim, &BTreeMap::new());
        assert_ne!(edited.fingerprint.source, first.fingerprint.source);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    #[test]
    fn fingerprints_every_independent_input_domain_deterministically() {
        let (root, shim) = fixture();
        let first = integrity(&root, &shim, &BTreeMap::new());
        let second = integrity(&root, &shim, &BTreeMap::new());
        assert_eq!(first, second);
        assert_eq!(first.fingerprint.source_files, 1);
        assert_eq!(first.fingerprint.test_files, 1);
        for digest in [
            &first.fingerprint.source,
            &first.fingerprint.tests,
            &first.fingerprint.dependencies,
            &first.fingerprint.configuration,
            &first.fingerprint.instrumenter,
            &first.fingerprint.execution,
            &first.fingerprint.combined,
        ] {
            assert!(valid_sha256(digest));
        }

        write(&root, "src/index.ts", "export const ready = false");
        let source = integrity(&root, &shim, &BTreeMap::new());
        assert_ne!(source.fingerprint.source, first.fingerprint.source);
        assert_eq!(source.fingerprint.tests, first.fingerprint.tests);
        assert_ne!(source.fingerprint.execution, first.fingerprint.execution);

        write(&root, "src/index.ts", "export const ready = true");
        write(&root, "tests/index.test.ts", "test('changed', () => {})");
        let tests = integrity(&root, &shim, &BTreeMap::new());
        assert_eq!(tests.fingerprint.source, first.fingerprint.source);
        assert_ne!(tests.fingerprint.tests, first.fingerprint.tests);
        assert_eq!(tests.fingerprint.execution, first.fingerprint.execution);

        write(&root, "tests/index.test.ts", "test('ready', () => {})");
        write(&root, "package-lock.json", "changed lock");
        let dependencies = integrity(&root, &shim, &BTreeMap::new());
        assert_ne!(
            dependencies.fingerprint.dependencies,
            first.fingerprint.dependencies
        );
        assert_ne!(
            dependencies.fingerprint.execution,
            first.fingerprint.execution
        );

        write(&root, "package-lock.json", "lock");
        write(&root, "vite.config.ts", "export default { changed: true }");
        let configuration = integrity(&root, &shim, &BTreeMap::new());
        assert_ne!(
            configuration.fingerprint.configuration,
            first.fingerprint.configuration
        );

        write(&root, "vite.config.ts", "export default {}");
        write(&shim, "instrumenter.js", "changed instrumenter");
        let instrumenter = integrity(&root, &shim, &BTreeMap::new());
        assert_ne!(
            instrumenter.fingerprint.instrumenter,
            first.fingerprint.instrumenter
        );
        assert_ne!(
            instrumenter.fingerprint.combined,
            first.fingerprint.combined
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    /// A directory the walk cannot list, or an entry of it, fails the walk.
    #[test]
    fn a_walk_that_cannot_list_a_directory_fails() {
        let (root, shim) = fixture();
        for fault in [
            "fs.read_dir#integrity.walk-files",
            "fs.read_dir entry#integrity.walk-files",
            "fs.file_type#integrity.walk-files.file-type",
        ] {
            let walked = crate::fault::during(fault, || ProjectFiles::of(&root));
            assert!(matches!(walked, Err(IntegrityError::Io { .. })), "{fault}");
        }
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    /// The inputs of a run of the project at `root`.
    fn inputs(root: &Path) -> Result<JavascriptInputs, IntegrityError> {
        let project = discover_coverage_project(root, &BTreeMap::new(), &[]).unwrap();
        JavascriptInputs::read(root, &project, ProjectFiles::of(root)?)
    }

    #[test]
    fn a_run_fingerprints_the_text_it_captured_and_reopens_files_for_a_later_check() {
        let root = directory("capture-once");
        let frontend = FrontendIntegrityInputs::embedded_rust();
        write(&root, "src/lib.rs", "fn a() {}\n");
        write(&root, "tests/check.rs", "#[test] fn check() {}\n");
        let mut inputs = ExplicitIntegrityInputs {
            source_files: vec!["src/lib.rs".into(), "src/lib.rs".into()],
            test_files: vec!["tests/check.rs".into()],
            dependency_files: vec![],
            configuration_files: vec![],
            execution_configuration: vec![],
        };
        let current = |inputs: &ExplicitIntegrityInputs| {
            explicit_run_integrity(&root, inputs, &frontend)
                .unwrap()
                .fingerprint
        };
        let capture =
            |inputs: &ExplicitIntegrityInputs| capture_run_inputs(&root, inputs, &frontend);
        let open = "fs.open#integrity.digest-paths";
        let (sources, run) = crate::fault::during(open, || capture(&inputs)).unwrap();
        assert_eq!(sources.files["src/lib.rs"], "fn a() {}\n");
        assert_eq!(run.fingerprint, current(&inputs));
        assert!(
            crate::fault::during(open, || explicit_run_integrity(&root, &inputs, &frontend))
                .is_err()
        );
        write(&root, "src/lib.rs", "fn changed() {}\n");
        assert_ne!(run.fingerprint.source, current(&inputs).source);
        assert_eq!(run.fingerprint.tests, current(&inputs).tests);
        inputs.test_files = inputs.source_files.clone();
        let (_, inline) = capture(&inputs).unwrap();
        assert_eq!(inline.fingerprint, current(&inputs));
        assert_eq!(inline.fingerprint.source, inline.fingerprint.tests);
        fs::write(root.join("src/lib.rs"), [0xfe, 0xfd]).unwrap();
        let (binary, next) = capture(&inputs).unwrap();
        assert!(binary.files.is_empty());
        assert_eq!(next.fingerprint, current(&inputs));
        assert_ne!(next.fingerprint.source, inline.fingerprint.source);
        assert!(crate::fault::during(open, || capture(&inputs)).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_display_name_collision_cannot_substitute_another_files_bytes() {
        let root = directory("capture-names");
        write(&root, "src/a.rs", "fn normal() {}\n");
        write(&root, "src\\a.rs", "fn other() {}\n");
        let frontend = FrontendIntegrityInputs::embedded_rust();
        let mut inputs = ExplicitIntegrityInputs {
            source_files: vec!["src/a.rs".into()],
            test_files: vec!["src\\a.rs".into()],
            dependency_files: vec![],
            configuration_files: vec![],
            execution_configuration: vec![],
        };
        let capture =
            |inputs: &ExplicitIntegrityInputs| capture_run_inputs(&root, inputs, &frontend);
        let (_, run) = capture(&inputs).unwrap();
        let expected = explicit_run_integrity(&root, &inputs, &frontend).unwrap();
        assert_eq!(run.fingerprint, expected.fingerprint);
        write(&root, "src\\a.rs", "fn edited() {}\n");
        let (_, changed) = capture(&inputs).unwrap();
        assert_eq!(run.fingerprint.source, changed.fingerprint.source);
        assert_ne!(run.fingerprint.tests, changed.fingerprint.tests);
        std::os::unix::fs::symlink("a.rs", root.join("src/link.rs")).unwrap();
        inputs.test_files = vec!["src/link.rs".into()];
        assert!(capture(&inputs).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    /// The fingerprint of a JavaScript run is the one a list of the same
    /// files has, as it was when each kind was digested by itself: a run
    /// stored before compares equal to the same checkout.
    #[test]
    fn a_run_is_fingerprinted_as_a_list_of_its_files_is() {
        let (root, shim) = fixture();
        write(
            &root,
            "packages/ui/package.json",
            r#"{"name":"ui","version":"1.0.0"}"#,
        );
        // Both a test and configuration.
        write(
            &root,
            "packages/ui/test/vite.config.ts",
            "export default {}",
        );
        write(&root, "tests/helpers/notes.txt", "no source");
        write(&root, "tsconfig.json", r#"{"extends":"./base.json"}"#);
        write(&root, "base.json", "{}");
        let project = discover_coverage_project(&root, &BTreeMap::new(), &[]).unwrap();
        let run = create_run_integrity(&root, &project, &frontend(&shim)).unwrap();
        let listed = create_explicit_run_integrity(
            &root,
            &ExplicitIntegrityInputs {
                source_files: vec!["src/index.ts".into()],
                test_files: vec![
                    "tests/index.test.ts".into(),
                    "packages/ui/test/vite.config.ts".into(),
                ],
                dependency_files: vec![
                    "package.json".into(),
                    "package-lock.json".into(),
                    "packages/ui/package.json".into(),
                ],
                configuration_files: vec![
                    "vite.config.ts".into(),
                    "packages/ui/test/vite.config.ts".into(),
                    "tsconfig.json".into(),
                    "base.json".into(),
                ],
                execution_configuration: Vec::new(),
            },
            &frontend(&shim),
        )
        .unwrap();
        assert_eq!(run.fingerprint.source, listed.fingerprint.source);
        assert_eq!(run.fingerprint.tests, listed.fingerprint.tests);
        assert_eq!(
            run.fingerprint.dependencies,
            listed.fingerprint.dependencies
        );
        assert_eq!(
            run.fingerprint.configuration,
            listed.fingerprint.configuration
        );
        assert_eq!(
            run.fingerprint.instrumenter,
            listed.fingerprint.instrumenter
        );
        assert_eq!(run.fingerprint.source_files, 1);
        assert_eq!(run.fingerprint.test_files, 2);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    /// A lockfile that is a link is fingerprinted by what it leads to, which
    /// is recorded only where it lies in the project. One that leads nowhere
    /// is none.
    #[cfg(unix)]
    #[test]
    fn a_linked_lockfile_is_the_file_it_leads_to() {
        use std::os::unix::fs::symlink;
        let (root, shim) = fixture();
        let outside = directory("lock-outside");
        write(&outside, "yarn.lock", "outside one");
        write(&root, "locks/bun.lock", "inside one");
        let plain = integrity(&root, &shim, &BTreeMap::new());
        symlink(outside.join("yarn.lock"), root.join("yarn.lock")).unwrap();
        symlink("locks/bun.lock", root.join("bun.lock")).unwrap();
        symlink("nowhere", root.join("pnpm-lock.yaml")).unwrap();
        let linked = integrity(&root, &shim, &BTreeMap::new());
        assert_ne!(
            plain.fingerprint.dependencies,
            linked.fingerprint.dependencies
        );
        let captured = inputs(&root).unwrap().captured;
        assert_eq!(captured.files["bun.lock"], "inside one");
        assert!(!captured.files.contains_key("yarn.lock"));
        assert!(!captured.files.contains_key("pnpm-lock.yaml"));
        write(&outside, "yarn.lock", "outside two");
        let changed = integrity(&root, &shim, &BTreeMap::new());
        assert_ne!(
            changed.fingerprint.dependencies,
            linked.fingerprint.dependencies
        );
        assert_eq!(changed.fingerprint.source, linked.fingerprint.source);
        for path in [root, shim, outside] {
            fs::remove_dir_all(path).unwrap();
        }
    }

    /// A directory of tests is one the project has: a link named so, or a
    /// file, is none, and stops no run.
    #[cfg(unix)]
    #[test]
    fn a_link_or_a_file_named_as_a_directory_of_tests_is_none() {
        let (root, shim) = fixture();
        let plain = integrity(&root, &shim, &BTreeMap::new());
        std::os::unix::fs::symlink("tests", root.join("test")).unwrap();
        write(&root, "__tests__", "a file");
        let named = integrity(&root, &shim, &BTreeMap::new());
        assert_eq!(plain.fingerprint, named.fingerprint);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    /// A project's directory of tests can be a repository of its own: every
    /// source file there is a test, and its manifest and configuration are
    /// not the project's.
    #[test]
    fn a_directory_of_tests_that_is_a_repository_holds_the_tests_alone() {
        let (root, shim) = fixture();
        write(&root, "tests/unit/helper.ts", "export const help = 1");
        let plain = integrity(&root, &shim, &BTreeMap::new());
        write(&root, "tests/.git", "gitdir: /unrelated/repository");
        write(&root, "tests/package.json", "{}");
        write(&root, "tests/tsconfig.json", "{}");
        write(&root, "tests/unit/package.json", "{}");
        write(&root, "tests/notes.txt", "no source");
        let own = integrity(&root, &shim, &BTreeMap::new());
        assert_eq!(plain.fingerprint, own.fingerprint);
        assert_eq!(own.fingerprint.test_files, 2);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    /// A project without a file is fingerprinted as that, and one that cannot
    /// be looked through is not.
    #[test]
    fn a_project_without_files_has_a_fingerprint_of_none() {
        let (root, shim) = (directory("nothing"), directory("shim"));
        write(&shim, "instrumenter.js", "instrument");
        write(&shim, "runtime.mjs", "runtime");
        let project = crate::project_discovery::discover_coverage_project_of_any_size(
            &root,
            &BTreeMap::new(),
            &[],
        )
        .unwrap();
        let made = || create_run_integrity(&root, &project, &frontend(&shim));
        let fingerprint = made().unwrap().fingerprint;
        assert_eq!((fingerprint.source_files, fingerprint.test_files), (0, 0));
        let failed = crate::fault::during("fs.read_dir#integrity.walk-files", made);
        assert!(
            matches!(&failed, Err(IntegrityError::Io { path, .. }) if *path == root),
            "{failed:?}"
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    /// A file that is not UTF-8 is fingerprinted by its bytes and has no text
    /// among what the run records.
    #[test]
    fn a_file_without_text_is_fingerprinted_and_not_recorded() {
        let (root, shim) = fixture();
        fs::write(root.join("tests/latin.test.ts"), b"// caf\xe9 1").unwrap();
        let first = integrity(&root, &shim, &BTreeMap::new());
        let captured = inputs(&root).unwrap().captured;
        assert!(captured.files.contains_key("tests/index.test.ts"));
        assert!(!captured.files.contains_key("tests/latin.test.ts"));
        fs::write(root.join("tests/latin.test.ts"), b"// caf\xe9 2").unwrap();
        let second = integrity(&root, &shim, &BTreeMap::new());
        assert_ne!(first.fingerprint.tests, second.fingerprint.tests);
        assert_eq!(first.fingerprint.test_files, 2);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    /// A runner's configuration outside the project is refused by its name,
    /// whether the command names it or a link of the project leads there.
    #[cfg(unix)]
    #[test]
    fn a_configuration_outside_the_project_is_refused() {
        let (root, shim) = fixture();
        let outside = directory("config-outside");
        write(&outside, "vitest.config.ts", "export default {}");
        let named = outside.join("vitest.config.ts");
        let linked = root.join("config/vitest.config.ts");
        fs::create_dir_all(linked.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&named, &linked).unwrap();
        for config in [named, linked] {
            let mut project = discover_coverage_project(&root, &BTreeMap::new(), &[]).unwrap();
            project.vitest_config = Some(config.clone());
            let read = JavascriptInputs::read(&root, &project, ProjectFiles::of(&root).unwrap());
            assert!(
                matches!(&read, Err(IntegrityError::OutsideRoot { path, .. }) if *path == config),
                "{}",
                config.display()
            );
        }
        for path in [root, shim, outside] {
            fs::remove_dir_all(path).unwrap();
        }
    }

    #[test]
    fn assertion_inputs_ignore_tool_worktrees_and_nested_repositories() {
        let (root, shim) = fixture();
        write(&root, "packages/ui/package.json", r#"{"name":"ui"}"#);
        write(
            &root,
            "packages/ui/tests/ui.test.ts",
            "import assert from 'node:assert/strict'; assert.equal(1, 1);",
        );
        let before = integrity(&root, &shim, &BTreeMap::new());
        for base in [".claude/worktrees/other", "nested-fork"] {
            write(
                &root,
                &format!("{base}/.git"),
                "gitdir: /unrelated/repository",
            );
            write(
                &root,
                &format!("{base}/tests/other.test.ts"),
                "assert.equal(2, 2);",
            );
            write(&root, &format!("{base}/package.json"), "{}");
            write(&root, &format!("{base}/tsconfig.json"), "{}");
        }
        let after = integrity(&root, &shim, &BTreeMap::new());
        assert_eq!(before.fingerprint, after.fingerprint);
        let captured = inputs(&root).unwrap().captured;
        assert!(captured.files.contains_key("packages/ui/tests/ui.test.ts"));
        assert!(
            !captured
                .files
                .keys()
                .any(|p| p.starts_with(".claude/") || p.starts_with("nested-fork/"))
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    #[test]
    fn a_new_supercov_moves_its_own_identity_and_nothing_else() {
        // An upgrade must still stop a merge and bust the build caches, because
        // evidence from two different instrumenters is not comparable. It must
        // not touch the run's setup, which is what decides whether a stored run
        // still matches the checkout.
        let (root, shim) = fixture();
        let project = discover_coverage_project(&root, &BTreeMap::new(), &[]).unwrap();
        let baseline = create_run_integrity(&root, &project, &frontend(&shim)).unwrap();
        let mut newer = frontend(&shim);
        newer.engine_instrumenter_sha256 = "b".repeat(64);
        newer.engine_execution_sha256 = "c".repeat(64);
        let upgraded = create_run_integrity(&root, &project, &newer).unwrap();

        assert_ne!(
            baseline.fingerprint.instrumenter, upgraded.fingerprint.instrumenter,
            "a merge and the build caches still have to see this"
        );
        assert_eq!(
            baseline.fingerprint.execution, upgraded.fingerprint.execution,
            "the run's setup did not change"
        );
        assert!(
            !compare_run_integrity(Some(&baseline), &upgraded).stale,
            "upgrading Supercov must not discard a recorded run"
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    #[test]
    fn fingerprints_nested_workspace_manifests_and_execution_environment() {
        let (root, shim) = fixture();
        write(
            &root,
            "packages/ui/package.json",
            r#"{"dependencies":{"react":"1"}}"#,
        );
        write(&root, "packages/ui/src/index.ts", "export const ui = true");
        let first = integrity(&root, &shim, &BTreeMap::new());
        write(
            &root,
            "packages/ui/package.json",
            r#"{"dependencies":{"react":"2"}}"#,
        );
        let dependency = integrity(&root, &shim, &BTreeMap::new());
        assert_ne!(
            first.fingerprint.dependencies,
            dependency.fingerprint.dependencies
        );

        let mut environment = BTreeMap::new();
        environment.insert("SUPERCOV_SOURCE_ROOTS".into(), "src,packages/ui/src".into());
        let project = discover_coverage_project(&root, &environment, &[]).unwrap();
        let baseline = create_run_integrity(&root, &project, &frontend(&shim)).unwrap();
        let again = create_run_integrity(&root, &project, &frontend(&shim)).unwrap();
        assert_eq!(baseline.fingerprint.execution, again.fingerprint.execution);
        assert!(
            compare_run_integrity(Some(&baseline), &again)
                .reasons
                .is_empty()
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    #[test]
    fn explicit_language_integrity_uses_the_frozen_store_digest_label() {
        let root = directory("rust-project");
        write(&root, "src/lib.rs", "pub fn ready() -> bool { true }");
        write(
            &root,
            "Cargo.toml",
            "[package]\nname='fixture'\nversion='0.0.0'\n",
        );
        let inputs = ExplicitIntegrityInputs {
            source_files: vec!["src/lib.rs".into()],
            test_files: vec!["src/lib.rs".into()],
            dependency_files: vec!["Cargo.toml".into()],
            configuration_files: Vec::new(),
            execution_configuration: b"cargo\0test".to_vec(),
        };
        let result = create_explicit_run_integrity(
            &root,
            &inputs,
            &FrontendIntegrityInputs::embedded_rust(),
        )
        .unwrap();
        assert_eq!(result.fingerprint.algorithm, "sha256");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_linked_frontend_identity_files() {
        use std::os::unix::fs::symlink;

        let (root, shim) = fixture();
        let outside = shim.join("outside.js");
        fs::write(&outside, "outside").unwrap();
        fs::remove_file(shim.join("instrumenter.js")).unwrap();
        symlink(&outside, shim.join("instrumenter.js")).unwrap();
        let project = discover_coverage_project(&root, &BTreeMap::new(), &[]).unwrap();
        assert!(matches!(
            create_run_integrity(&root, &project, &frontend(&shim)),
            Err(IntegrityError::UnsafeFile(_))
        ));
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(shim).unwrap();
    }

    #[test]
    fn each_integrity_error_says_what_failed() {
        use super::IntegrityError as E;
        let messages = [
            E::Io {
                path: std::path::PathBuf::from("a"),
                source: std::io::Error::other("disk full"),
            },
            E::UnsafeFile(std::path::PathBuf::from("a")),
            E::NonUtf8Path(std::path::PathBuf::from("a")),
            E::OutsideRoot {
                root: std::path::PathBuf::from("r"),
                path: std::path::PathBuf::from("a"),
            },
            E::InvalidEngineDigest("engine"),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "a: disk full",
                "fingerprint input is not a regular file: a",
                "fingerprint path is not valid UTF-8: a",
                "fingerprint input a is outside r",
                "invalid engine SHA-256",
            ]
        );
    }
}
