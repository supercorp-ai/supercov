//! Package one complete stored run for transfer between jobs.
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;
use supercov_engine::fault_fs as fs;

use flate2::{Compression, write::GzEncoder};
use supercov_engine::run_store::{RUST_QUERY_INDEX_FILE, discover_runs, select_run};

const USAGE: &str = "Usage: supercov runs pack <run> --for merge|query --output <archive.tgz>\n\nExtract in the project root with tar xzf. A merge archive omits rebuildable query indexes. A query archive includes any stored indexes.";

pub(super) fn command(args: &[String]) -> ExitCode {
    if args.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match pack(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("[supercov] {error}");
            ExitCode::from(2)
        }
    }
}

fn pack(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let Some((id, options)) = args.split_first() else {
        return Err(USAGE.into());
    };
    let mut mode = None;
    let mut output = None;
    for pair in options.chunks(2) {
        match pair {
            [flag, value]
                if flag == "--for"
                    && matches!(value.as_str(), "merge" | "query")
                    && mode.is_none() =>
            {
                mode = Some(value)
            }
            [flag, value] if flag == "--output" && output.is_none() => {
                output = Some(Path::new(value))
            }
            _ => return Err(USAGE.into()),
        }
    }
    let (Some(mode), Some(output)) = (mode, output) else {
        return Err(USAGE.into());
    };
    let root = Path::new(".");
    let runs = discover_runs(root)?;
    let run = select_run(&runs, Some(id))?;
    let destination = root.join(output);
    let parent = destination.parent().ok_or(USAGE)?.canonicalize()?;
    // fault-site: run-pack.source
    if parent.starts_with(fs::canonicalize(&run.directory)?) {
        return Err("choose an output outside the run being packed".into());
    }
    // Avoid compressing a large run when the name is already taken.
    // persist_noclobber also protects a concurrent writer.
    if destination.exists() {
        return Err(format!("{} already exists", destination.display()).into());
    }
    let prefix = Path::new(".supercov/runs").join(&run.id);
    tempfile::NamedTempFile::new_in(&parent)
        .and_then(|mut temp| {
            let encoder = GzEncoder::new(BufWriter::new(temp.as_file_mut()), Compression::fast());
            let mut archive = tar::Builder::new(encoder);
            archive.follow_symlinks(false);
            add_directory(&mut archive, &run.directory, &prefix, mode == "merge")
                .and_then(|()| archive.into_inner())
                .and_then(GzEncoder::finish)
                .and_then(|mut writer| writer.flush())
                .map(|()| temp)
        })?
        .persist_noclobber(&destination)
        .map(|_| ())
        .map_err(|error| format!("{}: {}", destination.display(), error.error).into())
}

fn add_directory<W: Write>(
    archive: &mut tar::Builder<W>,
    directory: &Path,
    prefix: &Path,
    merge: bool,
) -> io::Result<()> {
    // fault-site: run-pack.entries
    fs::read_dir(directory).and_then(|mut entries| {
        entries.try_for_each(|entry| {
            let entry = entry?;
            let name = entry.file_name();
            let path = prefix.join(&name);
            // fault-site: run-pack.kind
            let kind = fs::file_type(&entry)?;
            if kind.is_dir() {
                return add_directory(archive, &entry.path(), &path, merge);
            }
            if !kind.is_file() {
                return Err(io::Error::other(format!(
                    "unsupported run entry {}",
                    entry.path().display()
                )));
            }
            if merge && (name == RUST_QUERY_INDEX_FILE || name == "query-index.v1.bin.verified") {
                return Ok(());
            }
            archive.append_path_with_name(entry.path(), path)
        })
    })
}
