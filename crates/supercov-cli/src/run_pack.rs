//! Package one complete stored run for transfer between jobs.
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;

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
    let root = std::env::current_dir()?;
    let runs = discover_runs(&root)?;
    let run = select_run(&runs, Some(id))?;
    let destination = root.join(output);
    let parent = destination.parent().ok_or(USAGE)?.canonicalize()?;
    if parent.starts_with(run.directory.canonicalize()?) {
        return Err("choose an output outside the run being packed".into());
    }
    if destination.exists() {
        return Err(format!("{} already exists", destination.display()).into());
    }
    let mut temp = tempfile::NamedTempFile::new_in(&parent)?;
    let encoder = GzEncoder::new(BufWriter::new(temp.as_file_mut()), Compression::fast());
    let mut archive = tar::Builder::new(encoder);
    let prefix = Path::new(".supercov/runs").join(&run.id);
    add_directory(&mut archive, &run.directory, &prefix, mode == "merge")?;
    archive.into_inner()?.finish()?.flush()?;
    temp.persist_noclobber(destination)?;
    Ok(())
}

fn add_directory<W: Write>(
    archive: &mut tar::Builder<W>,
    directory: &Path,
    prefix: &Path,
    merge: bool,
) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        let path = prefix.join(&name);
        if kind.is_dir() {
            add_directory(archive, &entry.path(), &path, merge)?;
        } else if kind.is_file() {
            if merge && (name == RUST_QUERY_INDEX_FILE || name == "query-index.v1.bin.verified") {
                continue;
            }
            archive.append_file(path, &mut File::open(entry.path())?)?;
        } else {
            return Err(io::Error::other(format!(
                "unsupported run entry {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}
