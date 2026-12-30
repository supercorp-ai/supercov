//! Exact-input stable workspace metadata for the owned Rust frontend.

use crate::fault_fs as fs;
use crate::fault_process::Launch;
use std::{
    path::{Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    coverage_report::CoverageManifest, lifecycle::atomic_cache_write, run_store::RunIntegrity,
};

pub const RUST_BUILD_CACHE_SCHEMA_VERSION: u32 = 10;
const CACHE_FILE: &str = ".supercov/rust-build-cache.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RustArtifactFingerprint {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RustBuildCacheMetadata {
    pub schema_version: u32,
    pub key: String,
    pub created_at: String,
    /// The project's sources it was made from, as the run's integrity names
    /// them: whether an edit came between is known before the key is.
    pub made_from: String,
    pub source_files: Vec<String>,
    pub instrumented_source_sha256: String,
    pub artifacts: Vec<RustArtifactFingerprint>,
    pub manifest: CoverageManifest,
    /// The probes' numbering the cached build was compiled with.
    pub probes: crate::rust_instrumenter::RustProbeLayout,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RustBuildCacheIdentity<'a> {
    schema_version: u32,
    source_fingerprint: &'a str,
    dependencies_fingerprint: &'a str,
    configuration_fingerprint: &'a str,
    /// The run's execution configuration without libtest arguments or
    /// nextest partitions and filtersets. Each run selects its own tests.
    build_configuration: String,
    /// Supercov's own build: cached output from a different instrumenter
    /// must never be reused.
    instrumenter_fingerprint: &'a str,
    engine_build: &'static str,
    rustc: String,
    cargo: String,
    platform: &'static str,
    architecture: &'static str,
}

fn tool_version(program: &str, arguments: &[&str]) -> Option<String> {
    let mut command = Command::new(program);
    command.args(arguments);
    crate::rust_cargo_configuration::asked_once(command, Launch::launch_output)
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// What `ask` says of the compiler and of Cargo, the first a run asks of
/// either: both at once, and one after the other what was not answered then.
/// `rustup` installs what `rust-toolchain.toml` names and is not there yet as
/// the first of its programs starts, and two that do so at once fail each
/// other ("could not rename 'downloaded' file", 12 times of 12): the run
/// ended there, and the next one worked.
fn tools(
    root: &Path,
    command: &[String],
    ask: impl Fn(&str, &[&str]) -> Option<String> + Sync,
) -> (String, String) {
    // A name like +stable can select a different compiler on the next
    // run without changing either the command or the default toolchain.
    // Ask both proxies about the selection Cargo will actually use.
    let invocation = crate::rust_test_runner::cargo_invocation(root, command).ok();
    let selector = invocation
        .as_ref()
        .and_then(|cargo| cargo.arguments.first())
        .filter(|argument| argument.starts_with('+'));
    let version = |program: &str, flag: &str| match selector {
        Some(selector) => ask(program, &[selector, flag]),
        None => ask(program, &[flag]),
    };
    let rustc = || version("rustc", "-vV");
    // Its version and commit: `-Vv` asks the system for its name as well,
    // with programs of its own.
    let cargo = || version("cargo", "-V");
    let (first, second) = crate::threads::both(rustc, cargo);
    let answered = |answer: Option<String>, again: &dyn Fn() -> Option<String>| {
        answer.or_else(again).unwrap_or("unavailable".into())
    };
    (answered(first, &rustc), answered(second, &cargo))
}

/// What the compiler and Cargo say they are.
pub(crate) fn tool_versions(root: &Path, command: &[String]) -> (String, String) {
    tools(root, command, tool_version)
}

/// What a run's build is known by.
pub struct RustBuildKeys {
    /// Everything it is made from.
    pub build: String,
    /// Everything but the sources: an edit leaves it as it was, another
    /// command, feature or toolchain does not.
    pub selection: String,
}

/// `execution_configuration` is the run's: its command joined by NULs, then
/// what else the run's integrity folds in after it; the last is what
/// `tool_versions` said.
pub fn rust_build_keys(
    integrity: &RunIntegrity,
    execution_configuration: &[u8],
    command: &[String],
    (rustc, cargo): (String, String),
) -> RustBuildKeys {
    let joined = command.join("\0");
    let rest = execution_configuration
        .strip_prefix(joined.as_bytes())
        .expect("the execution configuration starts with the command");
    let build_command = command
        .split(|argument| argument == "--")
        .next()
        .expect("a split yields a part at least");
    let mut build_configuration = crate::rust_test_runner::rust_build_command(build_command)
        .unwrap_or_else(|| build_command.join("\0"))
        .into_bytes();
    build_configuration.extend_from_slice(rest);
    let mut identity = RustBuildCacheIdentity {
        schema_version: RUST_BUILD_CACHE_SCHEMA_VERSION,
        source_fingerprint: &integrity.fingerprint.source,
        dependencies_fingerprint: &integrity.fingerprint.dependencies,
        configuration_fingerprint: &integrity.fingerprint.configuration,
        build_configuration: format!("{:x}", Sha256::digest(&build_configuration)),
        instrumenter_fingerprint: &integrity.fingerprint.instrumenter,
        engine_build: env!("SUPERCOV_ENGINE_SOURCE_SHA256"),
        rustc,
        cargo,
        platform: std::env::consts::OS,
        architecture: std::env::consts::ARCH,
    };
    let digest = |identity: &RustBuildCacheIdentity| {
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(identity).expect("plain data serializes"))
        )
    };
    let build = digest(&identity);
    identity.source_fingerprint = "";
    RustBuildKeys {
        build,
        selection: digest(&identity),
    }
}

