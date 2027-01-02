//! What a run captures of its sources: each file's text at the time of the
//! run, fingerprinted into the manifest archived with the evidence, and the
//! check that a later query reads the same bytes.
use crate::fault_fs as fs;
use crate::{
    evidence_archive::EvidenceArchiveEntry,
    source_manifest::{FileFingerprint, Files, InputManifest, Inputs, local_path},
    workspace::{canonicalize_simplified, simplified},
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// The archive entry holding the run's source manifest.
pub const ARCHIVE_PATH: &str = "source-inputs.json";

/// The text of every given file under `root`, keyed project-relative.
pub fn capture(
    root: &Path,
    language: &str,
    paths: impl IntoIterator<Item = PathBuf>,
) -> Result<Inputs, String> {
    let supplied_root = simplified(root.to_owned());
    // fault-site: source-capture.capture.canonicalize-simplified-1
    let root = canonicalize_simplified(root).map_err(|e| e.to_string())?;
    let mut inputs = Inputs {
        language: language.into(),
        files: Files::new(),
    };
    for path in paths.into_iter().map(simplified).collect::<BTreeSet<_>>() {
        let full = if path.is_absolute() {
            root.join(path.strip_prefix(&supplied_root).unwrap_or(&path))
        } else {
            root.join(&path)
        };
        // A name resolved exactly as written already passed an existence
        // check. Compare the spelling because Path equality ignores a
        // trailing slash, and macOS can resolve "file/" to "file".
        // fault-site: source-capture.capture.canonicalize-simplified-2
        let resolved = canonicalize_simplified(&full);
        let exact = resolved.as_deref().ok().map(Path::as_os_str) == Some(full.as_os_str());
        if !exact && !full.exists() {
            continue;
        }
        let relative = full
            .strip_prefix(&root)
            .map_err(|_| format!("source input outside project: {}", full.display()))?
            .to_string_lossy()
            .replace('\\', "/");
        if !local_path(&relative) || !resolved.map_err(|e| e.to_string())?.starts_with(&root) {
            return Err(format!("source input outside project: {relative}"));
        }
        if inputs.files.contains_key(&relative) {
            continue;
        }
        // fault-site: source-capture.capture.read
        let bytes = fs::read(&full).map_err(|e| format!("{relative}: {e}"))?;
        // A file that is not UTF-8 has no text to fingerprint by declaration
        // or to show; it is left out.
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        inputs.files.insert(relative, text);
    }
    Ok(inputs)
}

/// `entries` with the run's record of its sources added. A run's entries are
/// built by Supercov, and never hold that record already.
pub fn append(entries: Vec<EvidenceArchiveEntry>, inputs: &Inputs) -> Vec<EvidenceArchiveEntry> {
    append_manifest(entries, &inputs.manifest())
}

/// [`append`] for a manifest already made of the run's inputs.
pub fn append_manifest(
    mut entries: Vec<EvidenceArchiveEntry>,
    manifest: &InputManifest,
) -> Vec<EvidenceArchiveEntry> {
    assert!(
        !entries.iter().any(|e| e.path == ARCHIVE_PATH),
        "a run's own archive entries never hold its source record"
    );
    entries.push(EvidenceArchiveEntry {
        path: ARCHIVE_PATH.into(),
        contents: serde_json::to_vec(manifest).expect("plain data serializes"),
    });
    entries
}

/// Read project files only when their exact bytes still match the run manifest.
pub fn current_sources(root: &Path, manifest: &InputManifest) -> Result<Inputs, String> {
    current_sources_for(root, manifest, |_| true)
}

/// [`current_sources`] for only the files `needed` names: a file the run
/// recorded that the caller does not read -- a configuration file only CI
/// generates, say -- may be missing or changed.
pub fn current_sources_for(
    root: &Path,
    manifest: &InputManifest,
    needed: impl Fn(&str) -> bool,
) -> Result<Inputs, String> {
    let root = canonicalize_simplified(root).map_err(|e| e.to_string())?;
    let wanted = manifest
        .files
        .iter()
        .filter(|(file, _)| needed(file))
        .collect::<Vec<_>>();
    // Read and hashed a file per core: one after another they were most of
    // publishing a JavaScript run. The first file in order that fails is the
    // error, as it was.
    let files = crate::threads::parallel_map(&wanted, |(file, expected)| {
        if !local_path(file) {
            return Err(format!("Invalid source path: {file}"));
        }
        let path = root.join(file);
        let source = (|| {
            // fault-site: source-capture.current-sources-for.canonicalize-simplified
            let canonical = canonicalize_simplified(&path).ok()?;
            if !canonical.starts_with(&root) || !canonical.is_file() {
                return None;
            }
            // fault-site: source-capture.current-sources-for.read-to-string
            let text = fs::read_to_string(canonical).ok()?;
            FileFingerprint::of(&text)
                .same_bytes(expected)
                .then_some(text)
        })();
        let Some(source) = source else {
            return Err(format!(
                "Current source differs from the run or is unavailable: {file}; rerun tests for the current checkout"
            ));
        };
        Ok(((*file).clone(), source))
    })
    .into_iter()
    .collect::<Result<Files, String>>()?;
    Ok(manifest.with_sources(files))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_directory::TestDirectory;
    use std::os::unix::fs::symlink;

    /// A project with one source file, and a file outside it that a link in
    /// the project names.
    fn project(label: &str) -> (TestDirectory, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "supercov-capture-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("project");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/a.js"), "const a = 1;\n").unwrap();
        fs::write(base.join("secret.js"), "const secret = 1;\n").unwrap();
        symlink(base.join("secret.js"), root.join("src/linked.js")).unwrap();
        (TestDirectory::adopt(base), root)
    }

    #[test]
    fn a_source_reached_by_a_climb_or_a_link_out_of_the_project_is_refused() {
        let (_base, root) = project("outside");
        let captured = |path: &str| capture(&root, "javascript", [PathBuf::from(path)]);
        assert_eq!(
            captured("src/a.js").unwrap().files["src/a.js"],
            "const a = 1;\n"
        );
        assert_eq!(
            captured("src/../src/a.js").unwrap_err(),
            "source input outside project: src/../src/a.js"
        );
        assert_eq!(
            captured("src/linked.js").unwrap_err(),
            "source input outside project: src/linked.js"
        );
        symlink("a.js", root.join("src/alias.js")).unwrap();
        assert_eq!(
            captured("src/alias.js").unwrap().files["src/alias.js"],
            "const a = 1;\n"
        );
    }

    /// Nothing named is nothing captured; a file that is not UTF-8 or no
    /// longer there is left out; a root that is gone is an error, and so is
    /// reading the run's files back under it.
    #[test]
    fn what_cannot_be_captured_is_left_out_or_refused() {
        let (_base, root) = project("left-out");
        assert!(
            capture(&root, "javascript", Vec::<PathBuf>::new())
                .unwrap()
                .files
                .is_empty()
        );
        fs::write(root.join("src/binary.js"), [0xff, 0xfe]).unwrap();
        let captured = capture(
            &root,
            "javascript",
            ["src/a.js", "src/binary.js", "src/gone.js"].map(PathBuf::from),
        )
        .unwrap();
        assert_eq!(captured.files.keys().collect::<Vec<_>>(), ["src/a.js"]);
        // A trailing separator requires a directory, even when resolving
        // the name returns the spelling of an existing regular file.
        assert!(
            capture(&root, "javascript", [PathBuf::from("src/a.js/")])
                .unwrap()
                .files
                .is_empty()
        );
        // A file that cannot be resolved is refused.
        assert!(
            crate::fault::during(
                "fs.canonicalize#source-capture.capture.canonicalize-simplified-2",
                || { capture(&root, "javascript", [PathBuf::from("src/a.js")]) }
            )
            .is_err()
        );
        let gone = root.join("gone");
        assert!(capture(&gone, "javascript", [PathBuf::from("src/a.js")]).is_err());
        assert!(current_sources(&gone, &captured.manifest()).is_err());
    }

    #[test]
    #[should_panic(expected = "never hold its source record")]
    fn source_inputs_are_archived_once() {
        let (_base, root) = project("archived");
        let inputs = capture(&root, "javascript", [PathBuf::from("src/a.js")]).unwrap();
        let entries = append(Vec::new(), &inputs);
        assert_eq!(entries[0].path, ARCHIVE_PATH);
        append(entries, &inputs);
    }

    #[test]
    fn a_recorded_source_is_read_back_only_from_a_file_in_the_project() {
        let (_base, root) = project("current");
        let mut manifest = capture(&root, "javascript", [PathBuf::from("src/a.js")])
            .unwrap()
            .manifest();
        assert_eq!(
            current_sources(&root, &manifest).unwrap().files["src/a.js"],
            "const a = 1;\n"
        );
        let read = |manifest: &InputManifest| current_sources(&root, manifest).unwrap_err();
        let fingerprint = manifest.files["src/a.js"].clone();
        let mut climbing = manifest.clone();
        climbing
            .files
            .insert("../secret.js".into(), fingerprint.clone());
        assert_eq!(read(&climbing), "Invalid source path: ../secret.js");
        // A file that cannot be resolved or read now is unavailable.
        for fault in [
            "fs.canonicalize#source-capture.current-sources-for.canonicalize-simplified",
            "fs.read_to_string#source-capture.current-sources-for.read-to-string",
        ] {
            assert!(
                crate::fault::during(fault, || current_sources(&root, &manifest))
                    .unwrap_err()
                    .contains("unavailable: src/a.js"),
                "{fault}"
            );
        }
        let unavailable = |file: &str| {
            format!(
                "Current source differs from the run or is unavailable: {file}; rerun tests for the current checkout"
            )
        };
        manifest.files.insert(
            "src/linked.js".into(),
            FileFingerprint::of("const secret = 1;\n"),
        );
        assert_eq!(read(&manifest), unavailable("src/linked.js"));
        manifest.files.remove("src/linked.js");
        manifest.files.insert("src".into(), fingerprint);
        assert_eq!(read(&manifest), unavailable("src"));
    }
}
