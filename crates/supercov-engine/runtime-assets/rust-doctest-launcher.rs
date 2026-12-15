//! rustdoc's runtool for parallel batches. Built with Supercov, so starting
//! one example loads neither the engine nor the project's compiler.
use std::{
    env, fs, io,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
};

fn launch(package: &Path, binary: &Path) -> io::Result<()> {
    let output = env::var_os("SUPERCOV_DOCTEST_BATCH_OUTPUT")
        .ok_or_else(|| io::Error::other("missing doctest batch output"))?;
    let path = Path::new(&output);
    // Each batch is serial. While rustdoc waits for this binary its stdout
    // ends in the active name. Snapshot just that line for the same parser
    // that names small batches. Never infer a name from the launch order.
    let bytes = fs::read(path)?;
    let line = bytes.rsplit(|b| *b == b'\n').next().unwrap_or_default();
    if !line.starts_with(b"test ") || !line.ends_with(b" ... ") {
        return Err(io::Error::other(
            "the serial harness did not name the active doctest",
        ));
    }
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("missing doctest batch name"))?;
    let record = package
        .join("invocations")
        .join(format!("{stem}.{}.batch", bytes.len()));
    fs::create_dir(&record)?;
    fs::write(record.join("start"), line)?;
    let evidence = record.join("evidence");
    fs::create_dir(&evidence)?;
    let token = env::var("SUPERCOV_RUST_PROBE_TOKEN").map_err(io::Error::other)?;
    let mut command = Command::new(binary);
    if env::var_os("RUST_MIN_STACK").is_none() {
        command.env("RUST_MIN_STACK", "16777216");
    }
    Err(command
        .stdin(Stdio::null())
        .env("SUPERCOV_RUST_EVIDENCE_DIR", &evidence)
        .env(format!("SUPERCOV_RUST_EVIDENCE_DIR_{token}"), &evidence)
        .exec())
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [_, package, _, binary, ..] = args.as_slice() else {
        return Err(io::Error::other("missing doctest runner arguments"));
    };
    let package = Path::new(package);
    if let Err(error) = launch(package, Path::new(binary)) {
        // A nonzero exit alone could make a should_panic example pass.
        fs::write(
            package.with_extension("error"),
            format!("could not launch doctest: {error}"),
        )?;
        return Err(error);
    }
    Ok(())
}