fn regular_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_dir())
}

fn safe_relative(value: &str) -> bool {
    let path = Path::new(value);
    !value.is_empty()
        && !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
}

fn digest_inputs(
    root: &Path,
    files: &[String],
    probes: &crate::rust_instrumenter::RustProbeLayout,
) -> Option<String> {
    let recorder = if probes.native_collector {
        if !regular_directory(&root.join(".supercov"))
            || !regular_directory(&root.join(crate::rust_runtime::COLLECTOR_DIR))
        {
            return None;
        }
        Some(crate::rust_runtime::collector_file(&probes.token))
    } else {
        None
    };
    digest_files(root, files.iter().chain(recorder.iter()))
}

fn digest_files<'a>(root: &Path, files: impl IntoIterator<Item = &'a String>) -> Option<String> {
    let mut digest = Sha256::new();
    for relative in files {
        if !safe_relative(relative) {
            return None;
        }
        let path = root.join(relative);
        let metadata = fs::symlink_metadata(&path).ok()?;
        if !metadata.file_type().is_file() {
            return None;
        }
        let bytes = fs::read(path).ok()?;
        digest.update((relative.len() as u64).to_le_bytes());
        digest.update(relative.as_bytes());
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    }
    Some(format!("{:x}", digest.finalize()))
}

// Independent executables can each be hundreds of megabytes. Hash the
// complete contents on both reads, with no more than four open at once.
fn artifact_digest(path: &Path) -> std::io::Result<(u64, String)> {
    // fault-site: rust-build-cache.open-artifact
    let mut file = fs::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 128 * 1024];
    let mut bytes = 0;
    loop {
        // fault-site: rust-build-cache.read-artifact
        let read = fs::read_from(&mut file, &mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        bytes += read as u64;
    }
    Ok((bytes, format!("{:x}", hasher.finalize())))
}

fn fingerprint_artifacts(
    target_directory: &Path,
    artifacts: &[PathBuf],
) -> Result<Vec<RustArtifactFingerprint>, String> {
    let canonical_target = fs::canonicalize(target_directory).map_err(|error| error.to_string())?;
    let mut fingerprints = crate::threads::parallel_map_up_to(artifacts, 4, |artifact| {
        let artifact = fs::canonicalize(artifact).map_err(|error| error.to_string())?;
        let relative = artifact
            .strip_prefix(&canonical_target)
            .map_err(|_| {
                format!(
                    "cached Rust artifact escaped target: {}",
                    artifact.display()
                )
            })?
            .to_string_lossy()
            .replace('\\', "/");
        if !safe_relative(&relative) {
            return Err(format!("unsafe cached Rust artifact: {relative}"));
        }
        let metadata = fs::symlink_metadata(&artifact).map_err(|error| error.to_string())?;
        if !metadata.file_type().is_file() {
            return Err(format!(
                "cached Rust artifact is not a regular file: {}",
                artifact.display()
            ));
        }
        let (bytes, sha256) = artifact_digest(&artifact).map_err(|error| error.to_string())?;
        Ok(RustArtifactFingerprint {
            path: relative,
            bytes,
            sha256,
        })
    })
    .into_iter()
    .collect::<Result<Vec<_>, String>>()?;
    fingerprints.sort_by(|left, right| left.path.cmp(&right.path));
    fingerprints.dedup_by(|left, right| left.path == right.path);
    Ok(fingerprints)
}

/// In the copy: the test binaries whose contents a run has verified, as the
/// file system then described them.
const VERIFIED_FILE: &str = ".supercov/rust-verified-artifacts.json";

/// Which file an artifact is and when it was last changed in any way. The
/// change time is the system's own: whatever writes the file moves it, and
/// nothing sets it back. `None` for one changed so lately that another change
/// could carry the same time, and where the system keeps no such time.
#[cfg(unix)]
fn unchanged_mark(metadata: &fs::Metadata) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64);
    (metadata.ctime() + 2 <= now).then(|| {
        format!(
            "{}:{}:{}:{}.{}",
            metadata.dev(),
            metadata.ino(),
            metadata.size(),
            metadata.ctime(),
            metadata.ctime_nsec()
        )
    })
}

#[cfg(not(unix))]
fn unchanged_mark(_: &fs::Metadata) -> Option<String> {
    None
}

