//! Small native target runner. Supercov authenticates the nextest identity
//! and allocates an evidence directory before we start the test. Wait for
//! the child here so the elapsed time includes process teardown.
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::{ffi::OsStrExt, net::UnixStream, process::ExitStatusExt},
    path::PathBuf,
    process::{Command, ExitCode},
};

fn run() -> io::Result<i32> {
    let mut args = env::args_os().skip(1);
    let next = |a: &mut std::iter::Skip<env::ArgsOs>| -> io::Result<OsString> {
        a.next()
            .ok_or_else(|| io::Error::other("missing nextest runner argument"))
    };
    let _marker = next(&mut args)?;
    let socket = PathBuf::from(next(&mut args)?).join("control");
    let _target = next(&mut args)?;
    let mut command = Command::new(next(&mut args)?);
    command.args(args);
    let mut request = Vec::new();
    for (name, value) in env::vars_os() {
        let key = name.as_bytes();
        if matches!(
            key,
            b"NEXTEST"
                | b"NEXTEST_RUN_ID"
                | b"NEXTEST_VERSION"
                | b"NEXTEST_EXECUTION_MODE"
                | b"NEXTEST_BINARY_ID"
                | b"NEXTEST_TEST_NAME"
                | b"NEXTEST_ATTEMPT"
                | b"NEXTEST_TOTAL_ATTEMPTS"
                | b"NEXTEST_ATTEMPT_ID"
                | b"NEXTEST_STRESS_CURRENT"
                | b"NEXTEST_STRESS_TOTAL"
        ) {
            request.extend_from_slice(key);
            request.push(0);
            request.extend_from_slice(value.as_bytes());
            request.push(0);
        }
    }
    request.push(0);
    let mut stream = UnixStream::connect(socket)?;
    stream.write_all(&request)?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    let mut fields = reply.split_terminator('\0');
    let destination = fields
        .next()
        .ok_or_else(|| io::Error::other("no nextest runner context"))?;
    let evidence = PathBuf::from(destination);
    while let Some(key) = fields.next() {
        let value = fields
            .next()
            .ok_or_else(|| io::Error::other("incomplete nextest runner context"))?;
        command.env(key, value);
    }
    if !destination.is_empty() && env::var_os("RUST_MIN_STACK").is_none() {
        command.env("RUST_MIN_STACK", "16777216");
    }
    let start = std::time::Instant::now();
    let status = command.status()?;
    let code = status
        .code()
        .unwrap_or_else(|| status.signal().map_or(1, |s| 128 + s));
    if !destination.is_empty() {
        let elapsed = start.elapsed().as_millis() as u64;
        let mut result = [0; 12];
        result[..4].copy_from_slice(&code.to_le_bytes());
        result[4..].copy_from_slice(&elapsed.to_le_bytes());
        fs::write(evidence.with_extension("exit"), result)?;
    }
    Ok(code)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(error) => {
            eprintln!("[supercov] {error}");
            ExitCode::from(2)
        }
    }
}