/// Whether the target directory holds the binaries this build made. Hashing
/// them takes longer than many a suite: one that a run has hashed, and that
/// nothing has changed since, is what it was.
fn artifacts_match(
    workspace: &Path,
    target_directory: &Path,
    expected: &[RustArtifactFingerprint],
) -> bool {
    type Verified = std::collections::BTreeMap<String, (String, String)>;
    let kept = workspace.join(VERIFIED_FILE);
    let verified = fs::read(&kept)
        .ok()
        .and_then(|text| serde_json::from_slice::<Verified>(&text).ok())
        .unwrap_or_default();
    if expected.windows(2).any(|pair| pair[0].path >= pair[1].path) {
        return false;
    }
    let marks = crate::threads::parallel_map_up_to(expected, 4, |expected| {
        if !safe_relative(&expected.path) {
            return None;
        }
        let path = target_directory.join(&expected.path);
        let metadata = fs::symlink_metadata(&path).ok()?;
        if !metadata.file_type().is_file() {
            return None;
        }
        // Read before the contents are: a change since then shows.
        let mark = unchanged_mark(&metadata).map(|mark| (mark, expected.sha256.clone()));
        if mark.is_some() && verified.get(&expected.path) == mark.as_ref() {
            return Some(mark);
        }
        // The size and digest must describe the same bytes.
        artifact_digest(&path)
            .is_ok_and(|(bytes, digest)| bytes == expected.bytes && digest == expected.sha256)
            .then_some(mark)
    });
    let Some(marks) = marks.into_iter().collect::<Option<Vec<_>>>() else {
        return false;
    };
    let now_verified = expected
        .iter()
        .zip(marks)
        .filter_map(|(artifact, mark)| Some((artifact.path.clone(), mark?)))
        .collect::<Verified>();
    if now_verified != verified {
        let text = serde_json::to_vec(&now_verified).expect("plain data serializes");
        let _ = fs::write(kept, text);
    }
    true
}

/// A file Supercov keeps for the next run behind its own digest: `None` where
/// it is not a regular file of the project's, or not what was written.
#[track_caller]
pub(crate) fn read_checked(root: &Path, path: &Path) -> Option<Vec<u8>> {
    if !regular_directory(&root.join(".supercov/cache"))
        || !fs::symlink_metadata(path).ok()?.file_type().is_file()
    {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let (digest, data) = bytes.split_at_checked(32)?;
    (digest == &Sha256::digest(data)[..]).then(|| data.to_vec())
}

/// Keeps `data` for [`read_checked`]. Failing only costs the next run the
/// work of making it again.
#[track_caller]
pub(crate) fn write_checked(root: &Path, path: &Path, data: &[u8]) {
    let bytes = [&Sha256::digest(data)[..], data].concat();
    let _ = atomic_cache_write(root, path, &bytes);
}

// Keep only the most recent workspace's files. This is separate from the
// authenticated full build: a partial hit never bypasses Cargo or discovery.
const TRANSFORMS: &str = ".supercov/cache/rust-files";
pub(crate) type Transforms =
    std::collections::BTreeMap<String, crate::rust_instrumenter::FileTransform>;

/// The numbering of the workspace's probes, as the last run left it. An edit
/// changes the numbers of its own file alone, so every other crate compiles
/// to what it was.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Numbering {
    /// `rust_instrumenter::numbering_kind`.
    pub(crate) kind: String,
    pub(crate) token: String,
    /// How long each table is, slots no file has yet among them.
    pub(crate) sizes: [usize; 4],
    /// The crates' roots, by place, and how many places there are.
    pub(crate) crates: Vec<String>,
    pub(crate) places: usize,
}

pub(crate) fn read_transforms(root: &Path) -> Option<(Numbering, Transforms)> {
    // fault-site: rust-build-cache.read-files
    let data = read_checked(root, &root.join(TRANSFORMS))?;
    let line = data.iter().position(|byte| *byte == b'\n')?;
    let (numbering, files) = data.split_at(line);
    let files = serde_json::Deserializer::from_slice(files)
        .into_iter::<(String, crate::rust_instrumenter::FileTransform)>()
        .collect::<Result<_, _>>()
        .ok()?;
    Some((serde_json::from_slice(numbering).ok()?, files))
}

// Encode one file at a time so the workspace never has to retain a second
// copy of every manifest and every generated source string.
#[derive(Default)]
pub(crate) struct TransformWriter(Vec<u8>);

impl TransformWriter {
    pub(crate) fn record(&mut self, key: &str, file: &crate::rust_instrumenter::FileTransform) {
        serde_json::to_writer(&mut self.0, &(key, file)).expect("Rust file transforms serialize");
        self.0.push(b'\n');
    }

    pub(crate) fn finish(self, root: &Path, numbering: &Numbering) {
        let mut data = serde_json::to_vec(numbering).expect("plain data serializes");
        data.push(b'\n');
        data.extend_from_slice(&self.0);
        // fault-site: rust-build-cache.write-files
        write_checked(root, &root.join(TRANSFORMS), &data);
    }
}

/// Names the build a prepared copy and the target directory last belonged to.
/// Several copies of one project build into the same target directory, and
/// Cargo compares only times: a file may keep the time it had only where
/// nothing but its own copy has built there since.
const TARGET_OWNER: &str = ".supercov/rust-target-owner";

fn target_owner(workspace: &Path) -> Option<String> {
    // fault-site: rust-build-cache.read-owner
    fs::read_to_string(workspace.join(TARGET_OWNER)).ok()
}

/// Whether what is in the target directory was last built from `workspace`.
pub(crate) fn owns_target(workspace: &Path, target_directory: &Path) -> bool {
    let owner = target_owner(workspace);
    owner.is_some() && owner == target_owner(target_directory)
}

/// Say, before Cargo builds from `workspace` as `run_id`, that the target
/// directory is its own. `prepared` is false where the copy was there before
/// this run: another copy may have built since its files were written, so
/// neither may keep a time.
pub(crate) fn claim_target(
    workspace: &Path,
    target_directory: &Path,
    run_id: &str,
    prepared: bool,
) -> std::io::Result<()> {
    if !prepared && owns_target(workspace, target_directory) {
        return Ok(());
    }
    [(target_directory, true), (workspace, prepared)]
        .into_iter()
        .filter(|(_, claims)| *claims)
        .try_for_each(|(directory, _)| {
            let file = directory.join(TARGET_OWNER);
            // fault-site: rust-build-cache.owner-directory
            fs::create_dir_all(file.parent().expect("the file is in a directory"))?;
            // fault-site: rust-build-cache.write-owner
            fs::write(file, run_id)
        })
}

/// In a target directory whose builds hold the debug information
/// `environment_for_plan` asks for. One without this file is of a Supercov
/// that built with all of it.
const TARGET_KIND: &str = ".supercov/rust-target-kind";

/// The target directory, there to build in. Nothing of what an older
/// Supercov built is used again: Cargo names every crate anew where the
/// debug information differs, so the old ones would only take up room.
pub(crate) fn open_target(project_root: &Path, target_directory: &Path) -> std::io::Result<()> {
    let kind = target_directory.join(TARGET_KIND);
    if fs::symlink_metadata(&kind).is_ok() {
        return Ok(());
    }
    // What cannot be moved away now is in nobody's way.
    let _ = crate::lifecycle::remove_scratch_tree_deferred(project_root, target_directory);
    // fault-site: rust-build-cache.target
    fs::create_dir_all(kind.parent().expect("the file is in a directory"))?;
    // fault-site: rust-build-cache.write-kind
    fs::write(kind, "1\n")
}

/// The build kept in `workspace` where it is what was written and was made
/// from the sources `made_from` names. Its key is for `read_rust_build_cache`
/// to compare: that waits for the compiler to name itself, and the built
/// programs are read meanwhile.
pub fn check_rust_build(
    workspace: &Path,
    target_directory: &Path,
    made_from: &str,
) -> Option<RustBuildCacheMetadata> {
    if !regular_directory(workspace) || !regular_directory(target_directory) {
        return None;
    }
    let path = workspace.join(CACHE_FILE);
    if !fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_file()) {
        return None;
    }
    let metadata: RustBuildCacheMetadata = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    if metadata.schema_version != RUST_BUILD_CACHE_SCHEMA_VERSION
        || metadata.made_from != made_from
        || metadata.source_files.is_empty()
        || metadata.manifest.points.is_empty()
        || metadata
            .source_files
            .windows(2)
            .any(|pair| pair[0] >= pair[1])
        || digest_inputs(workspace, &metadata.source_files, &metadata.probes).as_deref()
            != Some(metadata.instrumented_source_sha256.as_str())
        || !artifacts_match(workspace, target_directory, &metadata.artifacts)
    {
        return None;
    }
    Some(metadata)
}

/// The build `check_rust_build` found, where it is the one `key` names and
/// the command can run from it.
pub fn read_rust_build_cache(
    checked: Option<RustBuildCacheMetadata>,
    workspace: &Path,
    key: &str,
    run: Option<&[String]>,
) -> Option<RustBuildCacheMetadata> {
    let metadata = checked.filter(|metadata| metadata.key == key)?;
    // Only a doctest-only run can reuse the verified sources and recorder
    // without a test binary. Cargo still builds and runs every example.
    // Parse the selection so a harness filter called "--doc" cannot qualify.
    // A build-only request has no run and must reach the --no-run checks.
    if metadata.artifacts.is_empty() {
        let selection =
            crate::rust_test_runner::cargo_invocation(workspace, run?).and_then(|invocation| {
                crate::rust_test_runner::rust_cargo_execution_selection(&invocation)
            });
        if !selection.is_ok_and(|selection| !selection.run_libtests) {
            return None;
        }
    }
    Some(metadata)
}

// The manifest and the probes' numbering are the instrumentation the cached
// build was compiled with; they are written together.
#[allow(clippy::too_many_arguments)]
pub fn write_rust_build_cache(
    project_root: &Path,
    workspace: &Path,
    key: &str,
    created_at: &str,
    made_from: &str,
    source_files: &[String],
    manifest: &CoverageManifest,
    probes: &crate::rust_instrumenter::RustProbeLayout,
    artifacts: &[PathBuf],
) -> Result<RustBuildCacheMetadata, String> {
    let mut source_files = source_files.to_vec();
    source_files.sort();
    source_files.dedup();
    let instrumented_source_sha256 = digest_inputs(workspace, &source_files, probes)
        .ok_or_else(|| "could not authenticate instrumented Rust sources".to_owned())?;
    let target_directory = rust_target_directory(project_root);
    let metadata = RustBuildCacheMetadata {
        schema_version: RUST_BUILD_CACHE_SCHEMA_VERSION,
        key: key.into(),
        created_at: created_at.into(),
        made_from: made_from.into(),
        source_files,
        instrumented_source_sha256,
        artifacts: fingerprint_artifacts(&target_directory, artifacts)?,
        manifest: manifest.clone(),
        probes: probes.clone(),
    };
    let bytes = serde_json::to_vec(&metadata).expect("plain data serializes");
    // fault-site: rust-build-cache.write
    atomic_cache_write(project_root, &workspace.join(CACHE_FILE), &bytes)
        .map_err(|error| error.to_string())?;
    Ok(metadata)
}

pub fn rust_target_directory(project_root: &Path) -> PathBuf {
    project_root.join(".supercov/cache/rust-target")
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::{coverage_analysis::PointKind, coverage_report::PointMeta};

    /// A target directory an older Supercov built in is started anew, once:
    /// what is built from then on stays.
    #[test]
    fn a_target_directory_of_an_older_supercov_is_started_anew() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "supercov-target-kind-{}-{nonce}",
            std::process::id()
        ));
        let target = rust_target_directory(&root);
        let built = target.join("debug/deps/libold.rlib");
        fs::create_dir_all(built.parent().unwrap()).unwrap();
        fs::write(&built, "with all its debug information").unwrap();
        open_target(&root, &target).unwrap();
        assert!(target.is_dir() && !built.exists());
        fs::create_dir_all(built.parent().unwrap()).unwrap();
        fs::write(&built, "without").unwrap();
        open_target(&root, &target).unwrap();
        assert_eq!(fs::read_to_string(&built).unwrap(), "without");
        for site in [
            "fs.create_dir_all#rust-build-cache.target",
            "fs.write#rust-build-cache.write-kind",
        ] {
            let other = root.join(".supercov/strong/rust").join(site);
            assert!(
                crate::fault::during(site, || open_target(&root, &other)).is_err(),
                "{site}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// Copies of a project build into one target directory, and Cargo goes by
    /// times: a copy keeps its files' times only while it alone built there.
    #[test]
    fn a_copy_owns_the_target_until_another_builds_there() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "supercov-target-owner-{}-{nonce}",
            std::process::id()
        ));
        let [first, second, target] = ["first", "second", "target"].map(|name| root.join(name));
        assert!(!owns_target(&first, &target));
        claim_target(&first, &target, "run-1", true).unwrap();
        assert!(owns_target(&first, &target));
        // A run that builds from the copy as it is leaves it the owner.
        claim_target(&first, &target, "run-2", false).unwrap();
        assert!(owns_target(&first, &target));
        claim_target(&second, &target, "run-3", true).unwrap();
        assert!(owns_target(&second, &target) && !owns_target(&first, &target));
        // Building again from the first copy, neither can tell what is there.
        claim_target(&first, &target, "run-4", false).unwrap();
        assert!(!owns_target(&second, &target) && !owns_target(&first, &target));
        for site in [
            "fs.create_dir_all#rust-build-cache.owner-directory",
            "fs.write#rust-build-cache.write-owner",
        ] {
            assert!(
                crate::fault::during(site, || claim_target(&first, &target, "run-5", true))
                    .is_err(),
                "{site}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// Another version of Supercov may have written the files kept: whole,
    /// and not in the form this one reads.
    #[test]
    fn files_kept_in_another_form_are_not_read() {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "supercov-rust-files-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let read = |data: &str| {
            write_checked(&root, &root.join(TRANSFORMS), data.as_bytes());
            read_transforms(&root)
        };
        for other in ["{}", "{}\n[]\n", "[]\n"] {
            assert!(read(other).is_none(), "{other}");
        }
        TransformWriter::default().finish(&root, &Numbering::default());
        assert_eq!(read_transforms(&root).unwrap().0, Numbering::default());
        fs::remove_dir_all(root).unwrap();
    }

    /// The first two programs of a toolchain that is not all there yet fail
    /// each other as `rustup` installs the rest.
    #[test]
    fn a_tool_that_did_not_answer_beside_the_other_is_asked_again() {
        use std::sync::Mutex;
        for (failing, wanted) in [
            (&["rustc"][..], ("rustc!", "cargo!")),
            (&["cargo"], ("rustc!", "cargo!")),
            (&["rustc", "cargo"], ("rustc!", "cargo!")),
            (&["rustc", "rustc"], ("unavailable", "cargo!")),
            (&[], ("rustc!", "cargo!")),
        ] {
            let left = Mutex::new(failing.to_vec());
            let command = ["cargo".to_owned(), "test".to_owned()];
            let (rustc, cargo) = tools(Path::new("."), &command, |program, _| {
                let mut left = left.lock().unwrap();
                let fails = left.iter().position(|failing| *failing == program);
                match fails {
                    Some(at) => {
                        left.remove(at);
                        None
                    }
                    None => Some(format!("{program}!")),
                }
            });
            assert_eq!((&*rustc, &*cargo), wanted, "{failing:?}");
        }
    }

    #[test]
    fn version_checks_follow_the_toolchain_and_ignore_filters() {
        for (command, prefix) in [
            ("cargo +stable test", "+stable "),
            ("cargo +nightly nextest run", "+nightly "),
            ("cargo test +stable", ""),
            ("cargo test -- --exact +nightly", ""),
        ] {
            let words = command
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let (rustc, cargo) = tools(Path::new("."), &words, |program, arguments| {
                Some(format!("{program} {}", arguments.join(" ")))
            });
            assert_eq!(rustc, format!("rustc {prefix}-vV"));
            assert_eq!(cargo, format!("cargo {prefix}-V"));
        }
    }

    /// Changing a test selection can reuse a build. Preserve all build
    /// arguments, even those with values that look like test selectors.
    #[test]
    fn a_build_is_keyed_on_all_but_the_tests_a_command_chooses() {
        let mut integrity: RunIntegrity = serde_json::from_value(serde_json::json!({
            "schemaVersion": 2,
            "instrumenterVersion": "supercov-rust-1",
            "fingerprint": {
                "algorithm": "sha256", "source": "a", "tests": "b", "dependencies": "c",
                "configuration": "d", "instrumenter": "e", "execution": "f", "combined": "0",
                "sourceFiles": 1, "testFiles": 1
            }
        }))
        .unwrap();
        let command = |words: &str| words.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let key = |integrity: &RunIntegrity, words: &str, links: &str| {
            let command = command(words);
            let mut configuration = command.join("\0").into_bytes();
            configuration.extend_from_slice(links.as_bytes());
            rust_build_keys(
                integrity,
                &configuration,
                &command,
                ("rustc".into(), "cargo".into()),
            )
            .build
        };
        let base = key(&integrity, "cargo test -- --exact a", "\0link");
        assert_eq!(base, key(&integrity, "cargo test -- --exact b c", "\0link"));
        assert_eq!(key(&integrity, "cargo test", "\0link"), base);
        assert_ne!(
            key(&integrity, "cargo test --release -- --exact a", "\0link"),
            base
        );
        assert_ne!(key(&integrity, "cargo test -- --exact a", "\0other"), base);
        let build = |args: &str| key(&integrity, args, "\0link");
        assert_eq!(build("cargo test alpha"), base);
        assert_eq!(
            build("cargo +stable test alpha --test beta --lib"),
            build("cargo +stable test --test beta --lib")
        );
        for args in [
            "cargo test alpha beta",
            "cargo test -vvF alpha",
            "cargo test --future alpha",
            "cargo check alpha",
            "wrapper test alpha",
        ] {
            assert!(
                crate::rust_test_runner::rust_build_command(&command(args)).is_none(),
                "{args}"
            );
        }
        assert_ne!(build("cargo test -F alpha"), build("cargo test -F beta"));
        assert_eq!(build("cargo test -vv alpha"), build("cargo test -vv"));
        for args in ["cargo", "cargo +stable", "cargo test -F"] {
            assert!(crate::rust_test_runner::rust_build_command(&command(args)).is_none());
        }
        assert!(crate::rust_test_runner::rust_build_command(&[]).is_none());
        let nextest = |args: &str| key(&integrity, &format!("cargo nextest run {args}"), "\0link");
        let selected = nextest("-p demo --lib");
        for args in [
            "-p demo alpha --lib beta",
            "-p demo --partition hash:1/2 --lib",
            "-p demo --lib --partition=count:2/2",
            "-p demo -E test(a) --lib",
            "-p demo --lib -Etest(b)",
            "-p demo --filterset=test(c) --lib",
            "-p demo --lib --filter-expr test(d)",
        ] {
            assert_eq!(nextest(args), selected, "{args}");
        }
        for args in [
            "-p demo --partition",
            "-p demo --lib --partition",
            "-p demo --lib --partition hash:1/2 -Fa",
            "-p demo --lib --profile ci",
            "-p demo --lib --unknown --partition hash:1/2",
        ] {
            assert_ne!(nextest(args), selected, "{args}");
        }
        assert_ne!(
            nextest("--config --partition"),
            nextest("--config --filterset")
        );
        assert_ne!(nextest("--test-threads 1"), nextest("--test-threads 2"));
        assert_ne!(
            key(&integrity, "wrapper nextest run --partition=count:1/2", ""),
            key(&integrity, "wrapper nextest run", "")
        );
        integrity.fingerprint.source = "changed".into();
        assert_ne!(key(&integrity, "cargo test -- --exact a", "\0link"), base);
    }

    /// A cached build's files are named relative to their root, digested in
    /// order, and its artifacts match only by path, order, size and digest;
    /// one outside the target or not a file is refused when fingerprinted.
    #[test]
    fn cached_files_and_artifacts_match_exactly() {
        for (value, safe) in [
            ("src/lib.rs", true),
            ("", false),
            ("/abs/lib.rs", false),
            ("../lib.rs", false),
            ("./lib.rs", false),
        ] {
            assert_eq!(safe_relative(value), safe, "{value:?}");
        }
        let root = std::env::temp_dir().join(format!(
            "supercov-build-cache-files-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("target/debug")).unwrap();
        let root = crate::test_directory::TestDirectory::adopt(root);
        fs::write(root.join("a.rs"), "a").unwrap();
        fs::create_dir(root.join("dir")).unwrap();
        assert!(digest_files(&root, &["a.rs".into()]).is_some());
        assert!(digest_files(&root, &[]).is_some());
        assert_eq!(digest_files(&root, &["../a.rs".into()]), None);
        assert_eq!(digest_files(&root, &["dir".into()]), None);
        assert_eq!(digest_files(&root, &["missing.rs".into()]), None);
        let target = root.join("target");
        fs::write(target.join("debug/bin"), "binary").unwrap();
        let mut other = vec![7; 256 * 1024 + 1];
        fs::write(target.join("debug/other"), &other).unwrap();
        fs::write(root.join("outside"), "x").unwrap();
        let fingerprints = fingerprint_artifacts(
            &target,
            &[
                target.join("debug/other"),
                target.join("debug/bin"),
                target.join("debug/bin"),
            ],
        )
        .unwrap();
        assert_eq!(
            fingerprints
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            ["debug/bin", "debug/other"]
        );
        assert!(artifacts_match(&root, &target, &fingerprints));
        assert_eq!(
            fingerprints[1].sha256,
            format!("{:x}", Sha256::digest(&other))
        );
        *other.last_mut().unwrap() = 0;
        fs::write(target.join("debug/other"), &other).unwrap();
        assert!(!artifacts_match(&root, &target, &fingerprints));
        *other.last_mut().unwrap() = 7;
        fs::write(target.join("debug/other"), &other).unwrap();
        assert!(artifacts_match(&root, &target, &fingerprints));
        assert!(
            crate::fault::during("fs.read_from@2", || {
                fingerprint_artifacts(&target, &[target.join("debug/other")])
            })
            .is_err()
        );
        // Each step of fingerprinting that fails is refused: the target and
        // the artifact resolved, the artifact looked at and read; a file
        // that cannot be read is no digest.
        for fault in [
            "fs.canonicalize",
            "fs.canonicalize@2",
            "fs.symlink_metadata",
        ] {
            assert!(
                crate::fault::during(fault, || {
                    fingerprint_artifacts(&target, &[target.join("debug/bin")])
                })
                .is_err(),
                "{fault}"
            );
        }
        assert_eq!(
            crate::fault::during("fs.read", || digest_files(&root, &["a.rs".into()])),
            None
        );
        assert!(fingerprint_artifacts(&target, &[root.join("outside")]).is_err());
        assert!(fingerprint_artifacts(&target, &[target.join("debug")]).is_err());
        // The target directory itself names no artifact inside it.
        assert_eq!(
            fingerprint_artifacts(&target, std::slice::from_ref(&target)),
            Err("unsafe cached Rust artifact: ".into())
        );
        let reversed = fingerprints.iter().rev().cloned().collect::<Vec<_>>();
        assert!(!artifacts_match(&root, &target, &reversed));
        let mut wrong = fingerprints.clone();
        wrong[0].bytes += 1;
        assert!(!artifacts_match(&root, &target, &wrong));
        let mut changed = fingerprints.clone();
        changed[0].sha256 = "0".repeat(64);
        assert!(!artifacts_match(&root, &target, &changed));
        let mut unsafe_path = fingerprints.clone();
        unsafe_path[0].path = "../outside".into();
        assert!(!artifacts_match(&root, &target, &unsafe_path));
        let mut absent = fingerprints.clone();
        absent[0].path = "absent".into();
        assert!(!artifacts_match(&root, &target, &absent));
        let mut directory = fingerprints;
        directory[0].path = "debug".into();
        assert!(!artifacts_match(&root, &target, &directory));
    }

    /// A binary is hashed once: what the file system says of it afterwards
    /// tells whether it was written since, also where its size and its
    /// modification time are as before.
    #[cfg(unix)]
    #[test]
    fn a_binary_nothing_has_written_since_is_not_hashed_again() {
        let root = std::env::temp_dir().join(format!(
            "supercov-verified-artifacts-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("target")).unwrap();
        let root = crate::test_directory::TestDirectory::adopt(root);
        let target = root.join("target");
        fs::create_dir(root.join(".supercov")).unwrap();
        let binary = target.join("bin");
        fs::write(&binary, "binary").unwrap();
        let fingerprints = fingerprint_artifacts(&target, std::slice::from_ref(&binary)).unwrap();
        let hashed = || {
            // Its first read fails: whether there was one.
            crate::fault::during("fs.read_from", || {
                !artifacts_match(&root, &target, &fingerprints)
            })
        };
        // Written this moment, it could change again within the same time.
        assert!(artifacts_match(&root, &target, &fingerprints));
        let settled = || {
            while unchanged_mark(&fs::symlink_metadata(&binary).unwrap()).is_none() {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        };
        settled();
        assert!(hashed());
        assert!(artifacts_match(&root, &target, &fingerprints));
        assert!(!hashed());
        assert!(artifacts_match(&root, &target, &fingerprints));
        let modified = fs::metadata(&binary).unwrap().modified().unwrap();
        fs::write(&binary, "BINARY").unwrap();
        fs::File::options()
            .write(true)
            .open(&binary)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        settled();
        assert!(!artifacts_match(&root, &target, &fingerprints));
    }

    #[test]
    fn cache_requires_exact_key_regular_workspace_target_and_sorted_sources() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "supercov-rust-cache-{}-{nonce}",
            std::process::id()
        ));
        let workspace = root.join(".supercov/cache/workspace/project");
        let target = rust_target_directory(&root);
        fs::create_dir_all(workspace.join(".supercov")).unwrap();
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::create_dir_all(workspace.join("tests")).unwrap();
        fs::write(workspace.join("src/lib.rs"), "fn work() {}\n").unwrap();
        fs::write(workspace.join("tests/test.rs"), "#[test] fn works() {}\n").unwrap();
        fs::create_dir_all(target.join("debug")).unwrap();
        fs::write(target.join("debug/test-bin"), b"binary").unwrap();
        let manifest = CoverageManifest {
            metrics: None,
            unmeasured: Vec::new(),
            decisions: Vec::new(),
            points: vec![PointMeta {
                id: "rs:statement:000000000000000000000000".into(),
                kind: PointKind::Statement,
                file: "src/lib.rs".into(),
                line: 1,
                column: 0,
                source: "work();".into(),
                label: None,
            }],
            branches: Vec::new(),
            limitations: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        };
        let written = write_rust_build_cache(
            &root,
            &workspace,
            "key",
            "time",
            "sources",
            &["tests/test.rs".into(), "src/lib.rs".into()],
            &manifest,
            &crate::rust_instrumenter::RustProbeLayout::default(),
            &[target.join("debug/test-bin")],
        )
        .unwrap();
        let read = |workspace: &Path, target: &Path, key: &str, run: Option<&[String]>| {
            let checked = check_rust_build(workspace, target, "sources");
            read_rust_build_cache(checked, workspace, key, run)
        };
        let command = ["cargo".into(), "test".into(), "--".into(), "--doc".into()];
        let run = Some(command.as_slice());
        assert_eq!(written.source_files, ["src/lib.rs", "tests/test.rs"]);
        assert_eq!(read(&workspace, &target, "key", run), Some(written.clone()));
        assert!(read(&workspace, &target, "other", run).is_none());
        fs::write(workspace.join("src/lib.rs"), "fn changed() {}\n").unwrap();
        assert!(read(&workspace, &target, "key", run).is_none());
        fs::write(workspace.join("src/lib.rs"), "fn work() {}\n").unwrap();
        assert!(read(&workspace, &target, "key", run).is_some());
        // A record that cannot be read is no cache, and one whose artifacts
        // cannot be fingerprinted is not written.
        assert!(
            crate::fault::during("fs.read", || read(&workspace, &target, "key", run)).is_none()
        );
        assert!(
            crate::fault::during("fs.canonicalize", || {
                write_rust_build_cache(
                    &root,
                    &workspace,
                    "key",
                    "time",
                    "sources",
                    &["src/lib.rs".into()],
                    &manifest,
                    &crate::rust_instrumenter::RustProbeLayout::default(),
                    &[target.join("debug/test-bin")],
                )
            })
            .is_err()
        );
        // A record of another schema, with no sources, no points or its
        // sources out of order is no cache.
        let tampered = |change: &dyn Fn(&mut RustBuildCacheMetadata)| {
            let mut metadata = written.clone();
            change(&mut metadata);
            fs::write(
                workspace.join(CACHE_FILE),
                serde_json::to_vec(&metadata).unwrap(),
            )
            .unwrap();
            read(&workspace, &target, "key", run)
        };
        assert!(tampered(&|metadata| metadata.schema_version += 1).is_none());
        assert!(tampered(&|metadata| metadata.made_from = "edited".into()).is_none());
        assert!(tampered(&|metadata| metadata.source_files.clear()).is_none());
        assert!(tampered(&|metadata| metadata.manifest.points.clear()).is_none());
        assert!(tampered(&|metadata| metadata.artifacts.clear()).is_none());
        assert!(tampered(&|metadata| metadata.source_files.reverse()).is_none());
        assert!(tampered(&|_| {}).is_some());
        // Nor is one whose built artifact has changed since.
        fs::write(target.join("debug/test-bin"), b"rebuilt").unwrap();
        assert!(tampered(&|_| {}).is_none());
        fs::write(target.join("debug/test-bin"), b"binary").unwrap();
        // A record that is no JSON is no cache, and a source that cannot be
        // read is not cached at all.
        fs::write(workspace.join(CACHE_FILE), "{").unwrap();
        assert!(read(&workspace, &target, "key", run).is_none());
        assert_eq!(
            write_rust_build_cache(
                &root,
                &workspace,
                "key",
                "time",
                "sources",
                &["src/missing.rs".into()],
                &manifest,
                &crate::rust_instrumenter::RustProbeLayout::default(),
                &[],
            ),
            Err("could not authenticate instrumented Rust sources".into())
        );
        fs::write(target.join("debug/test-bin"), b"tamper").unwrap();
        assert!(read(&workspace, &target, "key", run).is_none());
        fs::remove_dir_all(target).unwrap();
        assert!(read(&workspace, &root.join("missing"), "key", run).is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
